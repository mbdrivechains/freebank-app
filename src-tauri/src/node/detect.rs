//! Looking around: is there an eCash beta node + enforcer, is a FreeBank node already running,
//! and what is in the datadir.

use super::{pin_hash, pin_height, Settings, DATADIR_MARK};
use crate::rpc::{FreeBankClient, RpcError, RPC_IN_WARMUP};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

/// "http://host:port/" -> "host:port"
pub fn normalize_endpoint(s: &str) -> String {
    let s = s.trim();
    let s = s
        .strip_prefix("http://")
        .or_else(|| s.strip_prefix("https://"))
        .unwrap_or(s);
    s.trim_end_matches('/').to_string()
}

#[derive(Debug, Serialize)]
pub struct StackCheck {
    pub found: bool,
    pub rest_ok: bool,
    pub on_beta: bool,
    pub enforcer_ok: bool,
    pub l1_blocks: Option<u64>,
    /// The eCash node answers with fewer blocks than the chain's check block: it is still catching up to it, not on
    /// another chain (`on_beta` is false for both).
    pub l1_behind: bool,
    /// What is missing, in plain words (empty when found).
    pub detail: String,
}

async fn get_json(http: &reqwest::Client, url: &str) -> Option<serde_json::Value> {
    http.get(url)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()
}

pub async fn l1_blocks(http: &reqwest::Client, rest: &str) -> Option<u64> {
    get_json(http, &format!("http://{}/rest/chaininfo.json", rest))
        .await?
        .get("blocks")?
        .as_u64()
}

/// Another program's eCash node has its headers' blocks and is out of its first download, by its REST (no peers there to
/// ask about: `stack::caught_up` does better for the app's own).
pub async fn l1_caught_up(http: &reqwest::Client, rest: &str) -> bool {
    get_json(http, &format!("http://{}/rest/chaininfo.json", rest)).await.is_some_and(|v| {
        v["blocks"].as_u64().is_some_and(|b| Some(b) == v["headers"].as_u64()) && v["initialblockdownload"] == false
    })
}

pub async fn check_stack(http: &reqwest::Client, rest: &str, enforcer: &str) -> StackCheck {
    let rest_ok_blocks = l1_blocks(http, rest).await;
    let rest_ok = rest_ok_blocks.is_some();
    let on_beta = rest_ok
        && get_json(http, &format!("http://{}/rest/blockhashbyheight/{}.json", rest, pin_height()))
            .await
            .and_then(|v| v.get("blockhash")?.as_str().map(|s| s == pin_hash()))
            .unwrap_or(false);
    // v0: a TCP connect is enough to say the enforcer is there.
    let enforcer_ok = matches!(
        tokio::time::timeout(Duration::from_secs(4), tokio::net::TcpStream::connect(enforcer)).await,
        Ok(Ok(_))
    );
    let detail = if !rest_ok {
        format!("No eCash node answered at {}.", rest)
    } else if !on_beta {
        format!(
            "The eCash node at {} is not on {}, or has not synced past block {} yet.",
            rest, crate::network::current().l1, pin_height()
        )
    } else if !enforcer_ok {
        format!("No enforcer answered at {}.", enforcer)
    } else {
        String::new()
    };
    StackCheck {
        found: rest_ok && on_beta && enforcer_ok,
        rest_ok,
        on_beta,
        enforcer_ok,
        l1_blocks: rest_ok_blocks,
        l1_behind: rest_ok_blocks.is_some_and(|b| b < pin_height()),
        detail,
    }
}

/// RPC credentials for the node in `datadir`: the cookie, else rpcuser/rpcpassword in freebank.conf.
pub fn rpc_auth(datadir: &Path) -> Option<(String, String)> {
    if let Ok(c) = std::fs::read_to_string(datadir.join(".cookie")) {
        if let Some((u, p)) = c.trim().split_once(':') {
            return Some((u.to_string(), p.to_string()));
        }
    }
    let conf = std::fs::read_to_string(datadir.join("freebank.conf")).ok()?;
    let get = |k: &str| {
        conf.lines()
            .find_map(|l| l.trim().strip_prefix(k))
            .map(|v| v.trim().to_string())
    };
    Some((get("rpcuser=")?, get("rpcpassword=")?))
}

/// An RPC client for the local node, with whatever credentials its datadir holds right now
/// (the cookie changes on every start).
pub fn local_client(http: &reqwest::Client, s: &Settings) -> FreeBankClient {
    let mut c = FreeBankClient::with_http(http.clone()).with_timeout(Duration::from_secs(20));
    let (u, p) = rpc_auth(Path::new(&s.datadir)).unwrap_or_default();
    c.configure(&format!("http://127.0.0.1:{}", s.rpc_port), &u, &p);
    c
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum RpcState {
    /// Nothing answers on the RPC port.
    Down,
    /// freebankd answers but is still loading (block index, eCash chain checks).
    Warming,
    Up,
    /// Something answers but our credentials don't work (another user's node, or another datadir).
    Locked,
    /// The app is stopping, restarting or updating the node (Node tab only).
    Busy,
}

#[derive(Debug, Serialize)]
pub struct Probe {
    pub state: RpcState,
    pub message: String,
    /// Warming only because the node answered too late (busy connecting blocks), not because it is starting.
    pub busy: bool,
    pub blocks: Option<u64>,
    pub headers: Option<u64>,
}

pub async fn probe(http: &reqwest::Client, s: &Settings) -> Probe {
    let c = local_client(http, s);
    let r = c.call_typed("getblockchaininfo", vec![]).await;
    let busy = matches!(r, Err(RpcError::Busy));
    let (state, message, info) = match r {
        Ok(v) => (RpcState::Up, String::new(), Some(v)),
        Err(RpcError::Rpc { code, message }) if code == RPC_IN_WARMUP => {
            (RpcState::Warming, message, None)
        }
        Err(RpcError::Busy) => (RpcState::Warming, "Checking blocks…".to_string(), None),
        Err(RpcError::Http(401)) | Err(RpcError::Http(403)) => (
            RpcState::Locked,
            format!(
                "A node answers on port {}, but not with the password in {}.",
                s.rpc_port, s.datadir
            ),
            None,
        ),
        Err(RpcError::Refused(_)) | Err(RpcError::Unreachable(_)) | Err(RpcError::NotConfigured) => {
            (RpcState::Down, String::new(), None)
        }
        Err(e) => (RpcState::Locked, e.to_string(), None),
    };
    Probe {
        busy,
        state,
        message,
        blocks: info.as_ref().and_then(|v| v["blocks"].as_u64()),
        headers: info.as_ref().and_then(|v| v["headers"].as_u64()),
    }
}

/// The eCash block-hash cache entry at the pin height, in display order.
pub(crate) fn pin_entry(mainblockhash: &Path) -> Option<String> {
    let mut f = std::fs::File::open(mainblockhash).ok()?;
    f.seek(SeekFrom::Start(12 + pin_height() * 32)).ok()?;
    let mut b = [0u8; 32];
    f.read_exact(&mut b).ok()?;
    b.reverse();
    Some(hex::encode(b))
}

#[derive(Debug, Serialize)]
pub struct DatadirCheck {
    /// "new": empty or missing; "ours": a FreeBank beta datadir, used as is;
    /// "other": data this node can't use, which must be moved aside first;
    /// "node": another node's chain data (blocks and chainstate, none of FreeBank's names), never moved;
    /// "earlier" (Setup only, `setup_check`): a folder FreeBank set up for an earlier install, which
    /// Setup offers to use or to move aside ("Start fresh").
    pub kind: &'static str,
    pub message: String,
    /// Where "other" or "earlier" data would be moved.
    pub away: Option<String>,
    pub has_wallet: bool,
    /// For "earlier": the name on its blocks (freebank.conf) and the last block its log shows.
    pub tag: Option<String>,
    pub height: Option<u64>,
}

pub fn check_datadir(datadir: &Path) -> DatadirCheck {
    let entries: Vec<String> = std::fs::read_dir(datadir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let has_wallet = !super::wallet_files(datadir).is_empty();
    let mk = |kind, message: String, away| DatadirCheck {
        kind,
        message,
        away,
        has_wallet,
        tag: None,
        height: None,
    };
    if entries.iter().all(|e| e == "freebank.conf" || LITTER.contains(&e.as_str())) {
        return mk("new", String::new(), None);
    }
    if !datadir.join(DATADIR_MARK).exists() && nearly_empty(datadir) {
        return mk(
            "new",
            format!(
                "{} holds only leftovers from an earlier start (no blocks, no wallet). FreeBank will use it as it is.",
                datadir.display()
            ),
            None,
        );
    }
    if datadir.join(DATADIR_MARK).exists() {
        return mk("ours", format!("FreeBank will keep using the data already in {}.", datadir.display()), None);
    }
    if datadir.join("blocks").is_dir()
        && pin_entry(&datadir.join("mainblockhash.dat")).as_deref() == Some(pin_hash())
    {
        return mk(
            "ours",
            format!("{} already holds a FreeBank beta node's data; FreeBank will use it.", datadir.display()),
            None,
        );
    }
    let freebanks = FREEBANK_NAMES.iter().any(|n| datadir.join(n).exists());
    // Another node's chain (an eCash or Bitcoin node's): moving it would break that node, so it is never offered.
    if !freebanks && datadir.join("blocks").is_dir() && datadir.join("chainstate").is_dir() {
        return mk(
            "node",
            format!(
                "{} holds another node's chain data, so FreeBank won't move it. Choose another data folder under \
                 Advanced.",
                datadir.display()
            ),
            None,
        );
    }
    // Each names the folder checked: Advanced shows it as typed, and the network's folder may sit inside it.
    let message = if freebanks {
        format!(
            "{} holds data from an older FreeBank node that this version can't use. It will be moved aside, and \
             nothing is deleted.",
            datadir.display()
        )
    } else {
        format!(
            "{} already holds other files, not FreeBank's. It will be moved aside, and nothing is deleted. To leave \
             it where it is, choose another data folder under Advanced.",
            datadir.display()
        )
    };
    mk("other", message, Some(away_path(datadir)))
}

/// Why Start won't run freebankd in `datadir`, if it won't: another node's chain data, files that aren't FreeBank's,
/// or an older FreeBank node's this version can't use. Setup checks a folder before it installs; one chosen under
/// Advanced since is checked here, before freebankd runs in it at all: on another node's chain data freebankd asks to
/// rebuild with -reindex, and even its first start writes files there. Missing, empty or FreeBank's: None.
pub fn start_refusal(datadir: &Path) -> Option<String> {
    let c = check_datadir(datadir);
    let d = datadir.display();
    let why = match c.kind {
        "node" => format!("{d} holds another node's chain data, so FreeBank won't start in it."),
        "other" if FREEBANK_NAMES.iter().any(|n| datadir.join(n).exists()) => {
            format!("{d} holds data from an older FreeBank node that this version can't use, so FreeBank won't start in it.")
        }
        "other" => format!("{d} holds other files, not FreeBank's, so FreeBank won't start in it."),
        _ => return None,
    };
    Some(format!("{why} Choose another data folder under Advanced."))
}

/// Whether freebankd may be started again with -reindex in `datadir`: only in a folder that is FreeBank's (this app's
/// mark, or a beta node's pinned blocks), never in one that only looks like a node's.
pub fn reindex_ok(datadir: &Path) -> bool {
    check_datadir(datadir).kind == "ours"
}

/// What an install writes into the mark (DATADIR_MARK) of a folder it uses as it is but didn't make FreeBank's: a beta
/// node's, "ours" by its blocks. A folder FreeBank made has an empty mark. Either mark makes the folder the app's to
/// run and adopt its node in, and lets a chain restart act on it; only an empty one says FreeBank set the folder up, so
/// only that one is ever an earlier install's (`setup_check`) or ticked by Obliterate.
pub(crate) const USED_MARK: &[u8] = b"used\n";

/// The folder's mark says FreeBank only uses it (`USED_MARK`).
pub(crate) fn marked_used(datadir: &Path) -> bool {
    std::fs::read(datadir.join(DATADIR_MARK)).is_ok_and(|b| b.trim_ascii() == b"used")
}

/// Names only a FreeBank node gives files in its data folder. A folder FreeBank can't use that has one of them at
/// its top is an older FreeBank node's; one without them is something else (an eCash node's, say, whose blocks and
/// chainstate look like any node's, or someone's own files).
const FREEBANK_NAMES: &[&str] = &["mainblockhash.dat", "bmm.dat", "freebank.conf", "freebankd.pid"];

/// Where a folder is moved aside to: <folder>.old-<local date and time, YYYYMMDD-HHMMSS>, or with -2, -3… if that
/// is taken (two moves in one second).
pub(crate) fn away_path(datadir: &Path) -> String {
    let stamp = crate::recovery::stamp();
    // Beside the folder by its name, however its path is written ("/d/fb/" too, which as text would put it inside).
    let base = match datadir.file_name() {
        Some(name) => {
            let mut away = name.to_os_string();
            away.push(format!(".old-{}", stamp));
            datadir.with_file_name(away).to_string_lossy().into_owned()
        }
        None => format!("{}.old-{}", datadir.to_string_lossy(), stamp),
    };
    (1..)
        .map(|n| if n == 1 { base.clone() } else { format!("{}-{}", base, n) })
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .unwrap_or(base)
}

/// `away` is a name `away_path` gives `datadir`'s move: beside it, "<name>.old-<stamp>". The name Setup showed is
/// used for the move only if it is one, so the screen can't send a folder anywhere else.
pub(crate) fn is_away_name(datadir: &Path, away: &str) -> bool {
    let a = Path::new(away);
    let (Some(name), Some(an)) = (datadir.file_name(), a.file_name()) else {
        return false;
    };
    let prefix = format!("{}.old-", name.to_string_lossy());
    a.parent() == datadir.parent()
        && an.to_str().and_then(|n| n.strip_prefix(&prefix)).is_some_and(super::aside_stamp)
}

/// Setup's look at the data folder. A folder with FreeBank's mark that this install didn't record
/// (`created`) was set up for an earlier one: v0.1.1's Obliterate kept it, or the app's own folder
/// went. Setup says so and asks: use it (its blocks, wallet and name), or start fresh (moved aside).
/// Not a folder whose mark says FreeBank only used it (`USED_MARK`): that is a beta node's, used as it is.
pub fn setup_check(datadir: &Path, created: &[String]) -> DatadirCheck {
    let mut c = check_datadir(datadir);
    let recorded = created.iter().any(|d| Path::new(d) == datadir);
    if c.kind == "ours" && datadir.join(DATADIR_MARK).exists() && !recorded && !marked_used(datadir) {
        c.kind = "earlier";
        c.message = "FreeBank set up this folder for an earlier install.".into();
        c.away = Some(away_path(datadir));
        c.tag = super::conf_tag(datadir);
        c.height = last_height(datadir);
    }
    c
}

/// The height of the last "UpdateTip: new best=… height=N" line in the end of debug.log.
fn last_height(datadir: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(datadir.join("debug.log")).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(256 * 1024))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines().rev().filter(|l| l.contains("UpdateTip: new best=")).find_map(|l| {
        let rest = &l[l.find(" height=")? + 8..];
        rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    })
}

/// Files a node leaves behind even when it never got going. Nothing here is worth keeping.
const LEFTOVERS: &[&str] = &[
    "freebank.conf", "debug.log", "db.log", ".lock", ".cookie", "peers.dat", "banlist.dat",
    "banlist.json", "anchors.dat", "fee_estimates.dat", "mempool.dat", "settings.json", ".walletlock",
    "onion_private_key", "onion_v3_private_key",
];

/// What a disk or the system puts in a folder by itself: a fresh disk's lost+found (root's, unreadable), and the
/// bookkeeping macOS and desktops leave in folders they show. Never a reason to move a folder aside.
const LITTER: &[&str] = &[
    "lost+found", ".DS_Store", ".Spotlight-V100", ".fseventsd", ".TemporaryItems", ".directory", "Thumbs.db",
    "desktop.ini",
];

/// A folder with no wallet and no chain: only LEFTOVERS files and LITTER, and subfolders with no files in them but
/// LITTER.
fn nearly_empty(datadir: &Path) -> bool {
    fn litter(e: &std::fs::DirEntry) -> bool {
        e.file_name().to_str().is_some_and(|n| LITTER.contains(&n))
    }
    fn no_files(dir: &Path) -> bool {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return false;
        };
        rd.filter_map(|e| e.ok()).all(|e| {
            litter(&e)
                || match e.file_type() {
                    Ok(t) if t.is_dir() => no_files(&e.path()),
                    _ => false,
                }
        })
    }
    let Ok(rd) = std::fs::read_dir(datadir) else {
        return false;
    };
    rd.filter_map(|e| e.ok()).all(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        litter(&e)
            || match e.file_type() {
                Ok(t) if t.is_dir() => no_files(&e.path()),
                Ok(t) if t.is_file() => LEFTOVERS.contains(&name.as_str()),
                _ => false,
            }
    })
}

/// 970387 -> "970,387"
pub(crate) fn grouped(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// One line of "Test connection".
#[derive(Debug, Serialize)]
pub struct ConnCheck {
    pub label: String,
    pub ok: bool,
    pub detail: String,
}

/// The enforcer's tip, read-only (ValidatorService/GetChainTip): (height, hash). Over the Connect protocol, as
/// freebankd (v0.2.17 on) asks it by default: a plain HTTP/1.1 POST of proto3 JSON to the enforcer's own port, so no
/// grpcurl is needed (v0.2.5). Its own client: no redirects (a 307 would send the POST elsewhere), and at most 64 KiB
/// read (security review L7).
pub(crate) async fn enforcer_tip(enforcer: &str) -> Result<(u64, String), String> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = http
        .post(format!("http://{}/cusf.mainchain.v1.ValidatorService/GetChainTip", enforcer))
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .body("{}")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("no answer ({})", e.without_url()))?;
    let status = resp.status();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("no full answer ({})", e.without_url()))? {
        if body.len() + chunk.len() > 64 * 1024 {
            return Err("an answer too long to be the enforcer's".into());
        }
        body.extend_from_slice(&chunk);
    }
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|_| format!("an answer FreeBank couldn't read (HTTP {})", status.as_u16()))?;
    if !status.is_success() {
        // Connect's error body: {"code": "...", "message": "..."}.
        let msg = v["message"].as_str().or(v["code"].as_str()).unwrap_or("an error");
        return Err(msg.chars().take(160).collect());
    }
    let info = &v["blockHeaderInfo"];
    let height = info["height"]
        .as_u64()
        .or_else(|| info["height"].as_str()?.parse().ok())
        .ok_or("an answer without a height")?;
    let hash = info["blockHash"]["hex"]
        .as_str()
        .ok_or("an answer without a block hash")?
        .to_string();
    Ok((height, hash))
}

/// Is `hash` on the REST node's active chain? freebankd asks the same way at startup:
/// /rest/headers/1/<hash> returns that header only when it is on the active chain.
async fn on_rest_chain(http: &reqwest::Client, rest: &str, hash: &str) -> Option<bool> {
    let body = http
        .get(format!("http://{}/rest/headers/1/{}.hex", rest, hash))
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    let body = body.trim();
    if body.is_empty() {
        return Some(false);
    }
    let raw = hex::decode(body).ok().filter(|r| r.len() == 80)?;
    let mut h: [u8; 32] = Sha256::digest(Sha256::digest(&raw)).into();
    h.reverse();
    Some(hex::encode(h) == hash)
}

/// "Test connection" under Advanced: the checks freebankd makes at startup, in plain words.
pub async fn test_connection(http: &reqwest::Client, rest: &str, enforcer: &str) -> Vec<ConnCheck> {
    let mut checks = Vec::new();
    let mut add = |label: &str, ok: bool, detail: String| {
        checks.push(ConnCheck {
            label: label.to_string(),
            ok,
            detail,
        })
    };

    let info = get_json(http, &format!("http://{}/rest/chaininfo.json", rest)).await;
    let blocks = info.as_ref().and_then(|v| v["blocks"].as_u64());
    match blocks {
        Some(b) => add("eCash node answers", true, format!("block {}", grouped(b))),
        None => add("eCash node answers", false, format!("nothing at {}", rest)),
    }
    if blocks.is_some() {
        let pin = get_json(http, &format!("http://{}/rest/blockhashbyheight/{}.json", rest, pin_height()))
            .await
            .and_then(|v| v.get("blockhash")?.as_str().map(String::from));
        let on = format!("On {}", crate::network::current().l1);
        match pin {
            Some(h) if h == pin_hash() => add(&on, true, format!("block {} matches", grouped(pin_height()))),
            Some(_) => add(&on, false, format!("block {} is a different block", grouped(pin_height()))),
            None => add(&on, false, format!("not synced to block {} yet", grouped(pin_height()))),
        }
    }

    let tcp = matches!(
        tokio::time::timeout(Duration::from_secs(4), tokio::net::TcpStream::connect(enforcer)).await,
        Ok(Ok(_))
    );
    if !tcp {
        add("Enforcer answers", false, format!("nothing at {}", enforcer));
        return checks;
    }
    match enforcer_tip(enforcer).await {
        Err(e) => add("Enforcer answers", false, e),
        Ok((height, hash)) => {
            add("Enforcer answers", true, format!("block {}", grouped(height)));
            if blocks.is_some() {
                match on_rest_chain(http, rest, &hash).await {
                    Some(true) => add("Enforcer and eCash node agree", true, "same chain".into()),
                    Some(false) => add(
                        "Enforcer and eCash node agree",
                        false,
                        "the enforcer's tip isn't on this eCash node's chain (one may still be catching up)".into(),
                    ),
                    None => add("Enforcer and eCash node agree", false, "couldn't check".into()),
                }
            }
        }
    }
    checks
}

/// Is something listening on this local port?
pub fn port_busy(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fbdd-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_folder_moves_aside_to_a_name_with_its_date_and_only_such_a_name_comes_from_the_screen() {
        let d = dir("named");
        let away = away_path(&d);
        let stamp = away.strip_prefix(&format!("{}.old-", d.display())).unwrap();
        assert!(matches!(crate::node::aside_order(stamp), Some((true, _, 1))), "{away}");
        assert!(is_away_name(&d, &away));
        assert!(is_away_name(&d, &format!("{}.old-1798195336", d.display())), "an older form");
        assert!(is_away_name(&d, &format!("{}.old-20261225-215305-2", d.display())));
        let (parent, name) = (d.parent().unwrap().display(), d.file_name().unwrap().to_string_lossy());
        for bad in [
            format!("{parent}/elsewhere.old-20261225-215305"),
            format!("{parent}/sub/{name}.old-20261225-215305"),
            format!("{parent}/{name}/../{name}.old-20261225-215305"),
            format!("{}.old-20261225-215305/inside", d.display()),
            format!("{}.old-now", d.display()),
            format!("{}.old-", d.display()),
            d.display().to_string(),
            String::new(),
        ] {
            assert!(!is_away_name(&d, &bad), "{bad}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Found 2026-09-29: Setup took back an earlier install's folder, name and all, without asking.
    #[test]
    fn an_earlier_installs_folder_is_asked_about() {
        let d = dir("earlier");
        std::fs::write(d.join(DATADIR_MARK), b"").unwrap();
        std::fs::write(d.join("wallet.dat"), b"w").unwrap();
        std::fs::write(d.join("freebank.conf"), b"coinbasetag=Old Name\n").unwrap();
        std::fs::write(
            d.join("debug.log"),
            "2026-09-29 10:48:47 UpdateTip: new best=19f4 height=402 version=0x20000000 tx=676549\n\
             2026-09-29 10:51:08 UpdateTip: new best=ec8e height=403 version=0x20000000 tx=681276\n\
             2026-09-29 10:53:38 Shutdown: done\n",
        )
        .unwrap();
        let c = setup_check(&d, &[]);
        assert_eq!((c.kind, c.tag.as_deref(), c.height, c.has_wallet), ("earlier", Some("Old Name"), Some(403), true));
        assert!(c.away.unwrap().starts_with(&format!("{}.old-", d.display())));
        // This install's own folder: used as it is, no question.
        let mine = [d.to_string_lossy().into_owned()];
        assert_eq!(setup_check(&d, &mine).kind, "ours");
        // Without the mark it is someone else's beta node (or data this node can't use): as before.
        std::fs::remove_file(d.join(DATADIR_MARK)).unwrap();
        assert_eq!(setup_check(&d, &[]).kind, check_datadir(&d).kind);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn near_empty_is_reused() {
        let d = dir("near");
        std::fs::write(d.join("debug.log"), b"old log").unwrap();
        std::fs::write(d.join("peers.dat"), b"x").unwrap();
        std::fs::create_dir_all(d.join("blocks/index")).unwrap();
        std::fs::create_dir_all(d.join("wallets")).unwrap();
        let c = check_datadir(&d);
        assert_eq!(c.kind, "new");
        assert!(!c.has_wallet);

        // A wallet anywhere, a block file, or an unknown file makes it real data.
        std::fs::write(d.join("wallets/wallet.dat"), b"w").unwrap();
        let c = check_datadir(&d);
        assert_eq!(c.kind, "other");
        assert!(c.has_wallet);
        std::fs::remove_file(d.join("wallets/wallet.dat")).unwrap();
        std::fs::write(d.join("blocks/blk00000.dat"), b"b").unwrap();
        assert_eq!(check_datadir(&d).kind, "other");
        std::fs::remove_file(d.join("blocks/blk00000.dat")).unwrap();
        std::fs::write(d.join("wallet.dat"), b"w").unwrap();
        let c = check_datadir(&d);
        assert_eq!(c.kind, "other");
        assert!(c.has_wallet);
        std::fs::remove_file(d.join("wallet.dat")).unwrap();
        std::fs::write(d.join("mainblockhash.dat"), b"m").unwrap();
        assert_eq!(check_datadir(&d).kind, "other");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_folder_that_isnt_freebanks_is_told_from_an_older_nodes_and_another_nodes() {
        // Each names the folder it checked first.
        let older = |d: &Path| {
            format!(
                "{} holds data from an older FreeBank node that this version can't use. It will be moved aside, \
                 and nothing is deleted.",
                d.display()
            )
        };
        let other = |d: &Path| {
            format!(
                "{} already holds other files, not FreeBank's. It will be moved aside, and nothing is deleted. To \
                 leave it where it is, choose another data folder under Advanced.",
                d.display()
            )
        };
        // Someone's own files.
        let d = dir("notes");
        std::fs::write(d.join("notes.txt"), b"mine").unwrap();
        let c = check_datadir(&d);
        assert_eq!((c.kind, c.message), ("other", other(&d)));
        assert!(c.away.unwrap().starts_with(&format!("{}.old-", d.display())));
        std::fs::remove_dir_all(&d).unwrap();
        // An eCash or Bitcoin node's folder: blocks and chainstate, a wallet too, none of FreeBank's names. Never
        // offered the move (that would break the node): no place to move it to.
        let node = |d: &Path| {
            format!(
                "{} holds another node's chain data, so FreeBank won't move it. Choose another data folder under \
                 Advanced.",
                d.display()
            )
        };
        let d = dir("ecash");
        std::fs::create_dir_all(d.join("blocks/index")).unwrap();
        std::fs::create_dir_all(d.join("chainstate")).unwrap();
        std::fs::write(d.join("blocks/blk00000.dat"), b"b").unwrap();
        std::fs::write(d.join("debug.log"), b"log").unwrap();
        std::fs::write(d.join("bitcoin.conf"), b"rpcuser=x\n").unwrap();
        std::fs::write(d.join("wallet.dat"), b"w").unwrap();
        let c = check_datadir(&d);
        assert_eq!((c.kind, c.message, c.away, c.has_wallet), ("node", node(&d), None, true));
        // Any one of FreeBank's own names makes it an older FreeBank node's, moved aside as agreed.
        for name in FREEBANK_NAMES {
            std::fs::write(d.join(name), b"x").unwrap();
            let c = check_datadir(&d);
            assert_eq!((c.kind, c.message), ("other", older(&d)), "{name}");
            std::fs::remove_file(d.join(name)).unwrap();
        }
        assert_eq!(check_datadir(&d).kind, "node");
        // Blocks without chainstate (or chainstate without blocks) isn't a node's chain: other files.
        std::fs::remove_dir_all(d.join("chainstate")).unwrap();
        assert_eq!((check_datadir(&d).kind, check_datadir(&d).message), ("other", other(&d)));
        std::fs::create_dir_all(d.join("chainstate")).unwrap();
        std::fs::write(d.join("chainstate/000001.ldb"), b"c").unwrap();
        std::fs::remove_dir_all(d.join("blocks")).unwrap();
        assert_eq!((check_datadir(&d).kind, check_datadir(&d).message), ("other", other(&d)));
        std::fs::remove_dir_all(&d).unwrap();
        // An older node's folder as freebankd leaves it, without the app's mark.
        let d = dir("older");
        std::fs::create_dir_all(d.join("blocks")).unwrap();
        std::fs::write(d.join("blocks/blk00000.dat"), b"b").unwrap();
        std::fs::write(d.join("mainblockhash.dat"), [0u8; 44]).unwrap();
        std::fs::write(d.join("freebank.conf"), b"coinbasetag=old\n").unwrap();
        assert_eq!(check_datadir(&d).message, older(&d));
        assert!(older(&d).starts_with(&format!("{}/fbdd-older-", std::env::temp_dir().display())), "the folder's whole path");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The folders FreeBank uses as they are are named too, as the ones it moves aside or won't touch are.
    #[test]
    fn a_folder_freebank_uses_is_named() {
        let d = dir("usedasis");
        std::fs::write(d.join("debug.log"), b"old log").unwrap();
        let c = check_datadir(&d);
        let leftovers = format!(
            "{} holds only leftovers from an earlier start (no blocks, no wallet). FreeBank will use it as it is.",
            d.display()
        );
        assert_eq!((c.kind, c.message), ("new", leftovers));
        std::fs::write(d.join(DATADIR_MARK), b"").unwrap();
        let c = check_datadir(&d);
        assert_eq!((c.kind, c.message), ("ours", format!("FreeBank will keep using the data already in {}.", d.display())));
        std::fs::remove_file(d.join(DATADIR_MARK)).unwrap();
        // A beta node's folder without the mark: its block-hash cache has the pin.
        std::fs::create_dir_all(d.join("blocks")).unwrap();
        let mut pin = hex::decode(pin_hash()).unwrap();
        pin.reverse();
        let mut f = std::fs::File::create(d.join("mainblockhash.dat")).unwrap();
        f.seek(SeekFrom::Start(12 + pin_height() * 32)).unwrap();
        std::io::Write::write_all(&mut f, &pin).unwrap();
        drop(f);
        let c = check_datadir(&d);
        let beta = format!("{} already holds a FreeBank beta node's data; FreeBank will use it.", d.display());
        assert_eq!((c.kind, c.message), ("ours", beta));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A folder written with a slash at the end ("…/easynet/", as pasted) moves aside beside itself, by its own name,
    /// never into itself; and that name is one the move takes from the screen.
    #[test]
    fn a_folder_written_with_a_slash_at_the_end_moves_aside_beside_itself() {
        let d = dir("slash");
        std::fs::write(d.join("notes.txt"), b"mine").unwrap();
        let slashed = std::path::PathBuf::from(format!("{}/", d.display()));
        let away = away_path(&slashed);
        assert!(away.starts_with(&format!("{}.old-", d.display())), "{away}");
        assert_eq!(Path::new(&away).parent(), d.parent());
        assert!(is_away_name(&slashed, &away) && is_away_name(&d, &away));
        let c = check_datadir(&slashed);
        assert_eq!(c.kind, "other");
        assert!(c.away.unwrap().starts_with(&format!("{}.old-", d.display())));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A fresh disk's mount point holds only root's lost+found, and a folder a Mac has shown holds a .DS_Store: neither
    /// is anyone's data, so the folder is used as it is, not moved aside (a mount point can't be).
    #[cfg(unix)]
    #[test]
    fn a_disks_lost_and_found_and_system_litter_dont_count_as_files() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("litter");
        std::fs::create_dir_all(d.join("lost+found")).unwrap();
        std::fs::write(d.join("lost+found/#12"), b"x").unwrap();
        std::fs::set_permissions(d.join("lost+found"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let c = check_datadir(&d);
        std::fs::set_permissions(d.join("lost+found"), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!((c.kind, c.message.as_str(), c.away), ("new", "", None), "only lost+found");
        std::fs::remove_dir_all(d.join("lost+found")).unwrap();
        std::fs::write(d.join(".DS_Store"), b"Bud1").unwrap();
        assert_eq!(check_datadir(&d).kind, "new", "only a .DS_Store");
        // With leftovers of an earlier start, and litter in a subfolder too: still leftovers.
        std::fs::write(d.join("debug.log"), b"old log").unwrap();
        std::fs::create_dir_all(d.join("blocks/.fseventsd")).unwrap();
        std::fs::write(d.join("blocks/.DS_Store"), b"Bud1").unwrap();
        assert_eq!(check_datadir(&d).kind, "new");
        // Anything else is still someone's files.
        std::fs::write(d.join("blocks/blk00000.dat"), b"b").unwrap();
        assert_eq!(check_datadir(&d).kind, "other");
        std::fs::remove_file(d.join("blocks/blk00000.dat")).unwrap();
        std::fs::write(d.join("notes.txt"), b"mine").unwrap();
        assert_eq!(check_datadir(&d).kind, "other");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn grouping() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(967680), "967,680");
        assert_eq!(grouped(1234567), "1,234,567");
    }

    #[test]
    fn missing_or_conf_only_is_new() {
        let d = dir("conf");
        assert_eq!(check_datadir(&d.join("nope")).kind, "new");
        std::fs::write(d.join("freebank.conf"), b"coinbasetag=x\n").unwrap();
        let c = check_datadir(&d);
        assert_eq!(c.kind, "new");
        assert!(c.message.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A one-request HTTP server: the request line and headers it got, and its answer.
    fn answer_once(status: &str, body: &str) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let (status, body) = (status.to_string(), body.to_string());
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).unwrap();
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
        (addr, rx)
    }

    /// v0.2.5: the enforcer's tip over the Connect protocol, as freebankd asks it, with no grpcurl.
    #[tokio::test]
    async fn the_enforcer_is_asked_over_connect() {
        let hash = "00".repeat(32);
        let (addr, got) = answer_once("200 OK", &format!(r#"{{"blockHeaderInfo":{{"blockHash":{{"hex":"{hash}"}},"height":"967812"}}}}"#));
        let tip = enforcer_tip(&addr).await;
        assert_eq!(tip, Ok((967_812, hash)));
        let req = got.recv().unwrap().to_ascii_lowercase();
        assert!(req.starts_with("post /cusf.mainchain.v1.validatorservice/getchaintip http/1.1"), "{req}");
        assert!(req.contains("connect-protocol-version: 1") && req.contains("content-type: application/json"));
        // An error comes back as Connect's {"code", "message"}.
        let (addr, _kept) = answer_once("503 Service Unavailable", r#"{"code":"unavailable","message":"not synced"}"#);
        assert_eq!(enforcer_tip(&addr).await, Err("not synced".to_string()));
        // A redirect isn't followed (security review L7), and an answer that isn't JSON says its HTTP status.
        let (addr, _kept) = answer_once("307 Temporary Redirect\r\nLocation: http://192.0.2.1/x", "");
        assert_eq!(enforcer_tip(&addr).await, Err("an answer FreeBank couldn't read (HTTP 307)".to_string()));
        let (addr, _kept) = answer_once("404 Not Found", "nothing here");
        assert_eq!(enforcer_tip(&addr).await, Err("an answer FreeBank couldn't read (HTTP 404)".to_string()));
        // Nor is an endless answer read.
        let (addr, _kept) = answer_once("200 OK", &" ".repeat(70 * 1024));
        assert_eq!(enforcer_tip(&addr).await, Err("an answer too long to be the enforcer's".to_string()));
    }
}
