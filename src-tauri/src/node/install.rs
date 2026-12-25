//! Installing freebankd: pick the newest C++ release, check that its SHA256SUMS carries a good
//! signature from FreeBank's release key (SHA256SUMS.sig, pinned key in release_key.rs; releases
//! before v0.2.16 have none and are refused) before anything else is downloaded, download it and
//! check it against its line there, unpack it into the app's data folder, and write freebank.conf. Update takes the
//! same path. (grpcurl isn't fetched any more: freebankd talks to the enforcer without it since v0.2.17.)

use super::{
    detect, platform, release_key, seed_tag, NodeManager, DATADIR_MARK, release_download, releases_url,
};
use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// What the install screen shows. Stages run in order:
/// release, signature, download, verify, unpack, aside (only when the data folder is moved aside), config, start.
#[derive(Debug, Clone, Default, Serialize)]
pub struct InstallProgress {
    pub running: bool,
    pub done: bool,
    pub stage: String,
    pub tag: Option<String>,
    pub bytes: u64,
    pub total: Option<u64>,
    /// A short line under the current stage ("using BitWindow's grpcurl").
    pub note: Option<String>,
    pub error: Option<String>,
    /// Set by "Cancel"; the install stops before it writes anything.
    pub cancelled: bool,
    /// On the Update progress: "update", or "refetch" (the installed release downloaded and checked
    /// again), so the Node tab names the right steps.
    pub what: Option<String>,
    /// This install moves the data folder aside (`moves_aside`), in its own stage: the screen lists that step.
    pub aside: bool,
    /// Where the folder went once moved: the name the screen showed, or a fresh one if that was taken.
    pub moved_to: Option<String>,
}

/// The stages "Cancel" can stop: nothing has been written yet (bar the download in tmp/).
pub fn cancellable(stage: &str) -> bool {
    matches!(stage, "release" | "signature" | "download" | "verify")
}

/// Move on to `stage`, unless the install was cancelled. Checked and set under one lock, so a
/// cancel either lands before the stage starts or is refused.
fn enter(p: &Arc<std::sync::Mutex<InstallProgress>>, stage: &str) -> Result<(), String> {
    let mut s = p.lock().unwrap();
    if s.cancelled {
        return Err("Cancelled.".into());
    }
    s.stage = stage.into();
    s.note = None;
    Ok(())
}

const TAG_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// "freebank-" plus 4 characters that can't be misread.
pub fn suggest_tag() -> String {
    let mut rng = rand::thread_rng();
    let tail: String = (0..4)
        .map(|_| TAG_ALPHABET[rng.gen_range(0..TAG_ALPHABET.len())] as char)
        .collect();
    format!("freebank-{}", tail)
}

/// The name on your blocks: what freebankd accepts, minus what breaks freebank.conf.
pub fn validate_tag(t: &str) -> Result<(), String> {
    if t.is_empty() {
        return Err("Please enter a name.".into());
    }
    if t.len() > 64 {
        return Err("The name can be at most 64 characters.".into());
    }
    if t.bytes().any(|b| !(0x20..=0x7e).contains(&b)) {
        return Err("Use plain letters, digits, punctuation and spaces.".into());
    }
    if t.contains('#') {
        return Err("The name can't contain #.".into());
    }
    if t.starts_with(['"', '\'']) || t.ends_with(['"', '\'']) {
        return Err("No quotes around the name, please.".into());
    }
    if t.starts_with(' ') || t.ends_with(' ') {
        return Err("No spaces at the start or end.".into());
    }
    if t == seed_tag() {
        return Err(format!("{} is the FreeBank seed's name; pick your own.", seed_tag()));
    }
    Ok(())
}

/// The newest published C++ release of this network's line (v0.2.N; mainnet v1.x) that carries this network's archive
/// for this platform: non-draft, non-prerelease. (The retired Rust node is the v0.3.x line; GitHub's "latest" flag is
/// not relied on: from fork day it is mainnet's.) On easynet, the newest v0.2.N or v1.x (from v1.0.1, pre-releases
/// too) with an easynet build.
pub async fn find_release(http: &reqwest::Client) -> Result<String, String> {
    let list: serde_json::Value = http
        .get(releases_url())
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Couldn't reach GitHub for the release list ({}). Try again in a minute.", e))?
        .json()
        .await
        .map_err(|e| format!("GitHub's release list didn't parse: {}", e))?;
    newest_release(&list, crate::network::current(), platform()?.0)
}

/// The pick of `find_release` from GitHub's release list.
pub fn newest_release(list: &serde_json::Value, net: &crate::network::Network, triplet: &str) -> Result<String, String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["draft"] == false && (r["prerelease"] == false || net.line == crate::network::Line::V02ThenV1))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            let order = crate::network::order(net, tag)?;
            let asset = crate::network::asset_name(net, tag, triplet)?;
            // A release listing no assets at all is taken as before (the list may leave them out); one that lists
            // assets must carry this network's archive.
            let assets = r["assets"].as_array();
            let has = assets.map_or(true, |a| a.is_empty() || a.iter().any(|x| x["name"] == asset.as_str()));
            has.then(|| (order, tag.to_string()))
        })
        .max()
        .map(|(_, tag)| tag)
        .ok_or_else(|| format!("GitHub lists no FreeBank release for {} yet.", net.name))
}

/// GitHub's download servers sometimes answer a release file with a server error (502, 503, 504) or drop the
/// connection, and the next try works (a Mac's first run of v0.7.4 saw SHA256SUMS give 504s on and off). A
/// request is tried up to this many times, waiting a little longer each time.
const TRIES: u32 = 4;

/// `get` once, again after a server error or a dropped connection (not after a 4xx: that answer stands).
async fn get_retrying(http: &reqwest::Client, url: &str, timeout: Duration) -> Result<reqwest::Response, reqwest::Error> {
    let mut last = None;
    for attempt in 0..TRIES {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
        }
        match http.get(url).timeout(timeout).send().await {
            Ok(r) if r.status().is_server_error() && attempt + 1 < TRIES => last = r.error_for_status().err(),
            Ok(r) => return Ok(r),
            Err(e) if (e.is_connect() || e.is_timeout() || e.is_request()) && attempt + 1 < TRIES => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.expect("at least one try"))
}

/// Stream `url` to `dest`, reporting bytes as they arrive.
pub(crate) async fn download(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let mut resp = get_retrying(http, url, Duration::from_secs(900))
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Download failed: {} ({})", url, e))?;
    let total = resp.content_length();
    // The size is known as soon as the server answers, before the first bytes.
    progress(0, total);
    let mut f = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut got = 0u64;
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("Download interrupted: {}", e))? {
        f.write_all(&chunk).map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        progress(got, total);
    }
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

/// The most a small release file (SHA256SUMS, its signature) may be: they are a few kilobytes. The app's update check
/// reads them unasked, so a huge one must never fill memory (security review of v0.2.4, M1).
pub(crate) const SMALL_FILE_MAX: u64 = 64 * 1024;

/// A small file from a release, whole and byte for byte, at most SMALL_FILE_MAX. Ok(None) when the release has no
/// such file.
pub(crate) async fn download_bytes(http: &reqwest::Client, url: &str) -> Result<Option<Vec<u8>>, String> {
    let failed = |e: reqwest::Error| format!("Download failed: {} ({})", url, e);
    let resp = get_retrying(http, url, Duration::from_secs(60)).await.map_err(failed)?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let mut resp = resp.error_for_status().map_err(failed)?;
    let too_big = || format!("{} is far bigger than a checksums file, so it wasn't read.", url);
    if resp.content_length().is_some_and(|n| n > SMALL_FILE_MAX) {
        return Err(too_big());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(failed)? {
        if (body.len() + chunk.len()) as u64 > SMALL_FILE_MAX {
            return Err(too_big());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// SHA256SUMS as text, once its signature checks out: the very bytes that were verified.
/// `sig` is None when the release has no SHA256SUMS.sig (v0.2.15 and older).
fn signed_sums<'a>(tag: &str, sums: &'a [u8], sig: Option<&[u8]>) -> Result<&'a str, String> {
    let sig = sig.ok_or_else(|| format!("FreeBank {} isn't signed, so it wasn't installed.", tag))?;
    release_key::verify_sums(sums, sig).map_err(|why| {
        format!("The release's signature didn't check out, so nothing was installed ({}).", why)
    })?;
    std::str::from_utf8(sums)
        .map_err(|_| "The release's checksums file isn't plain text, so nothing was installed.".into())
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(|e| e.to_string())?;
    Ok(hex::encode(h.finalize()))
}

/// The hash listed for `name` in a sha256sum-style file ("<hash>  name" or "<hash> *name").
pub(crate) fn listed_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let hash = it.next()?;
        let file = it.next()?.trim_start_matches('*');
        (file == name).then(|| hash.to_lowercase())
    })
}

/// What the newest release says of this network's chain (`network::CHAIN_FILE`, easynet's from 22 November).
pub enum ReleaseChain {
    /// No signed checksums yet (they are signed after publishing): read again at the next check.
    Unsigned,
    /// Signed, with no chain file: a release from before the file, or the same chain.
    NoFile,
    /// The chain, with the three files it was checked against, to keep (`keep_chain`).
    Chain(crate::network::Chain, ChainFiles),
}

/// SHA256SUMS, its signature and the chain file, byte for byte as checked.
pub struct ChainFiles {
    sums: Vec<u8>,
    sig: Vec<u8>,
    file: Vec<u8>,
}

/// A chain file against SHA256SUMS and its signature: the signature, the file's line there, its hash, then its text
/// (`network::parse_chain`). Nothing unchecked is ever read as a chain, a kept copy included.
pub fn check_chain(net: &crate::network::Network, sums: &[u8], sig: &[u8], file: &[u8]) -> Result<crate::network::Chain, String> {
    check_chain_with(&release_key::key(), net, sums, sig, file)
}

fn check_chain_with(
    key: &str,
    net: &crate::network::Network,
    sums: &[u8],
    sig: &[u8],
    file: &[u8],
) -> Result<crate::network::Chain, String> {
    let name = crate::network::CHAIN_FILE;
    release_key::verify_with(key, sums, sig)
        .map_err(|why| format!("The release's signature didn't check out, so its {} wasn't taken ({}).", name, why))?;
    let sums = std::str::from_utf8(sums).map_err(|_| "The release's checksums file isn't plain text.".to_string())?;
    let want = listed_hash(sums, name)
        .ok_or_else(|| format!("{} isn't in the release's signed checksums, so it wasn't taken.", name))?;
    if hex::encode(Sha256::digest(file)) != want {
        return Err(format!("The release's {} didn't match its signed checksums, so it wasn't taken.", name));
    }
    let text = std::str::from_utf8(file).map_err(|_| format!("The release's {} isn't plain text.", name))?;
    crate::network::parse_chain(net, text)
}

/// Read `tag`'s chain file, checked (`check_chain`). The checksums' signature is checked before the file is fetched.
pub async fn release_chain(
    http: &reqwest::Client,
    net: &crate::network::Network,
    tag: &str,
) -> Result<ReleaseChain, String> {
    let base = format!("{}/{}", release_download(), tag);
    let Some(sums) = download_bytes(http, &format!("{}/SHA256SUMS", base)).await? else {
        return Ok(ReleaseChain::Unsigned);
    };
    let Some(sig) = download_bytes(http, &format!("{}/SHA256SUMS.sig", base)).await? else {
        return Ok(ReleaseChain::Unsigned);
    };
    release_key::verify_sums(&sums, &sig).map_err(|why| {
        format!("FreeBank {}'s signature didn't check out, so its chain wasn't read ({}).", tag, why)
    })?;
    if listed_hash(&String::from_utf8_lossy(&sums), crate::network::CHAIN_FILE).is_none() {
        return Ok(ReleaseChain::NoFile);
    }
    let file = download_bytes(http, &format!("{}/{}", base, crate::network::CHAIN_FILE))
        .await?
        .ok_or_else(|| format!("FreeBank {}'s checksums list {}, but the release doesn't have it.", tag, crate::network::CHAIN_FILE))?;
    let chain = check_chain(net, &sums, &sig, &file)?;
    crate::network::carried_by(net, &chain, tag)?;
    Ok(ReleaseChain::Chain(chain, ChainFiles { sums, sig, file }))
}

/// Where the chain taken from a release is kept, with what it was checked against: `release-chain/` in the network's
/// folder.
const KEPT_CHAIN: &str = "release-chain";
const KEPT_FILES: [&str; 3] = ["SHA256SUMS", "SHA256SUMS.sig", crate::network::CHAIN_FILE];

/// Keep a chain just taken, replacing the one kept before.
pub fn keep_chain(app_dir: &Path, f: &ChainFiles) -> Result<(), String> {
    let dir = app_dir.join(KEPT_CHAIN);
    let new = app_dir.join(format!("{}.new", KEPT_CHAIN));
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
    for (name, bytes) in KEPT_FILES.iter().zip([&f.sums, &f.sig, &f.file]) {
        std::fs::write(new.join(name), bytes).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir_all(&dir);
    crate::fsmove::move_path(&new, &dir).map_err(|e| e.to_string())
}

/// The chain kept from a release, checked again exactly as when it was taken. None: none kept. Err: a kept copy that
/// no longer checks out, which is never used.
pub fn kept_chain(app_dir: &Path, net: &crate::network::Network) -> Option<Result<crate::network::Chain, String>> {
    kept_chain_with(&release_key::key(), app_dir, net)
}

fn kept_chain_with(
    key: &str,
    app_dir: &Path,
    net: &crate::network::Network,
) -> Option<Result<crate::network::Chain, String>> {
    let dir = app_dir.join(KEPT_CHAIN);
    let read = |n: &str| std::fs::read(dir.join(n)).ok();
    let (sums, sig, file) = (read(KEPT_FILES[0]), read(KEPT_FILES[1]), read(KEPT_FILES[2]));
    if sums.is_none() && sig.is_none() && file.is_none() {
        return None;
    }
    Some(match (sums, sig, file) {
        (Some(sums), Some(sig), Some(file)) => check_chain_with(key, net, &sums, &sig, &file),
        _ => Err("The kept copy of the network's chain is incomplete, so it isn't used.".into()),
    })
}

pub(crate) fn untar_gz(archive: &Path, dest: &Path) -> Result<(), String> {
    let f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(f));
    a.set_preserve_permissions(true);
    a.unpack(dest).map_err(|e| format!("Couldn't unpack {}: {}", archive.display(), e))
}

/// Does this program run here? (`-version` for both freebankd and grpcurl.)
fn runs(bin: &Path) -> bool {
    std::process::Command::new(bin)
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub(crate) fn unquarantine(p: &Path) {
    let _ = std::process::Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(p)
        .output();
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn unquarantine(_: &Path) {}

/// Written into releases/<tag>/ once its archive has passed the signature and hash checks; it holds
/// the archive's SHA-256. Only a release with it is run or reused (NodeManager::verified). One
/// unpacked any other way (by an earlier build of the app that didn't check signatures) isn't
/// started: it is downloaded and checked again first (`run_refetch`, or install again).
pub(crate) const VERIFIED: &str = ".verified";

/// The first release with a signed SHA256SUMS (v0.2.16). An older one can't be checked, so a node
/// installed from it is updated instead of downloaded again.
pub const FIRST_SIGNED: u32 = 16;

/// Is releases/<tag> one this code checked, and does it run? A copy without the marker is never
/// run, not even for -version.
fn already_verified(mgr: &NodeManager, tag: &str) -> bool {
    let bin = mgr.freebankd(tag);
    mgr.release_dir(tag).join(VERIFIED).is_file() && bin.is_file() && runs(&bin)
}

/// Stages signature, download, verify: check SHA256SUMS's signature and find `asset` in it, and
/// only then download `asset` from `base` into `archive` and check it against that line. An
/// unsigned or badly signed release costs no download. Returns the archive's SHA-256.
async fn fetch_checked(
    http: &reqwest::Client,
    base: &str,
    tag: &str,
    asset: &str,
    archive: &Path,
    p: &Arc<std::sync::Mutex<InstallProgress>>,
) -> Result<String, String> {
    set(p, |s| {
        s.stage = "signature".into();
        s.note = None;
    });
    let sums = download_bytes(http, &format!("{}/SHA256SUMS", base)).await?;
    let sig = download_bytes(http, &format!("{}/SHA256SUMS.sig", base)).await?;
    let sums = sums.ok_or_else(|| format!("FreeBank {} has no checksums file, so it wasn't installed.", tag))?;
    let sums = signed_sums(tag, &sums, sig.as_deref())?;
    let want = listed_hash(sums, asset).ok_or(if asset.contains("-apple-darwin") && asset.contains("x86_64") {
        format!(
            "FreeBank {} has no build for Intel Macs yet ({} isn't in the release's signed checksums). \
             It comes with a later FreeBank release; nothing was installed.",
            tag, asset
        )
    } else {
        format!("{} isn't in the release's signed checksums.", asset)
    })?;

    set(p, |s| {
        s.stage = "download".into();
        s.note = Some(asset.to_string());
    });
    let prog = p.clone();
    download(http, &format!("{}/{}", base, asset), archive, move |got, total| {
        set(&prog, |s| {
            s.bytes = got;
            s.total = total;
        })
    })
    .await?;

    set(p, |s| {
        s.stage = "verify".into();
        s.note = None;
    });
    let got = sha256_file(archive)?;
    if want != got {
        return Err(format!(
            "The download didn't match its signed checksums, so nothing was installed. Please try again. (expected {}, got {})",
            want, got
        ));
    }
    Ok(got)
}

/// Download `tag` for this machine, check SHA256SUMS's signature and the download against it,
/// and unpack it into releases/<tag>/. Skipped when this code already did that and it runs.
/// This is the only way a freebankd gets into releases/, for install and Update alike.
async fn fetch_release(
    mgr: &NodeManager,
    tag: &str,
    p: &Arc<std::sync::Mutex<InstallProgress>>,
    tmp: &Path,
) -> Result<(), String> {
    let (triplet, _) = platform()?;
    let bin = mgr.freebankd(tag);
    if already_verified(mgr, tag) {
        enter(p, "unpack")?;
        set(p, |s| s.note = Some(format!("FreeBank {} is already downloaded.", tag)));
        return Ok(());
    }
    let asset = crate::network::asset_name(crate::network::current(), tag, triplet)
        .ok_or_else(|| format!("{} isn't a FreeBank release for {}.", tag, crate::network::current().name))?;
    let base = format!("{}/{}", release_download(), tag);
    let archive = tmp.join(&asset);
    let got = fetch_checked(&mgr.http, &base, tag, &asset, &archive, p).await?;

    enter(p, "unpack")?;
    let rel = mgr.release_dir(tag);
    let _ = std::fs::remove_dir_all(&rel);
    std::fs::create_dir_all(&rel).map_err(|e| e.to_string())?;
    untar_gz(&archive, &rel)?;
    unquarantine(&rel);
    if !bin.is_file() {
        return Err(format!("The release archive has no {}/bin/freebankd.", crate::network::current().asset));
    }
    if !runs(&bin) {
        return Err("freebankd doesn't run on this machine.".into());
    }
    std::fs::write(rel.join(VERIFIED), format!("{}\n", got)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Update, run as a background task; the Node tab polls `mgr.update`.
/// Stages: release, signature, download, verify, unpack, stop, start. The old release folder is kept.
pub async fn run_update(mgr: Arc<NodeManager>) {
    let p = mgr.update.clone();
    let result = update(&mgr).await;
    set(&p, |s| {
        s.running = false;
        match result {
            Ok(()) => s.done = true,
            Err(_) if s.cancelled => {}
            Err(e) => s.error = Some(e),
        }
    });
}

async fn update(mgr: &Arc<NodeManager>) -> Result<(), String> {
    let p = mgr.update.clone();
    mgr.still_here()?;
    let old = mgr
        .settings
        .lock()
        .await
        .installed_tag
        .clone()
        .ok_or("This app didn't install the FreeBank node, so it can't update it.")?;
    let ours = super::process::child_alive(mgr).await;
    if !ours {
        let s = mgr.settings.lock().await.clone();
        if detect::probe(&mgr.http, &s).await.state != detect::RpcState::Down {
            return Err("A FreeBank node started by another program is running. \
                        Stop it there first, then update."
                .into());
        }
    }

    set(&p, |s| s.stage = "release".into());
    let tag = mgr.latest_release(true).await?;
    set(&p, |s| s.tag = Some(tag.clone()));
    // Easynet: the chain this release runs on, read before anything is installed, so the old chain's data moves aside
    // for it at the start. A chain file that doesn't check out stops the update here.
    mgr.read_chain(&tag).await?;
    let net = crate::network::current();
    if crate::network::order(net, &tag) <= crate::network::order(net, &old) {
        set(&p, |s| s.note = Some(format!("{} is already the newest.", old)));
        return Ok(());
    }

    let tmp = mgr.app_dir.join("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    fetch_release(mgr, &tag, &p, &tmp).await?;
    let _ = std::fs::remove_dir_all(&tmp);

    set(&p, |s| {
        s.stage = "stop".into();
        s.note = None;
    });
    // Held through the start too: between the stop and the start the node's status says "Updating to …", never that it
    // has stopped (the screens show a stopped node as one to start).
    let _busy = mgr.busy(&format!("Updating to {}…", tag))?;
    let running = super::process::child_alive(mgr).await;
    if running {
        super::process::stop(mgr).await?;
    }
    let mut s = mgr.settings.lock().await.clone();
    s.record_install(&tag);
    mgr.save_settings(s).await?;

    set(&p, |s| s.stage = "start".into());
    // From a release the chain no longer runs on (it was refused at its start): the new one starts at once.
    if running || crate::network::below_min(net, &old) {
        super::process::start(mgr).await?;
    } else {
        set(&p, |s| s.note = Some("The FreeBank node was stopped; start it when you're ready.".into()));
    }
    Ok(())
}

/// "Download it again and check it", for an installed release this code never checked (an earlier
/// build of the app installed it without the signature check, so it isn't started): the same tag
/// again through the signature and hash checks, or, for a release from before signatures (older
/// than v0.2.16), the update to the newest. Runs on the Update progress, which the Node tab shows.
pub async fn run_refetch(mgr: Arc<NodeManager>) {
    let p = mgr.update.clone();
    let result = refetch(&mgr).await;
    set(&p, |s| {
        s.running = false;
        match result {
            Ok(()) => s.done = true,
            Err(e) => s.error = Some(e),
        }
    });
}

async fn refetch(mgr: &Arc<NodeManager>) -> Result<(), String> {
    let p = mgr.update.clone();
    mgr.still_here()?;
    let tag = mgr
        .settings
        .lock()
        .await
        .installed_tag
        .clone()
        .ok_or("FreeBank isn't installed yet.")?;
    // Releases before v0.2.16 have no signature (v0.2.7.1 among them): such a tag is updated instead. Every v1.x is
    // signed (easynet runs them since v0.6.10).
    if tag.starts_with("v0.2.") && super::patch(&tag).map_or(true, |n| n < FIRST_SIGNED) {
        set(&p, |s| s.what = Some("update".into()));
        return update(mgr).await;
    }
    set(&p, |s| {
        s.stage = "release".into();
        s.tag = Some(tag.clone());
    });
    let tmp = mgr.app_dir.join("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    // The unchecked copy is never reused: fetch_release reuses only a folder with the marker.
    fetch_release(mgr, &tag, &p, &tmp).await?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

/// Write the name into freebank.conf, keeping every other line the user has there. The file may
/// hold an RPC password, so it is only ever readable by its owner (0600), as freebankd's own files.
pub fn write_conf(datadir: &Path, tag: &str) -> Result<(), String> {
    std::fs::create_dir_all(datadir).map_err(|e| e.to_string())?;
    let path = datadir.join("freebank.conf");
    let mut out = match std::fs::read_to_string(&path) {
        Ok(old) => old
            .lines()
            .filter(|l| !l.starts_with("coinbasetag="))
            .map(|l| format!("{}\n", l))
            .collect::<String>(),
        Err(_) => "# FreeBank node settings. Written by the FreeBank app.\n".to_string(),
    };
    out.push_str(&format!("coinbasetag={}\n", tag));
    let tmp = datadir.join("freebank.conf.new");
    // A leftover from an interrupted write would keep its own permissions: start afresh.
    let _ = std::fs::remove_file(&tmp);
    let mut f = private_file(&tmp).map_err(|e| format!("Couldn't write {}: {}", tmp.display(), e))?;
    f.write_all(out.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("Couldn't write {}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// A new file only its owner can read and write (0600 on Unix). Fails if it exists.
pub fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// The config stage's first step. The data folder was looked at before the download, which takes a
/// while: another program (BitWindow's FreeBank uses the same default folder) may have started a
/// node in it or filled it since. So it is looked at again, and nothing is changed unless it is as
/// the user saw it (`seen`) and no node holds it. Then an "other" folder, or an "earlier" one the
/// user chose to start afresh from (`move_aside`), is moved aside, as agreed: only now, past the last
/// point "Cancel" can stop the install, so a cancel or a failed download never leaves it moved.
/// Returns where it went.
fn settle_datadir(
    datadir: &Path,
    seen: &detect::DatadirCheck,
    created: &[String],
    move_aside: bool,
) -> Result<Option<String>, String> {
    settle_datadir_with(datadir, seen, created, move_aside, &|a, b| std::fs::rename(a, b))
}

/// `settle_datadir` with the move's rename given, so that a test can make it fail.
fn settle_datadir_with(
    datadir: &Path,
    seen: &detect::DatadirCheck,
    created: &[String],
    move_aside: bool,
    rename: &crate::fsmove::Rename,
) -> Result<Option<String>, String> {
    if let Some(u) = super::lock::in_use(datadir, &[]) {
        return Err(format!(
            "{} Nothing was changed. Stop it first, or choose another data folder under Advanced.",
            u.say()
        ));
    }
    let now = detect::setup_check(datadir, created);
    if now.kind != seen.kind || now.has_wallet != seen.has_wallet {
        return Err(format!(
            "{} changed while FreeBank was downloading, so nothing was changed. Go back to look at it again, then install.",
            datadir.display()
        ));
    }
    if !moves_aside(seen, move_aside) {
        return Ok(None);
    }
    // The name the screen showed while it is still free; taken since (a folder made meanwhile), a fresh one.
    let away = seen
        .away
        .clone()
        .filter(|a| std::fs::symlink_metadata(a).is_err())
        .unwrap_or_else(|| detect::away_path(datadir));
    crate::fsmove::move_with(datadir, Path::new(&away), rename).map_err(|e| {
        if crate::fsmove::mount_refused(datadir, &e) {
            // Shown on the install screen, whose button is "Try again".
            format!(
                "{} is a disk or mount of its own, so FreeBank can't move it aside. Move what's in it somewhere \
                 else, then press Try again.",
                datadir.display()
            )
        } else {
            format!("Couldn't move {} aside: {}", datadir.display(), e)
        }
    })?;
    Ok(Some(away))
}

/// The install moves the data folder aside: a folder this node can't use (once agreed: the install refuses it
/// otherwise), or an earlier install's that the user chose to start afresh from.
fn moves_aside(seen: &detect::DatadirCheck, move_aside: bool) -> bool {
    seen.kind == "other" || (seen.kind == "earlier" && move_aside)
}

/// What an install records about its data folder: one it created, or an earlier install's it was
/// told to use, is FreeBank's own (Obliterate ticks it); one it moved aside is called that.
fn record_folder(s: &mut super::Settings, datadir: &str, creates_datadir: bool, moved: Option<String>) {
    if creates_datadir {
        s.add_created(datadir);
    }
    // Recorded, so Obliterate calls only these (and a restore's) "moved aside by FreeBank".
    if let Some(away) = moved {
        s.moved_aside.push(away);
    }
}

fn set(p: &Arc<std::sync::Mutex<InstallProgress>>, f: impl FnOnce(&mut InstallProgress)) {
    f(&mut p.lock().unwrap());
}

/// The whole install, run as a background task; the screen polls `mgr.install`.
pub async fn run(mgr: Arc<NodeManager>, tag_name: String, move_aside: bool, away: Option<String>) {
    let p = mgr.install.clone();
    let result = install(&mgr, &tag_name, move_aside, away).await;
    set(&p, |s| {
        s.running = false;
        match result {
            Ok(()) => s.done = true,
            Err(e) => s.error = Some(e),
        }
    });
}

async fn install(mgr: &Arc<NodeManager>, tag_name: &str, move_aside: bool, shown: Option<String>) -> Result<(), String> {
    let p = mgr.install.clone();
    mgr.still_here()?;
    platform()?;
    validate_tag(tag_name)?;
    let settings = mgr.settings.lock().await.clone();
    let datadir = PathBuf::from(&settings.datadir);

    // Settle the data folder before anything is downloaded, so a refusal costs nothing. A node
    // running there on another port (BitWindow's FreeBank uses the same default folder) holds its lock.
    if let Some(u) = super::lock::in_use(&datadir, &[]) {
        return Err(format!("{} Stop it first, or choose another data folder under Advanced.", u.say()));
    }
    let mut dd = detect::setup_check(&datadir, &settings.created());
    // The name Setup's card showed ("Move to …"), picked once when the card came up, is the one the move uses.
    if let Some(a) = shown.filter(|a| detect::is_away_name(&datadir, a)) {
        dd.away = Some(a);
    }
    // Missing, empty or only leftovers, or moved aside at the config stage: this install creates
    // the folder, and it is recorded so "Obliterate" may remove it. So is an earlier install's folder
    // the user chose to use. Another folder in use (a beta node's) stays unrecorded.
    let creates_datadir = dd.kind != "ours";
    // Another node's chain data is never moved; data this node can't use only once agreed.
    if dd.kind == "node" || (dd.kind == "other" && !move_aside) {
        return Err(dd.message);
    }
    let aside = moves_aside(&dd, move_aside);

    set(&p, |s| {
        s.stage = "release".into();
        s.aside = aside;
    });
    let tag = mgr.latest_release(true).await?;
    set(&p, |s| s.tag = Some(tag.clone()));

    let tmp = mgr.app_dir.join("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    fetch_release(mgr, &tag, &p, &tmp).await?;

    // The folder's move is a stage of its own, so a move that fails marks that step, not the name's.
    set(&p, |s| {
        s.stage = if aside { "aside" } else { "config" }.into();
        s.note = None;
    });
    // Off the async runtime: a move to another disk copies the whole folder (fsmove).
    let moved = {
        let (d, created) = (datadir.clone(), settings.created());
        crate::fsmove::off_runtime(move || settle_datadir(&d, &dd, &created, move_aside)).await??
    };
    set(&p, |s| {
        s.stage = "config".into();
        s.moved_to = moved.clone();
    });
    if let Some(a) = &moved {
        crate::activity::note(&format!("setup: moved {} aside, to {}", datadir.display(), a));
    }
    std::fs::create_dir_all(&datadir).map_err(|e| e.to_string())?;
    std::fs::write(datadir.join(DATADIR_MARK), b"").map_err(|e| e.to_string())?;
    write_conf(&datadir, tag_name)?;
    let mut s2 = mgr.settings.lock().await.clone();
    s2.record_install(&tag);
    record_folder(&mut s2, &settings.datadir, creates_datadir, moved);
    mgr.save_settings(s2).await?;
    let _ = std::fs::remove_dir_all(&tmp);

    set(&p, |s| s.stage = "start".into());
    super::process::start(mgr).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_moves_aside_when_it_isnt_freebanks_or_the_user_starts_fresh() {
        let seen = |kind| detect::DatadirCheck { kind, message: String::new(), away: None, has_wallet: false, tag: None, height: None };
        assert!(moves_aside(&seen("other"), true));
        assert!(moves_aside(&seen("earlier"), true), "Start fresh");
        assert!(!moves_aside(&seen("earlier"), false), "Use it");
        assert!(!moves_aside(&seen("new"), true));
        assert!(!moves_aside(&seen("ours"), true));
        assert!(!moves_aside(&seen("node"), true), "another node's chain data, never");
    }

    #[test]
    fn tags() {
        assert!(validate_tag("freebank-ab2c").is_ok());
        assert!(validate_tag("Jo's pool, Leeds").is_ok());
        assert!(validate_tag("").is_err());
        assert!(validate_tag(&"x".repeat(65)).is_err());
        assert!(validate_tag("a#b").is_err());
        assert!(validate_tag("\"quoted\"").is_err());
        assert!(validate_tag(" lead").is_err());
        assert!(validate_tag("caf\u{e9}").is_err());
        assert!(validate_tag(seed_tag()).is_err());
        let t = suggest_tag();
        assert_eq!(t.len(), 13);
        assert!(validate_tag(&t).is_ok());
    }

    #[test]
    fn the_newest_release_of_each_line() {
        use crate::network::{BETA, EASYNET, MAINNET};
        let both = |v: &str| serde_json::json!([
            {"name": format!("freebank-{v}-x86_64-linux-gnu.tar.gz")},
            {"name": format!("freebank-easynet-{v}-x86_64-linux-gnu.tar.gz")},
        ]);
        let list = serde_json::json!([
            {"tag_name": "v1.0.2", "draft": true, "prerelease": false, "assets": both("1.0.2")},
            {"tag_name": "v1.0.1", "draft": false, "prerelease": true, "assets": both("1.0.1")},
            {"tag_name": "v1.0.0", "draft": false, "prerelease": true, "assets": both("1.0.0")},
            {"tag_name": "v0.3.5", "draft": false, "prerelease": true, "assets": []},
            {"tag_name": "v0.2.29", "draft": false, "prerelease": false, "assets": both("0.2.29")},
        ]);
        let t = "x86_64-linux-gnu";
        assert_eq!(newest_release(&list, &EASYNET, t).unwrap(), "v1.0.1", "easynet takes v1.x pre-releases");
        assert_eq!(newest_release(&list, &BETA, t).unwrap(), "v0.2.29");
        assert!(newest_release(&list, &MAINNET, t).is_err(), "mainnet waits for a full release");
        assert!(newest_release(&list, &EASYNET, "arm64-apple-darwin").is_err(), "no easynet build for that platform");
    }

    #[test]
    fn sums() {
        let s = "abc123  freebank-0.2.15-x86_64-linux-gnu.tar.gz\nDEF *other.tar.gz\n";
        assert_eq!(listed_hash(s, "freebank-0.2.15-x86_64-linux-gnu.tar.gz").as_deref(), Some("abc123"));
        assert_eq!(listed_hash(s, "other.tar.gz").as_deref(), Some("def"));
        assert_eq!(listed_hash(s, "missing"), None);
    }

    #[test]
    fn sums_must_be_signed() {
        let sums = include_bytes!("../../testdata/v0.2.16/SHA256SUMS");
        let sig = include_bytes!("../../testdata/v0.2.16/SHA256SUMS.sig");
        let other = include_bytes!("../../testdata/other-key/SHA256SUMS.sig");

        let text = signed_sums("v0.2.16", sums, Some(sig)).unwrap();
        assert_eq!(
            listed_hash(text, "freebank-0.2.16-x86_64-linux-gnu.tar.gz").as_deref(),
            Some("b19da93fcf2ea3195e90ea441acbdd16f669f43fdecc225721ddc48d152ee253")
        );

        assert_eq!(
            signed_sums("v0.2.15", sums, None).unwrap_err(),
            "FreeBank v0.2.15 isn't signed, so it wasn't installed."
        );
        let bad = signed_sums("v0.2.16", sums, Some(other)).unwrap_err();
        assert!(bad.starts_with("The release's signature didn't check out, so nothing was installed"), "{}", bad);
        let mut changed = sums.to_vec();
        changed[0] = if changed[0] == b'0' { b'1' } else { b'0' };
        assert!(signed_sums("v0.2.16", &changed, Some(sig)).is_err());
    }

    /// A local stand-in for a release's download folder: serves `files` by path (404 for anything
    /// else) and records every path asked for. One request per connection.
    fn serve(files: Vec<(String, Vec<u8>)>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { return };
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() {
                    continue;
                }
                let mut header = String::new();
                while reader.read_line(&mut header).map(|n| n > 2).unwrap_or(false) {
                    header.clear();
                }
                let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(path.clone());
                let (status, body) = match files.iter().find(|(p, _)| *p == path) {
                    Some((_, b)) => ("200 OK", b.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    status,
                    body.len()
                );
                let _ = conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(&body));
            }
        });
        (url, asked)
    }

    /// GitHub's servers answering 504 on and off (11-09): the small-file fetch tries again and gets the file; a 404 still
    /// means the release has no such file, at once.
    #[tokio::test]
    async fn a_release_file_is_fetched_again_after_server_errors() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut n = 0;
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { return };
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                let mut header = String::new();
                while reader.read_line(&mut header).map(|k| k > 2).unwrap_or(false) {
                    header.clear();
                }
                n += 1;
                let (status, body): (&str, &[u8]) = if first.contains("/missing") {
                    ("404 Not Found", b"")
                } else if n <= 2 {
                    ("504 Gateway Time-out", b"")
                } else {
                    ("200 OK", b"sums")
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(body));
            }
        });
        let http = reqwest::Client::new();
        assert_eq!(download_bytes(&http, &format!("{url}/SHA256SUMS")).await.unwrap(), Some(b"sums".to_vec()));
        assert_eq!(download_bytes(&http, &format!("{url}/missing")).await.unwrap(), None);
    }

    /// fetch_checked against a release with the given SHA256SUMS.sig (None: the release has none)
    /// and archive bytes. Returns the result, the stage it stopped in, and the paths it asked for.
    async fn fetch_from(sig: Option<&[u8]>, asset: &str, archive: &[u8]) -> (Result<String, String>, String, Vec<String>) {
        let sums = include_bytes!("../../testdata/v0.2.16/SHA256SUMS");
        let mut files = vec![
            ("/v0.2.16/SHA256SUMS".to_string(), sums.to_vec()),
            (format!("/v0.2.16/{}", asset), archive.to_vec()),
        ];
        if let Some(sig) = sig {
            files.push(("/v0.2.16/SHA256SUMS.sig".to_string(), sig.to_vec()));
        }
        let (url, asked) = serve(files);
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let d = std::env::temp_dir().join(format!("fbfetch-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        let p = Arc::new(std::sync::Mutex::new(InstallProgress::default()));
        let base = format!("{}/v0.2.16", url);
        let r = fetch_checked(&http, &base, "v0.2.16", asset, &d.join(asset), &p).await;
        std::fs::remove_dir_all(&d).unwrap();
        let stage = p.lock().unwrap().stage.clone();
        let asked = asked.lock().unwrap().clone();
        (r, stage, asked)
    }

    #[tokio::test]
    async fn signature_checked_before_the_download() {
        let asset = "freebank-0.2.16-x86_64-linux-gnu.tar.gz";
        let archive_path = format!("/v0.2.16/{}", asset);
        let sig = include_bytes!("../../testdata/v0.2.16/SHA256SUMS.sig");
        let other = include_bytes!("../../testdata/other-key/SHA256SUMS.sig");

        // No SHA256SUMS.sig: refused in the signature stage, and the archive is never asked for.
        let (r, stage, asked) = fetch_from(None, asset, b"archive").await;
        assert_eq!(r.unwrap_err(), "FreeBank v0.2.16 isn't signed, so it wasn't installed.");
        assert_eq!(stage, "signature");
        assert!(!asked.contains(&archive_path), "{:?}", asked);

        // Signed with another key: the same.
        let (r, stage, asked) = fetch_from(Some(other), asset, b"archive").await;
        let e = r.unwrap_err();
        assert!(e.starts_with("The release's signature didn't check out"), "{}", e);
        assert_eq!(stage, "signature");
        assert!(!asked.contains(&archive_path), "{:?}", asked);

        // Well signed, but this build isn't on the list: nothing downloaded either.
        let (r, _, asked) = fetch_from(Some(sig), "freebank-0.2.16-riscv64-linux-gnu.tar.gz", b"archive").await;
        assert!(r.unwrap_err().contains("isn't in the release's signed checksums"));
        assert!(!asked.iter().any(|a| a.ends_with(".tar.gz")), "{:?}", asked);

        // An Intel Mac, before freebankd publishes a build for it: said plainly, nothing downloaded.
        let (r, _, asked) = fetch_from(Some(sig), "freebank-0.2.16-x86_64-apple-darwin.tar.gz", b"archive").await;
        let e = r.unwrap_err();
        assert!(e.starts_with("FreeBank v0.2.16 has no build for Intel Macs yet"), "{}", e);
        assert!(!asked.iter().any(|a| a.ends_with(".tar.gz")), "{:?}", asked);

        // Well signed: the archive is downloaded after the signature files, then checked against it.
        let (r, stage, asked) = fetch_from(Some(sig), asset, b"not the release").await;
        let e = r.unwrap_err();
        assert!(
            e.starts_with("The download didn't match its signed checksums, so nothing was installed. Please try again."),
            "{}",
            e
        );
        assert_eq!(stage, "verify");
        assert_eq!(asked, ["/v0.2.16/SHA256SUMS", "/v0.2.16/SHA256SUMS.sig", archive_path.as_str()]);
    }

    #[cfg(unix)]
    #[test]
    fn only_checked_releases_are_reused() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("fbverified-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mgr = NodeManager::new(d.clone());
        assert!(!already_verified(&mgr, "v0.2.16"));

        // A freebankd that runs, unpacked by something other than this code (no marker): never reused.
        let bin = mgr.freebankd("v0.2.16");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!already_verified(&mgr, "v0.2.16"));

        // With the marker fetch_release writes after the checks, it is.
        std::fs::write(mgr.release_dir("v0.2.16").join(VERIFIED), "b19da93f\n").unwrap();
        assert!(already_verified(&mgr, "v0.2.16"));
        // Marked but gone or broken: downloaded again.
        std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
        assert!(!already_verified(&mgr, "v0.2.16"));
        std::fs::remove_file(&bin).unwrap();
        assert!(!already_verified(&mgr, "v0.2.16"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn conf_keeps_other_lines() {
        let d = std::env::temp_dir().join(format!("fbconf-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("freebank.conf"), "rpcport=9000\ncoinbasetag=old\n").unwrap();
        write_conf(&d, "new name").unwrap();
        let c = std::fs::read_to_string(d.join("freebank.conf")).unwrap();
        assert_eq!(c, "rpcport=9000\ncoinbasetag=new name\n");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// freebank.conf can hold an RPC password: it is only ever readable by its owner, however it
    /// was before and whatever the umask (the review's probe: 0600 became 0644).
    #[cfg(unix)]
    #[test]
    fn conf_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("fbconfmode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let conf = d.join("freebank.conf");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let old = unsafe { libc::umask(0o022) };
        // A new file, an owner-only one, one v0.1.1 left readable, and a leftover temp file.
        write_conf(&d, "first").unwrap();
        let fresh = mode(&conf);
        std::fs::write(&conf, "rpcuser=u\nrpcpassword=not-a-real-one\n").unwrap();
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_conf(&d, "second").unwrap();
        let kept = mode(&conf);
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(d.join("freebank.conf.new"), "stale").unwrap();
        std::fs::set_permissions(d.join("freebank.conf.new"), std::fs::Permissions::from_mode(0o666)).unwrap();
        write_conf(&d, "third").unwrap();
        let tightened = mode(&conf);
        unsafe { libc::umask(old) };
        assert_eq!((fresh, kept, tightened), (0o600, 0o600, 0o600));
        let c = std::fs::read_to_string(&conf).unwrap();
        assert_eq!(c, "rpcuser=u\nrpcpassword=not-a-real-one\ncoinbasetag=third\n");
        assert!(!d.join("freebank.conf.new").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A data folder that is a mount point can't be moved aside: said plainly, and nothing moves.
    #[cfg(unix)]
    #[test]
    fn a_data_folder_that_is_a_mount_point_is_said_plainly_and_stays() {
        let d = super::super::testnode::temp("settle-mount");
        let datadir = d.join(".freebank");
        std::fs::create_dir_all(datadir.join("blocks")).unwrap();
        std::fs::write(datadir.join("wallet.dat"), b"theirs").unwrap();
        let seen = detect::check_datadir(&datadir);
        assert_eq!(seen.kind, "other");
        // A rename of a mount point is refused as busy (EBUSY).
        let mounted = |_: &Path, _: &Path| -> std::io::Result<()> { Err(std::io::Error::from_raw_os_error(16)) };
        let err = settle_datadir_with(&datadir, &seen, &[], true, &mounted).unwrap_err();
        assert_eq!(
            err,
            format!(
                "{} is a disk or mount of its own, so FreeBank can't move it aside. Move what's in it somewhere \
                 else, then press Try again.",
                datadir.display()
            )
        );
        assert!(datadir.join("wallet.dat").is_file() && datadir.join("blocks").is_dir(), "nothing moved");
        assert!(!Path::new(seen.away.as_deref().unwrap()).exists(), "nothing aside");
        // Any other failure keeps its own text.
        let denied = |_: &Path, _: &Path| -> std::io::Result<()> { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) };
        let err = settle_datadir_with(&datadir, &seen, &[], true, &denied).unwrap_err();
        assert!(err.starts_with(&format!("Couldn't move {} aside: ", datadir.display())), "{err}");
        let _ = std::fs::remove_dir_all(&d);
        // The words name the install screen's button: it must stay "Try again".
        let setup = include_str!("../../../src/components/Setup.svelte");
        let shown = setup.find("{#if install?.error}").expect("the install screen shows its error");
        assert!(
            setup[shown..].split("{:else").next().unwrap().contains("<button on:click={startInstall}>Try again</button>"),
            "the install error's button"
        );
    }

    /// Finding 7: the folder is acted on only as the user saw it before the download.
    #[cfg(unix)]
    #[test]
    fn the_folder_is_looked_at_again_before_it_is_changed() {
        use super::super::testnode::{free_port, temp, FakeNode, Opts};
        let d = temp("settle");
        let datadir = d.join(".freebank");

        // Missing when the user looked, and still missing: nothing to move.
        let seen = detect::check_datadir(&datadir);
        assert_eq!(seen.kind, "new");
        assert_eq!(settle_datadir(&datadir, &seen, &[], true), Ok(None));

        // Missing then, but another program's node filled it during the download: left alone.
        std::fs::create_dir_all(datadir.join("blocks")).unwrap();
        std::fs::write(datadir.join("blocks/blk00000.dat"), b"b").unwrap();
        std::fs::write(datadir.join("wallet.dat"), b"theirs").unwrap();
        let err = settle_datadir(&datadir, &seen, &[], true).unwrap_err();
        assert!(err.contains("changed while FreeBank was downloading"), "{}", err);
        assert!(datadir.join("wallet.dat").exists());

        // Old data the user agreed to move aside, and still the same: moved, and where to is said.
        let seen = detect::check_datadir(&datadir);
        assert_eq!(seen.kind, "other");
        // ...but a node has started in it meanwhile: nothing is moved.
        let node = FakeNode::spawn(&datadir, free_port(), Opts::default());
        let err = settle_datadir(&datadir, &seen, &[], true).unwrap_err();
        assert!(err.contains(&format!("process {}", node.pid())) && err.contains("Nothing was changed"), "{}", err);
        assert!(datadir.join("wallet.dat").exists());
        drop(node);
        // The node left its lock and cookie behind (leftovers): the folder is still as seen.
        let away = settle_datadir(&datadir, &seen, &[], true).unwrap().unwrap();
        assert_eq!(Some(away.clone()), seen.away);
        assert!(Path::new(&away).join("wallet.dat").exists() && !datadir.exists());

        // An earlier install's folder: kept when the user chose "Use it", moved for "Start fresh".
        std::fs::create_dir_all(&datadir).unwrap();
        std::fs::write(datadir.join(DATADIR_MARK), b"").unwrap();
        std::fs::write(datadir.join("wallet.dat"), b"earlier").unwrap();
        let seen = detect::setup_check(&datadir, &[]);
        assert_eq!(seen.kind, "earlier");
        assert_eq!(settle_datadir(&datadir, &seen, &[], false), Ok(None));
        assert!(datadir.join("wallet.dat").exists());
        let away = settle_datadir(&datadir, &seen, &[], true).unwrap().unwrap();
        assert_eq!(Some(away.clone()), seen.away);
        assert!(Path::new(&away).join("wallet.dat").exists() && !datadir.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The folder goes to the name the card showed ("Move to …"); taken by the time of the move, to a fresh one beside
    /// it, which the install screen then shows (`moved_to`).
    #[test]
    fn the_folder_goes_where_the_card_said_or_to_a_fresh_name_if_that_was_taken() {
        let d = super::super::testnode::temp("settle-name");
        let datadir = d.join("easynet");
        std::fs::create_dir_all(&datadir).unwrap();
        std::fs::write(datadir.join("notes.txt"), b"mine").unwrap();
        let seen = detect::check_datadir(&datadir);
        let shown = seen.away.clone().unwrap();
        std::fs::create_dir_all(&shown).unwrap();
        std::fs::write(Path::new(&shown).join("theirs.txt"), b"t").unwrap();
        let away = settle_datadir(&datadir, &seen, &[], true).unwrap().unwrap();
        assert_ne!(away, shown);
        assert!(detect::is_away_name(&datadir, &away), "{away}");
        assert!(Path::new(&away).join("notes.txt").is_file() && !datadir.exists());
        assert!(Path::new(&shown).join("theirs.txt").is_file() && !Path::new(&shown).join("notes.txt").exists(), "the taker is left alone");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Code review 15: what Setup records for an earlier install's folder, used or started afresh,
    /// and nothing for a beta node's folder it only uses.
    #[test]
    fn what_setup_records_about_the_folder() {
        let dir = "/x/.freebank";
        let mut s = super::super::Settings::default();
        record_folder(&mut s, dir, "earlier" != "ours", None); // "Use it"
        assert_eq!((s.created(), s.moved_aside.len()), (vec![dir.to_string()], 0));
        let mut s = super::super::Settings::default();
        record_folder(&mut s, dir, true, Some("/x/.freebank.old-1790000000".into())); // "Start fresh"
        assert_eq!(s.created(), vec![dir.to_string()]);
        assert_eq!(s.moved_aside, vec!["/x/.freebank.old-1790000000".to_string()]);
        let mut s = super::super::Settings::default();
        record_folder(&mut s, dir, "ours" != "ours", None); // someone else's beta node folder
        assert!(s.created().is_empty() && s.moved_aside.is_empty());
    }

    // A chain file signed with a throwaway key (its private half deleted), as freebankd's rel.sh writes it for v1.2.3.
    const CHAIN_KEY: &str = include_str!("../../testdata/easynet-chain/chain.pub");
    const CHAIN_SUMS: &[u8] = include_bytes!("../../testdata/easynet-chain/SHA256SUMS");
    const CHAIN_SIG: &[u8] = include_bytes!("../../testdata/easynet-chain/SHA256SUMS.sig");
    const CHAIN: &[u8] = include_bytes!("../../testdata/easynet-chain/EASYNET_CHAIN");

    #[test]
    fn a_chain_file_is_read_only_when_signed_and_listed() {
        use crate::network::{EASYNET, MAINNET};
        let c = check_chain_with(CHAIN_KEY, &EASYNET, CHAIN_SUMS, CHAIN_SIG, CHAIN).unwrap();
        assert_eq!((c.magic, c.min_tag.as_str()), ([0xfb, 0x4b, 0xea, 0x09], "v1.2.3"));
        assert_eq!(c.genesis, "a831f32fb91fbbe3307dbefe1d78db89b91e6ca8335cb0d6859d2683d06ad29c");
        // The release key didn't sign it: refused, whatever the file says.
        let e = check_chain(&EASYNET, CHAIN_SUMS, CHAIN_SIG, CHAIN).unwrap_err();
        assert!(e.contains("signature didn't check out") && e.contains("different key"), "{e}");
        // One byte changed in the file: its hash no longer matches its signed line.
        let mut changed = CHAIN.to_vec();
        *changed.iter_mut().rev().nth(2).unwrap() = b'4';
        let e = check_chain_with(CHAIN_KEY, &EASYNET, CHAIN_SUMS, CHAIN_SIG, &changed).unwrap_err();
        assert!(e.contains("didn't match its signed checksums"), "{e}");
        // Checksums changed after signing.
        let mut sums = CHAIN_SUMS.to_vec();
        sums[0] ^= 1;
        assert!(check_chain_with(CHAIN_KEY, &EASYNET, &sums, CHAIN_SIG, CHAIN).unwrap_err().contains("signature"));
        // Signed checksums that don't list the file (every release before 22 November): the real v0.2.16's.
        let e = check_chain(
            &EASYNET,
            include_bytes!("../../testdata/v0.2.16/SHA256SUMS"),
            include_bytes!("../../testdata/v0.2.16/SHA256SUMS.sig"),
            CHAIN,
        )
        .unwrap_err();
        assert!(e.contains("isn't in the release's signed checksums"), "{e}");
        // Signed and listed, but for another network: mainnet never takes a chain file.
        assert!(check_chain_with(CHAIN_KEY, &MAINNET, CHAIN_SUMS, CHAIN_SIG, CHAIN).unwrap_err().contains("names easynet"));
    }

    #[test]
    fn a_kept_chain_is_checked_again() {
        use crate::network::EASYNET;
        let dir = std::env::temp_dir().join(format!("fb-kept-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(kept_chain_with(CHAIN_KEY, &dir, &EASYNET).is_none(), "nothing kept yet");
        let files = ChainFiles { sums: CHAIN_SUMS.to_vec(), sig: CHAIN_SIG.to_vec(), file: CHAIN.to_vec() };
        keep_chain(&dir, &files).unwrap();
        keep_chain(&dir, &files).unwrap(); // replacing the one kept before
        assert_eq!(kept_chain_with(CHAIN_KEY, &dir, &EASYNET).unwrap().unwrap().min_tag, "v1.2.3");
        // Not the release key's: a kept copy is never used unchecked.
        assert!(kept_chain(&dir, &EASYNET).unwrap().is_err());
        // Edited on disk after it was kept.
        std::fs::write(dir.join(KEPT_CHAIN).join(crate::network::CHAIN_FILE), b"network=easynet\n").unwrap();
        assert!(kept_chain_with(CHAIN_KEY, &dir, &EASYNET).unwrap().unwrap_err().contains("didn't match"));
        // A part missing.
        std::fs::remove_file(dir.join(KEPT_CHAIN).join("SHA256SUMS.sig")).unwrap();
        assert!(kept_chain_with(CHAIN_KEY, &dir, &EASYNET).unwrap().unwrap_err().contains("incomplete"));
        assert!(!dir.join(format!("{}.new", KEPT_CHAIN)).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
