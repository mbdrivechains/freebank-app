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

/// The pick of `find_release` from GitHub's release list. A release is published first and signed after, so one whose
/// checksums aren't signed yet (no SHA256SUMS.sig) is passed over for the newest signed one, as the app's own updates
/// are (app_update.rs): installing it would only be refused.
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
            // assets must carry this network's archive and the checksums' signature.
            let assets = r["assets"].as_array();
            let carries = |name: &str| assets.map_or(true, |a| a.is_empty() || a.iter().any(|x| x["name"] == name));
            (carries(&asset) && carries("SHA256SUMS.sig")).then(|| (order, tag.to_string()))
        })
        .max()
        .map(|(_, tag)| tag)
        .ok_or_else(|| format!("GitHub lists no FreeBank release for {} yet.", net.name))
}

/// GitHub's download servers sometimes answer a release file with a server error (502, 503, 504) or drop the
/// connection, and the next try works (a Mac's first run of v0.7.4 saw SHA256SUMS give 504s on and off). A
/// request is tried up to this many times, waiting a little longer each time.
const TRIES: u32 = 4;

/// How long a download may wait for the server's answer, or for its next bytes, before it counts as dropped. There is
/// no limit on the whole download: on a slow link it takes as long as it takes, as long as bytes keep coming.
pub(crate) const STALL: Duration = Duration::from_secs(120);

/// What a stalled download says, after "Download interrupted: " (STALL, in words).
pub(crate) const STALLED: &str = "the server sent nothing for 2 minutes. Try again.";
const _: () = assert!(STALL.as_secs() == 120, "STALLED gives STALL in words");

/// A download's error in words: a stalled one says so plainly, any other names the address.
pub(crate) fn download_failed(url: &str, e: &str) -> String {
    if e == STALLED {
        format!("Download interrupted: {}", STALLED)
    } else {
        format!("Download failed: {} ({})", url, e)
    }
}

/// How long a request may take: all of it (a small file), or between one piece and the next (a download, `STALL`).
#[derive(Clone, Copy)]
pub(crate) enum Limit {
    Whole(Duration),
    Stall(Duration),
}

/// `get` once, again after a server error or a dropped connection (not after a 4xx: that answer stands). With
/// `Limit::Stall`, read the body with `next_chunk`; no answer in that time is `STALLED`.
pub(crate) async fn get_retrying(http: &reqwest::Client, url: &str, limit: Limit) -> Result<reqwest::Response, String> {
    let mut last = String::new();
    for attempt in 0..TRIES {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
        }
        let more = attempt + 1 < TRIES;
        let sent = match limit {
            Limit::Whole(t) => http.get(url).timeout(t).send().await,
            Limit::Stall(t) => match tokio::time::timeout(t, http.get(url).send()).await {
                Ok(r) => r,
                Err(_) if more => {
                    last = STALLED.to_string();
                    continue;
                }
                Err(_) => return Err(STALLED.to_string()),
            },
        };
        match sent {
            Ok(r) if r.status().is_server_error() && more => last = r.status().to_string(),
            Ok(r) => return Ok(r),
            Err(e) if (e.is_connect() || e.is_timeout() || e.is_request()) && more => last = e.to_string(),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(last)
}

/// The next piece of a download's body; `STALLED` once none has come for `stall`.
pub(crate) async fn next_chunk(resp: &mut reqwest::Response, stall: Duration) -> Result<Option<impl AsRef<[u8]>>, String> {
    match tokio::time::timeout(stall, resp.chunk()).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err(STALLED.to_string()),
    }
}

/// Stream `url` to `dest`, reporting bytes as they arrive.
pub(crate) async fn download(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    download_within(http, url, dest, STALL, progress).await
}

/// `download`, waiting at most `stall` for the server's answer and for each piece.
async fn download_within(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    stall: Duration,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let mut resp = get_retrying(http, url, Limit::Stall(stall))
        .await
        .and_then(|r| r.error_for_status().map_err(|e| e.to_string()))
        .map_err(|e| download_failed(url, &e))?;
    let total = resp.content_length();
    // The size is known as soon as the server answers, before the first bytes.
    progress(0, total);
    let mut f = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut got = 0u64;
    while let Some(chunk) = next_chunk(&mut resp, stall).await.map_err(|e| format!("Download interrupted: {}", e))? {
        let chunk = chunk.as_ref();
        f.write_all(chunk).map_err(|e| e.to_string())?;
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
    let failed = |e: String| format!("Download failed: {} ({})", url, e);
    let resp = get_retrying(http, url, Limit::Whole(Duration::from_secs(60))).await.map_err(failed)?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let mut resp = resp.error_for_status().map_err(|e| failed(e.to_string()))?;
    let too_big = || format!("{} is far bigger than a checksums file, so it wasn't read.", url);
    if resp.content_length().is_some_and(|n| n > SMALL_FILE_MAX) {
        return Err(too_big());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| failed(e.to_string()))? {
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
    update_to(mgr, &old, &tag).await
}

/// The update from `old` once the newest release, `tag`, is known.
async fn update_to(mgr: &NodeManager, old: &str, tag: &str) -> Result<(), String> {
    let p = mgr.update.clone();
    let tag = tag.to_string();
    // Easynet: the chain this release runs on, read before anything is installed, so the old chain's data moves aside
    // for it at the start. A chain file that doesn't check out stops the update here.
    mgr.read_chain(&tag).await?;
    let net = crate::network::current();
    if crate::network::order(net, &tag) <= crate::network::order(net, old) {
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
    // Only the release changes. A data folder saved under Advanced since the last install still waits for setup's card
    // (`install_waits`), and the node isn't started there before the card has been seen.
    let mut s = mgr.settings.lock().await.clone();
    s.installed_tag = Some(tag.clone());
    let waits = s.install_waits;
    mgr.save_settings(s).await?;

    set(&p, |s| s.stage = "start".into());
    // From a release the chain no longer runs on (it was refused at its start): the new one starts at once.
    if (running || crate::network::below_min(net, old)) && !waits {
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

/// Write the name into freebank.conf, keeping every other line the user has there, byte for byte (freebankd reads
/// the file as bytes, so a line in another encoding counts to it). A file that is there but can't be read is left as
/// it is. The file may hold an RPC password, so it is only ever readable by its owner (0600), as freebankd's own files.
pub fn write_conf(datadir: &Path, tag: &str) -> Result<(), String> {
    std::fs::create_dir_all(datadir).map_err(|e| e.to_string())?;
    let path = datadir.join("freebank.conf");
    let mut out = match std::fs::read(&path) {
        Ok(old) => other_lines(&old),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            b"# FreeBank node settings. Written by the FreeBank app.\n".to_vec()
        }
        Err(e) => return Err(format!("Couldn't read {}: {}", path.display(), e)),
    };
    out.extend_from_slice(format!("coinbasetag={}\n", tag).as_bytes());
    let tmp = datadir.join("freebank.conf.new");
    // A leftover from an interrupted write would keep its own permissions: start afresh.
    let _ = std::fs::remove_file(&tmp);
    let mut f = private_file(&tmp).map_err(|e| format!("Couldn't write {}: {}", tmp.display(), e))?;
    f.write_all(&out)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("Couldn't write {}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// freebank.conf's lines other than the name's (coinbasetag=), each ending in a newline (a carriage return before it
/// dropped), bytes as they are.
fn other_lines(old: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(old.len());
    if old.is_empty() {
        return out;
    }
    for line in old.strip_suffix(b"\n").unwrap_or(old).split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if !line.starts_with(b"coinbasetag=") {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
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

/// Whether an install makes the data folder FreeBank's own: missing, empty or only leftovers, or moved aside at the
/// config stage (this install creates it), or an earlier install's folder the user chose to use. Not another folder
/// in use as it is (a beta node's, "ours" by its blocks), nor this install's own, already FreeBank's.
fn creates(dd: &detect::DatadirCheck) -> bool {
    dd.kind != "ours"
}

/// The config stage's writes and what is recorded. A folder the install makes FreeBank's own (`creates`) gets an empty
/// mark and is recorded, so Obliterate ticks it. Another folder in use as it is gets a mark that says so
/// (`detect::USED_MARK`) and isn't recorded: the app still runs and adopts its node there, and nothing later takes the
/// folder for an earlier install's. One moved aside is recorded as that, so Obliterate calls only these (and a
/// restore's) "moved aside by FreeBank".
fn configure(
    s: &mut super::Settings,
    datadir: &str,
    creates_datadir: bool,
    moved: Option<String>,
    tag_name: &str,
    tag: &str,
) -> Result<(), String> {
    let dir = Path::new(datadir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Never over a mark already there: an empty one stays empty, and "used" stays "used".
    let mark = dir.join(DATADIR_MARK);
    if !mark.exists() {
        let says: &[u8] = if creates_datadir { b"" } else { detect::USED_MARK };
        std::fs::write(&mark, says).map_err(|e| e.to_string())?;
    }
    write_conf(dir, tag_name)?;
    s.record_install(tag);
    if creates_datadir {
        s.add_created(datadir);
    }
    if let Some(away) = moved {
        s.moved_aside.push(away);
    }
    Ok(())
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
    install_release(mgr, tag_name, move_aside, shown, None).await
}

/// `install`, of `release` when given (a test's), else of the newest release.
async fn install_release(
    mgr: &NodeManager,
    tag_name: &str,
    move_aside: bool,
    shown: Option<String>,
    release: Option<&str>,
) -> Result<(), String> {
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
    let creates_datadir = creates(&dd);
    // Another node's chain data is never moved; data this node can't use only once agreed.
    if dd.kind == "node" || (dd.kind == "other" && !move_aside) {
        return Err(dd.message);
    }
    let aside = moves_aside(&dd, move_aside);

    set(&p, |s| {
        s.stage = "release".into();
        s.aside = aside;
    });
    let tag = match release {
        Some(t) => t.to_string(),
        None => mgr.latest_release(true).await?,
    };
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
    let mut s2 = mgr.settings.lock().await.clone();
    configure(&mut s2, &settings.datadir, creates_datadir, moved, tag_name, &tag)?;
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
            {"name": "SHA256SUMS"},
            {"name": "SHA256SUMS.sig"},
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

    /// Between a release's publishing and its signature, installs and the Node tab's Update keep to the newest signed
    /// release, which can be installed, instead of the new one, which would be refused.
    #[test]
    fn a_release_not_signed_yet_is_passed_over_for_the_newest_signed_one() {
        use crate::network::{BETA, EASYNET};
        let assets = |v: &str, signed: bool| {
            let mut a = vec![
                serde_json::json!({"name": format!("freebank-{v}-x86_64-linux-gnu.tar.gz")}),
                serde_json::json!({"name": format!("freebank-easynet-{v}-x86_64-linux-gnu.tar.gz")}),
                serde_json::json!({"name": "SHA256SUMS"}),
            ];
            if signed {
                a.push(serde_json::json!({"name": "SHA256SUMS.sig"}));
            }
            serde_json::Value::Array(a)
        };
        let t = "x86_64-linux-gnu";
        let list = serde_json::json!([
            {"tag_name": "v1.2.4", "draft": false, "prerelease": true, "assets": assets("1.2.4", false)},
            {"tag_name": "v1.2.3", "draft": false, "prerelease": true, "assets": assets("1.2.3", true)},
            {"tag_name": "v0.2.31", "draft": false, "prerelease": false, "assets": assets("0.2.31", false)},
            {"tag_name": "v0.2.30", "draft": false, "prerelease": false, "assets": assets("0.2.30", true)},
        ]);
        assert_eq!(newest_release(&list, &BETA, t).unwrap(), "v0.2.30");
        assert_eq!(newest_release(&list, &EASYNET, t).unwrap(), "v1.2.3");
        // Signed since: taken.
        let signed = serde_json::json!([
            {"tag_name": "v0.2.31", "draft": false, "prerelease": false, "assets": assets("0.2.31", true)},
            {"tag_name": "v0.2.30", "draft": false, "prerelease": false, "assets": assets("0.2.30", true)},
        ]);
        assert_eq!(newest_release(&signed, &BETA, t).unwrap(), "v0.2.31");
        // None signed yet: nothing to install, said as before.
        let none = serde_json::json!([{"tag_name": "v0.2.31", "draft": false, "prerelease": false, "assets": assets("0.2.31", false)}]);
        assert!(newest_release(&none, &BETA, t).is_err());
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

    /// freebank.conf keeps the user's other lines byte for byte, ones in another encoding too (freebankd reads them as
    /// bytes, so they count); one that is there but can't be read is left as it is, and the name isn't written.
    #[cfg(unix)]
    #[test]
    fn conf_keeps_lines_in_any_encoding_and_an_unreadable_one_stays() {
        use std::os::unix::fs::PermissionsExt;
        let d = super::super::testnode::temp("conf-bytes");
        let conf = d.join("freebank.conf");
        std::fs::write(&conf, b"rpcuser=jos\xe9\r\nwalletdir=/data/w\xe4llets\ncoinbasetag=old\nlisten=0").unwrap();
        write_conf(&d, "new name").unwrap();
        let kept = b"rpcuser=jos\xe9\nwalletdir=/data/w\xe4llets\nlisten=0\ncoinbasetag=new name\n".to_vec();
        assert_eq!(std::fs::read(&conf).unwrap(), kept);
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o200)).unwrap();
        if std::fs::read(&conf).is_err() {
            let e = write_conf(&d, "other name").unwrap_err();
            assert!(e.starts_with(&format!("Couldn't read {}: ", conf.display())), "{e}");
            std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::read(&conf).unwrap(), kept, "left as it was");
        } else {
            eprintln!("skipped the unreadable case: this user reads any file");
        }
        // No file yet: started afresh, as before.
        std::fs::remove_file(&conf).unwrap();
        write_conf(&d, "first").unwrap();
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "# FreeBank node settings. Written by the FreeBank app.\ncoinbasetag=first\n");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A server that answers every request with `pieces`, `gap` apart, declaring `declared` bytes (None: what it sends),
    /// then stays quiet for `quiet` before it closes.
    fn trickle(pieces: Vec<Vec<u8>>, gap: Duration, declared: Option<usize>, quiet: Duration) -> String {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { return };
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).map(|n| n > 2).unwrap_or(false) {
                    line.clear();
                }
                let len = declared.unwrap_or(pieces.iter().map(Vec::len).sum());
                let _ = write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
                for p in &pieces {
                    std::thread::sleep(gap);
                    let _ = conn.write_all(p).and_then(|_| conn.flush());
                }
                std::thread::sleep(quiet);
            }
        });
        url
    }

    /// A download on a slow link goes on for as long as bytes keep coming, however long the whole takes; one that stops
    /// coming is given up once nothing has come for the stall limit, not left hanging.
    #[tokio::test]
    async fn a_slow_download_goes_on_while_bytes_come_and_stops_once_they_dont() {
        let d = super::super::testnode::temp("slow");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let pieces: Vec<Vec<u8>> = (0..6u8).map(|i| vec![b'a' + i; 100]).collect();
        let url = trickle(pieces.clone(), Duration::from_millis(400), None, Duration::ZERO);
        let mut got = 0;
        download_within(&http, &format!("{url}/a.tar.gz"), &d.join("a"), Duration::from_secs(1), |n, _| got = n).await.unwrap();
        assert_eq!((std::fs::read(d.join("a")).unwrap(), got), (pieces.concat(), 600), "2.4 s in all, at most 0.4 s between pieces");
        let url = trickle(vec![vec![b'x'; 100]], Duration::ZERO, Some(1000), Duration::from_secs(4));
        let started = std::time::Instant::now();
        let e = download_within(&http, &format!("{url}/b.tar.gz"), &d.join("b"), Duration::from_secs(1), |_, _| {}).await.unwrap_err();
        assert_eq!(e, "Download interrupted: the server sent nothing for 2 minutes. Try again.");
        assert!(started.elapsed() < Duration::from_secs(3), "given up after the stall limit");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// An update changes only the release. A data folder saved under Advanced since the last install still waits for
    /// setup's card, and the node, stopped for the update, isn't started in that folder before the card has been seen.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_leaves_a_folder_waiting_for_its_card_and_doesnt_start_there() {
        use super::super::testnode::{install_fake_release, Opts};
        let (d, mgr) = super::super::testnode::manager("update-waits", false).await;
        install_fake_release(&mgr, "v0.2.17", &Opts::default());
        let new = d.join("new-folder");
        let mut s = mgr.settings.lock().await.clone();
        s.datadir = new.to_string_lossy().into_owned();
        s.install_waits = true;
        mgr.save_settings(s).await.unwrap();
        // The node runs (in the old folder) when Update is pressed.
        *mgr.child.lock().await = Some(tokio::process::Command::new("sleep").arg("60").spawn().unwrap());
        let r = update_to(&mgr, "v0.2.16", "v0.2.17").await;
        // Whatever ran is stopped here, before anything is asserted.
        let started = mgr.child.lock().await.take();
        if let Some(mut c) = started {
            let _ = c.kill().await;
            panic!("a node was started in the new folder");
        }
        assert_eq!(r, Ok(()));
        let s = mgr.settings.lock().await.clone();
        assert_eq!(s.installed_tag.as_deref(), Some("v0.2.17"));
        assert!(s.install_waits, "the new folder's card still comes first");
        assert_eq!(super::super::lock::datadir_holder(&new), None, "stopped for the update, and not started in the new folder");
        assert_eq!(mgr.update.lock().unwrap().note.as_deref(), Some("The FreeBank node was stopped; start it when you're ready."));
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

    /// A beta node's folder: its block-hash cache has the pin, and there's no mark.
    fn beta_folder(dir: &Path) {
        use super::super::{pin_hash, pin_height};
        std::fs::create_dir_all(dir.join("blocks")).unwrap();
        let mut pin = hex::decode(pin_hash()).unwrap();
        pin.reverse();
        let mut f = std::fs::File::create(dir.join("mainblockhash.dat")).unwrap();
        std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(12 + pin_height() * 32)).unwrap();
        f.write_all(&pin).unwrap();
    }

    /// What an install writes and records in the folder it found, as install() decides it (`creates`): a folder it
    /// makes FreeBank's own gets an empty mark and is recorded; a beta node's folder it only uses gets a "used" mark
    /// and isn't recorded, so a later Setup still sees a beta node's folder, not an earlier install's.
    #[test]
    fn only_a_folder_the_install_makes_freebanks_gets_an_empty_mark() {
        use super::super::{conf_tag, Settings};
        let d = super::super::testnode::temp("configure");
        let beta = d.join("beta");
        beta_folder(&beta);
        let dir = beta.to_string_lossy().into_owned();
        let mut s = Settings::default();
        let seen = detect::setup_check(&beta, &s.created());
        assert_eq!(seen.kind, "ours");
        configure(&mut s, &dir, creates(&seen), None, "freebank-ab2c", "v0.2.30").unwrap();
        assert_eq!(std::fs::read(beta.join(DATADIR_MARK)).unwrap(), detect::USED_MARK, "marked used");
        assert!(s.created().is_empty(), "not recorded");
        assert_eq!((s.installed_tag.as_deref(), conf_tag(&beta).as_deref()), (Some("v0.2.30"), Some("freebank-ab2c")));
        assert_eq!(detect::setup_check(&beta, &s.created()).kind, "ours", "still a beta node's folder, not an earlier install's");

        // A new folder: made, marked and recorded, and FreeBank's own from then on.
        let new = d.join("new");
        let dir = new.to_string_lossy().into_owned();
        let mut s = Settings::default();
        let seen = detect::setup_check(&new, &s.created());
        assert_eq!(seen.kind, "new");
        configure(&mut s, &dir, creates(&seen), None, "freebank-ab2c", "v0.2.30").unwrap();
        assert_eq!(std::fs::read(new.join(DATADIR_MARK)).unwrap(), b"", "an empty mark");
        assert_eq!(s.created(), vec![dir.clone()]);
        // Installed into again (after Remove FreeBank): recorded once.
        let seen = detect::setup_check(&new, &s.created());
        assert_eq!(seen.kind, "ours");
        configure(&mut s, &dir, creates(&seen), None, "freebank-ab2c", "v0.2.31").unwrap();
        assert_eq!(s.created(), vec![dir.clone()]);

        // An earlier install's folder: "Use it" makes it this install's own.
        let mut s = Settings::default();
        let seen = detect::setup_check(&new, &s.created());
        assert_eq!(seen.kind, "earlier");
        configure(&mut s, &dir, creates(&seen), None, "freebank-ab2c", "v0.2.31").unwrap();
        assert_eq!((s.created(), s.moved_aside.len()), (vec![dir.clone()], 0));
        // "Start fresh": moved aside at the config stage, so made again here, and where it went is recorded.
        let mut s = Settings::default();
        let away = format!("{dir}.old-20261227-101500");
        configure(&mut s, &dir, creates(&seen), Some(away.clone()), "freebank-ab2c", "v0.2.31").unwrap();
        assert_eq!((s.created(), s.moved_aside), (vec![dir.clone()], vec![away]));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A beta node's folder set as the data folder, then installed into as Setup does it (used as it is, "ours" by its
    /// blocks), with the fake node as the release: the node runs when it returns, stopped by pid when the guard drops.
    #[cfg(unix)]
    async fn install_into_a_beta_folder(name: &str, keep_running: bool) -> (PathBuf, NodeManager, PathBuf, super::super::testnode::KillOnDrop) {
        use super::super::testnode;
        let (d, mgr) = testnode::manager(name, keep_running).await;
        let beta = d.join("beta");
        beta_folder(&beta);
        let mut s = mgr.settings.lock().await.clone();
        s.datadir = beta.to_string_lossy().into_owned();
        s.installed_tag = None;
        mgr.save_settings(s).await.unwrap();
        assert_eq!(detect::setup_check(&beta, &[]).kind, "ours");
        install_release(&mgr, "freebank-ab2c", false, None, Some("v0.2.16")).await.unwrap();
        testnode::wait_for_port(mgr.settings.lock().await.rpc_port);
        let pids = super::super::process::managed_pids(&mgr).await;
        assert_eq!(pids.len(), 1, "{pids:?}");
        let guard = testnode::KillOnDrop { pid: pids[0], datadir: beta.clone() };
        (d, mgr, beta, guard)
    }

    /// An install into a folder that is FreeBank's only by its blocks (a beta node's) marks it "used". Setup then never
    /// calls it an earlier install's, so "Use it" never records it as FreeBank's, and Obliterate leaves its box
    /// unticked with the note that FreeBank has no record of creating it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_install_into_a_beta_nodes_folder_marks_it_used_and_nothing_takes_it_for_freebanks() {
        let (d, mgr, beta, _node) = install_into_a_beta_folder("used-install", false).await;
        assert_eq!(std::fs::read(beta.join(DATADIR_MARK)).unwrap(), detect::USED_MARK);
        let s = mgr.settings.lock().await.clone();
        assert_eq!((s.installed_tag.as_deref(), s.created().len()), (Some("v0.2.16"), 0));
        assert_eq!(super::super::conf_tag(&beta).as_deref(), Some("freebank-ab2c"));
        assert_eq!(detect::setup_check(&beta, &s.created()).kind, "ours", "not an earlier install's");
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let places = super::super::obliterate::Places {
            home,
            app_dir: mgr.app_dir.clone(),
            screen_uses_app_dir: false,
            app_dir_shared: false,
            datadir: beta.clone(),
            others: Vec::new(),
            created: s.created().iter().map(PathBuf::from).collect(),
            moved_aside: Vec::new(),
            caches: Vec::new(),
            keep: Vec::new(),
            ours: super::super::process::managed_pids(&mgr).await,
            stack: Vec::new(),
            elsewhere: None,
        };
        let items = super::super::obliterate::plan_items(&places);
        let node = items.iter().find(|i| i.id == "node").expect("the node's folder is listed");
        assert!(node.allowed && !node.checked, "unticked, and can be ticked");
        assert_eq!(
            node.note,
            "FreeBank has run a node in this folder but has no record of creating it, so it may also be a node you run \
             yourself (BitWindow's FreeBank uses the same folder). Tick it to delete it."
        );
        super::super::process::stop(&mgr).await.unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A node the app started in a "used" folder and left running is still the app's at the next launch (adopted), and
    /// a chain restart still acts on the folder: the mark's word changes nothing there. The start leaves "used" as it is.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_node_in_a_used_folder_is_adopted_and_a_chain_restart_acts_on_it() {
        let (d, mgr, beta, _node) = install_into_a_beta_folder("used-adopt", true).await;
        let pid = super::super::process::managed_pids(&mgr).await[0];
        super::super::background::at_exit(&mgr).await;
        assert_eq!(super::super::lock::datadir_holder(&beta), Some(pid), "kept running");
        drop(mgr);
        let mgr = NodeManager::new(d.join("app"));
        let st = super::super::process::status(&mgr).await.unwrap();
        assert!(st.managed && st.adopted, "{st:?}");
        assert_eq!(super::super::process::managed_pids(&mgr).await, vec![pid]);
        super::super::process::stop(&mgr).await.unwrap();
        assert_eq!(std::fs::read(beta.join(DATADIR_MARK)).unwrap(), detect::USED_MARK, "still used");
        // The chain this folder's data was made on, when it isn't the network's: the folder is acted on.
        assert_eq!(super::super::restart::old_chain(&beta), None, "the network's own chain");
        std::fs::write(beta.join(super::super::restart::PIN_RECORD), "ab".repeat(32)).unwrap();
        assert_eq!(super::super::restart::old_chain(&beta), Some("ab".repeat(32)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// An empty mark, as every older app wrote it, reads exactly as before: an earlier install's folder when this
    /// install didn't record it, this install's own (ticked by Obliterate) when it did. No install turns "used" into an
    /// empty mark, nor an empty one into "used".
    #[test]
    fn an_empty_mark_reads_as_before_and_no_install_changes_a_mark() {
        use super::super::obliterate::{plan_items, Places};
        let d = super::super::testnode::temp("marks");
        let home = d.join("home");
        let old = d.join("old");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(DATADIR_MARK), b"").unwrap();
        std::fs::write(old.join("wallet.dat"), b"w").unwrap();
        let dir = old.to_string_lossy().into_owned();
        assert!(!detect::marked_used(&old));
        assert_eq!(detect::setup_check(&old, &[]).kind, "earlier");
        assert_eq!(detect::setup_check(&old, &[dir.clone()]).kind, "ours");
        let node = |created: Vec<PathBuf>| {
            let p = Places {
                home: home.clone(),
                app_dir: d.join("app"),
                screen_uses_app_dir: false,
                app_dir_shared: false,
                datadir: old.clone(),
                others: Vec::new(),
                created,
                moved_aside: Vec::new(),
                caches: Vec::new(),
                keep: Vec::new(),
                ours: Vec::new(),
                stack: Vec::new(),
                elsewhere: None,
            };
            plan_items(&p).into_iter().find(|i| i.id == "node").unwrap()
        };
        let recorded = node(vec![old.clone()]);
        assert!(recorded.checked);
        assert_eq!(recorded.note, "Chain data, your wallet and freebank.conf. FreeBank created this folder.");
        let unrecorded = node(Vec::new());
        assert!(!unrecorded.checked && unrecorded.note.starts_with("FreeBank has run a node in this folder but has no record"));
        // No install changes a mark already there, whatever it decides about the folder.
        for creates_datadir in [true, false] {
            let mut s = super::super::Settings::default();
            configure(&mut s, &dir, creates_datadir, None, "freebank-ab2c", "v0.2.30").unwrap();
            assert_eq!(std::fs::read(old.join(DATADIR_MARK)).unwrap(), b"", "empty stays empty");
            std::fs::write(old.join(DATADIR_MARK), detect::USED_MARK).unwrap();
            configure(&mut s, &dir, creates_datadir, None, "freebank-ab2c", "v0.2.30").unwrap();
            assert_eq!(std::fs::read(old.join(DATADIR_MARK)).unwrap(), detect::USED_MARK, "used stays used");
            std::fs::write(old.join(DATADIR_MARK), b"").unwrap();
        }
        // A "used" folder recorded all the same: Obliterate still leaves it unticked, and Setup still uses it as it is.
        std::fs::write(old.join(DATADIR_MARK), detect::USED_MARK).unwrap();
        assert!(detect::marked_used(&old));
        assert!(!node(vec![old.clone()]).checked);
        assert_eq!(detect::setup_check(&old, &[]).kind, "ours");
        std::fs::remove_dir_all(&d).unwrap();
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
