//! The app updates itself (v0.2.4). It trusts exactly what the node
//! installer trusts: a release's SHA256SUMS signed with FreeBank's release key (SHA256SUMS.sig, `node/release_key.rs`).
//! So an update is offered only once the release has been signed, and nothing GitHub holds can make one without it.
//! The AppImage and the Mac app are built on GitHub's machines and don't rebuild byte for byte yet (VERIFY.md), so the
//! signature vouches for the release its holder checked and signed, not for more than that build.
//!
//! - **Check:** SHA256SUMS from the app's latest GitHub release, and SHA256SUMS.sig from the release it names (by tag,
//!   v0.7.29: while GitHub's latest moves, the two could otherwise come from two releases). The version is read from
//!   the package names in it (they must all agree), only to find the signature; the signature is checked before
//!   anything in it counts. A version newer than this app is offered; an unsigned release isn't, yet.
//! - **AppImage:** the new AppImage is downloaded beside the running one, checked against its signed line, and renamed
//!   over it (the running app keeps the old copy it has open); the app then restarts from the same path.
//! - **Mac:** the new FreeBank.app (`FreeBank_<v>_universal.app.tar.gz`) is unpacked beside the running bundle from the
//!   very file that was checked, checked again (FreeBank, that version, a macOS this Mac has), and exchanged with the
//!   running bundle in one step where the disk allows it (two renames elsewhere, the old bundle put back if the second
//!   fails); the app then restarts.
//! - **The Debian package** (v0.6.6): the new .deb is downloaded and checked against its signed line like the others,
//!   then installed through the computer's password prompt (pkexec; `admin::deb_install_script` takes the checked file
//!   on its stdin, writes it where only root can change it, checks it again and hands it to apt); the app then restarts
//!   from /usr/bin/freebank, now the new version. Software Updater still updates it too, when FreeBank's apt repository is set up. Without pkexec: Software
//!   Updater or the release page. When apt or Software Updater installs a newer package while the app runs, the app
//!   says it is in place, as after an automatic round, and Restart now opens it (`deb_waiting`, from dpkg's record).
//! - **Anything else** (a developer's build, a Mac app run from the disk image or from where macOS put a download
//!   aside, a folder this user can't change or others could): the release page.
//!
//! The restart waits until nothing holds the node (a stop, a node install or update, a rebuild), claims it, and takes the
//! app's usual way out (`lib.rs`, RunEvent::Exit): the node stops unless "Keep running" is on, and the phone stays
//! connected if so set. Never after Obliterate, which in turn waits for an update under way (`app_updating`).

use crate::node::{install, release_key, NodeManager};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, State};

/// The app's releases on GitHub.
const RELEASES: &str = "https://github.com/mbdrivechains/freebank-app/releases";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// A check is reused for this long, unless asked again from Settings.
const CHECK_AGE: Duration = Duration::from_secs(6 * 3600);
/// No package is anywhere near this big (the AppImage is about 80 MB).
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const TRANSLOCATED: &str = "Move FreeBank to your Applications folder and open it from there: macOS runs it from a \
                            temporary place now, so it can't update itself.";
const DISK_IMAGE: &str = "FreeBank runs from its disk image: drag it to your Applications folder and open it from \
                          there, and it can update itself.";

/// Where releases are read from, and the key their SHA256SUMS must be signed with.
#[derive(Clone, Debug)]
pub struct Source {
    /// The latest release's files: `<latest>/SHA256SUMS`.
    latest: String,
    /// A release's files by tag: `<by_tag>/v0.2.5/<name>`.
    by_tag: String,
    key: String,
}

impl Source {
    /// GitHub and the release key. A build with the `update-test` feature (never released) reads
    /// FREEBANK_UPDATE_URL (`<url>/latest/…`, `<url>/v<version>/…`) and FREEBANK_UPDATE_KEY instead, for the
    /// end-to-end test.
    pub fn new() -> Self {
        #[cfg(feature = "update-test")]
        if let (Ok(url), Ok(key)) = (std::env::var("FREEBANK_UPDATE_URL"), std::env::var("FREEBANK_UPDATE_KEY")) {
            // Only a server on this computer, even in a test build.
            if loopback(&url) {
                return Source { latest: format!("{url}/latest"), by_tag: url, key };
            }
        }
        Source {
            latest: format!("{RELEASES}/latest/download"),
            by_tag: format!("{RELEASES}/download"),
            key: release_key::RELEASE_KEY.into(),
        }
    }
}

/// `url` is plain http to this computer, with nothing else in it: the end-to-end test's server.
#[cfg(any(test, feature = "update-test"))]
fn loopback(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    let local = match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    u.scheme() == "http"
        && local
        && u.username().is_empty()
        && u.password().is_none()
        && u.path() == "/"
        && u.query().is_none()
        && u.fragment().is_none()
}

/// What Settings and the update notice show.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub current: String,
    /// The latest release whose SHA256SUMS is signed.
    pub latest: Option<String>,
    pub available: bool,
    /// How this copy updates: "self" (it replaces itself and restarts), "apt" (the Debian package, FreeBank's apt
    /// repository set up: Software Updater), "deb" (the Debian package without it: the release page), or "download"
    /// (anything else: the release page; `why` says why).
    pub how: &'static str,
    /// "apt" or "deb", and Update and restart can install the new package here (through the password prompt; the
    /// release has its .deb).
    pub prompt: bool,
    pub why: Option<String>,
    /// The latest release's page.
    pub page: Option<String>,
    pub error: Option<String>,
}

/// The update under way: stages signature, download, verify, replace (the Debian package: install), restart.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    pub stage: String,
    pub version: Option<String>,
    pub bytes: u64,
    pub total: Option<u64>,
    /// While the restart waits for the node ("Stopping FreeBank…").
    pub note: Option<String>,
    pub error: Option<String>,
}

pub struct AppUpdater {
    src: Source,
    http: reqwest::Client,
    checked: Mutex<Option<(Instant, Check)>>,
    progress: Arc<Mutex<Progress>>,
}

impl AppUpdater {
    pub fn new(http: reqwest::Client) -> Self {
        AppUpdater { src: Source::new(), http, checked: Mutex::new(None), progress: Arc::default() }
    }
}

/// A signed release: its version and the very SHA256SUMS text that was verified.
#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: String,
    sums: String,
}

/// The latest release, once its SHA256SUMS checks against the release key. Ok(None) while it has no SHA256SUMS.sig:
/// a release is published first and signed after.
///
/// SHA256SUMS comes from the latest release, and its signature from the release that SHA256SUMS names, by tag. While
/// GitHub's latest moves to a new release, its two redirects can point at different releases for minutes (one still
/// cached on the old release): taken both from latest, the old checksums met the new signature and looked forged. By
/// tag, a stale SHA256SUMS is the older release, consistently signed, and the app is simply up to date.
async fn latest(http: &reqwest::Client, src: &Source) -> Result<Option<Release>, String> {
    let Some(sums) = install::download_bytes(http, &format!("{}/SHA256SUMS", src.latest)).await? else { return Ok(None) };
    let sums = String::from_utf8(sums).map_err(|_| "The latest release's checksums file isn't plain text.".to_string())?;
    // Read before the signature is checked, so only to pick the signature's address: package_version takes a version
    // only as three runs of digits (parse_version), so this file can't point the request anywhere but a tag. Nothing
    // else in it counts until the signature below checks out.
    let version = release_version(&sums)?;
    let Some(sig) = install::download_bytes(http, &format!("{}/v{version}/SHA256SUMS.sig", src.by_tag)).await? else {
        return Ok(None);
    };
    // Both files come from one release now, so a mismatch is a broken release, not timing: no "try again" here.
    release_key::verify_with(&src.key, sums.as_bytes(), &sig)
        .map_err(|why| format!("The latest release's signature didn't check out ({why}), so it isn't offered."))?;
    Ok(Some(Release { version, sums }))
}

/// "0.2.5" as numbers: three parts of plain digits.
fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = v.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    Some((parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?))
}

/// The version in a package's name: freebank_0.2.5_amd64.deb, FreeBank_0.2.5_amd64.AppImage,
/// FreeBank_0.2.5_universal.dmg, FreeBank_0.2.5_universal.app.tar.gz.
fn package_version(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("FreeBank_").or_else(|| name.strip_prefix("freebank_"))?;
    let (v, _) = rest.split_once('_')?;
    parse_version(v).map(|_| v)
}

/// The release's version: the one its package names carry, which must all agree.
fn release_version(sums: &str) -> Result<String, String> {
    let mut found: Option<&str> = None;
    for name in sums.lines().filter_map(|l| l.split_whitespace().nth(1)).map(|n| n.trim_start_matches('*')) {
        let Some(v) = package_version(name) else { continue };
        if found.is_some_and(|f| f != v) {
            return Err("The latest release's packages carry different versions, so it isn't offered.".into());
        }
        found = Some(v);
    }
    found.map(str::to_string).ok_or_else(|| "The latest release lists no FreeBank packages.".into())
}

fn newer(latest: &str, current: &str) -> bool {
    matches!((parse_version(latest), parse_version(current)), (Some(l), Some(c)) if l > c)
}

/// The Debian package of a release, for a computer where it can be installed.
fn deb_asset(version: &str) -> Option<String> {
    cfg!(all(target_os = "linux", target_arch = "x86_64")).then(|| format!("freebank_{version}_amd64.deb"))
}

/// The package this system updates from.
fn asset(version: &str) -> Option<String> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(format!("FreeBank_{version}_amd64.AppImage"))
    } else if cfg!(target_os = "macos") {
        Some(format!("FreeBank_{version}_universal.app.tar.gz"))
    } else {
        None
    }
}

/// How this copy of the app was installed.
#[derive(Debug, Clone, PartialEq)]
enum Install {
    /// An AppImage, replaced in place.
    AppImage(PathBuf),
    /// A Mac app bundle (…/FreeBank.app), swapped in place.
    Bundle(PathBuf),
    /// The Debian package; `apt`: FreeBank's apt repository is set up; `prompt`: pkexec is there to ask for the password,
    /// so Update and restart can install the new package.
    Deb { apt: bool, prompt: bool },
    /// Anything else, and why it can't update itself.
    Other(String),
}

/// `this_install`, off the async threads: it reads the disk and may ask the system's user directory (`safe_place`).
async fn install_kind() -> Install {
    tokio::task::spawn_blocking(this_install)
        .await
        .unwrap_or_else(|_| Install::Other("FreeBank couldn't tell how it was installed.".into()))
}

fn this_install() -> Install {
    let Ok(exe) = current_exe() else {
        return Install::Other("FreeBank couldn't find its own program.".into());
    };
    if cfg!(target_os = "macos") {
        // The bundle itself, not a link to it.
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        return mac_bundle(&exe);
    }
    if let Some(image) = crate::phone::login_item::running_appimage(&exe) {
        return match replaceable(&image) {
            Ok(()) => Install::AppImage(image),
            Err(why) => Install::Other(why),
        };
    }
    if exe == Path::new("/usr/bin/freebank") {
        return Install::Deb { apt: apt_repository_set_up(Path::new("/etc/apt")), prompt: crate::admin::pkexec().is_some() };
    }
    Install::Other("This copy of FreeBank wasn't installed from a release package, so it can't update itself.".into())
}

/// This program's path, as installed: what `std::env::current_exe` says, but read as the package's program once apt has
/// put a new version in its place (Linux then names the running one "/usr/bin/freebank (deleted)"). For anything that
/// starts this program again or names it.
pub(crate) fn current_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(running_path)
}

fn running_path(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(p) => PathBuf::from(p),
        None => exe,
    }
}

/// The bundle a Mac app runs from (…/FreeBank.app/Contents/MacOS/freebank), if it can be replaced.
fn mac_bundle(exe: &Path) -> Install {
    let bundle = exe.parent().and_then(Path::parent).and_then(Path::parent);
    let Some(bundle) = bundle.filter(|b| b.extension().is_some_and(|x| x == "app")) else {
        return Install::Other("This copy of FreeBank isn't a Mac app, so it can't update itself.".into());
    };
    if bundle.to_string_lossy().contains("/AppTranslocation/") {
        return Install::Other(TRANSLOCATED.into());
    }
    if bundle.starts_with("/Volumes") && writable(bundle).is_err() {
        return Install::Other(DISK_IMAGE.into());
    }
    match replaceable(bundle) {
        Ok(()) => Install::Bundle(bundle.to_path_buf()),
        Err(why) => Install::Other(why),
    }
}

/// This user can replace `p`, and no other user could swap a file in while it is checked and renamed: the login item's
/// rule (`login_item::safe_place`).
fn replaceable(p: &Path) -> Result<(), String> {
    writable(p)?;
    crate::phone::login_item::safe_place(p)
}

/// This user can replace `p`: the new copy goes beside it, then a rename, so its folder must take writes. (A disk
/// image is read-only, so a Mac app run from one is refused here.)
fn writable(p: &Path) -> Result<(), String> {
    let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let refused = || {
            format!(
                "FreeBank is in {}, which your user can't change, so it can't update itself. Download the new \
                 version instead.",
                dir.display()
            )
        };
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|_| refused())?;
        // SAFETY: a valid C string; access() only looks.
        if unsafe { libc::access(c.as_ptr(), libc::W_OK) } != 0 {
            return Err(refused());
        }
    }
    Ok(())
}

/// A line in /etc/apt's sources that isn't commented out names apt.ecxfreebank.com (one-line or deb822 style). Only
/// the files apt reads count (sources.list, *.list, *.sources: not .save or .dpkg-old), and not a deb822 file turned
/// off with "Enabled: no".
pub(crate) fn apt_repository_set_up(etc_apt: &Path) -> bool {
    let mut files = vec![etc_apt.join("sources.list")];
    if let Ok(d) = std::fs::read_dir(etc_apt.join("sources.list.d")) {
        files.extend(d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "list" || x == "sources")));
    }
    files.iter().any(|f| {
        let Ok(t) = std::fs::read_to_string(f) else { return false };
        // deb822 stanzas are separated by blank lines; a one-line file is one stanza of lines.
        t.split("\n\n").any(|stanza| {
            let off = stanza.lines().any(|l| {
                let l = l.trim().to_ascii_lowercase();
                l.strip_prefix("enabled:").is_some_and(|v| matches!(v.trim(), "no" | "false" | "off"))
            });
            !off && stanza.lines().any(|l| !l.trim_start().starts_with('#') && l.contains("apt.ecxfreebank.com"))
        })
    })
}

fn page(version: &str) -> String {
    format!("{RELEASES}/tag/v{version}")
}

/// The check Settings and the notice show, for a release (or none) found by `latest`.
fn check_result(found: Result<Option<Release>, String>, how: &Install) -> Check {
    let (mut how_name, mut why) = match how {
        Install::AppImage(_) | Install::Bundle(_) => ("self", None),
        Install::Deb { apt: true, .. } => ("apt", None),
        Install::Deb { apt: false, .. } => ("deb", None),
        Install::Other(why) => ("download", Some(why.clone())),
    };
    // The Debian package updates from here when pkexec can ask for the password and the release has its .deb.
    let prompt = matches!(how, Install::Deb { prompt: true, .. })
        && matches!(&found, Ok(Some(r)) if deb_asset(&r.version).is_some_and(|a| install::listed_hash(&r.sums, &a).is_some()));
    // A release without this system's update package (a build that failed, say) is offered as a download.
    if let Ok(Some(r)) = &found {
        if how_name == "self" && !asset(&r.version).is_some_and(|a| install::listed_hash(&r.sums, &a).is_some()) {
            how_name = "download";
            why = Some("This release has no update package for this system: download it from the release page.".into());
        }
    }
    let (latest, error) = match found {
        Ok(r) => (r.map(|r| r.version), None),
        Err(e) => (None, Some(e)),
    };
    Check {
        current: VERSION.into(),
        available: latest.as_deref().is_some_and(|l| newer(l, VERSION)),
        page: latest.as_deref().map(page),
        latest,
        how: how_name,
        prompt,
        why,
        error,
    }
}

#[tauri::command]
pub async fn app_update_check(upd: State<'_, Arc<AppUpdater>>, force: bool) -> Result<Check, String> {
    if !force {
        if let Some((at, c)) = upd.checked.lock().unwrap().as_ref() {
            if at.elapsed() < CHECK_AGE {
                return Ok(c.clone());
            }
        }
    }
    let found = latest(&upd.http, &upd.src).await;
    let c = check_result(found, &install_kind().await);
    *upd.checked.lock().unwrap() = Some((Instant::now(), c.clone()));
    Ok(c)
}

/// Settings > App updates and the one-time question: whether to offer "Get FreeBank updates with Software Updater".
/// Only for the .deb with FreeBank's apt repository not set up, its key in place (the .deb ships it) and pkexec there
/// to ask for the password.
#[tauri::command]
pub async fn apt_updates_offer() -> bool {
    matches!(install_kind().await, Install::Deb { apt: false, .. })
        && Path::new(crate::admin::APT_KEYRING).is_file()
        && crate::admin::pkexec().is_some()
}

/// The user said yes: FreeBank's apt source is written through the password prompt, and Software Updater offers new
/// versions from then on.
#[tauri::command]
pub async fn apt_updates_enable(upd: State<'_, Arc<AppUpdater>>) -> Result<(), String> {
    if !apt_updates_offer().await {
        return Err("FreeBank's apt repository can't be set up from here.".into());
    }
    tokio::task::spawn_blocking(|| crate::admin::run_as_root(&crate::admin::apt_enable_script()))
        .await
        .map_err(|_| "FreeBank couldn't ask for your password.".to_string())??;
    // The cached check said "deb".
    *upd.checked.lock().unwrap() = None;
    if !apt_repository_set_up(Path::new("/etc/apt")) {
        return Err("The apt source was written, but apt doesn't read it.".into());
    }
    Ok(())
}

#[tauri::command]
pub fn app_update_progress(upd: State<'_, Arc<AppUpdater>>) -> Progress {
    upd.progress.lock().unwrap().clone()
}

/// What keeps the app from updating or restarting just now (the node being stopped, installed or updated), if anything.
fn busy(mgr: &NodeManager) -> Option<String> {
    if let Some(what) = mgr.activity.lock().unwrap().clone() {
        return Some(what);
    }
    if mgr.install.lock().unwrap().running {
        return Some("The FreeBank node is being installed.".into());
    }
    if mgr.update.lock().unwrap().running {
        return Some("The FreeBank node is being updated.".into());
    }
    None
}

/// The node is rebuilding its data (`-reindex`): the restart waits for it.
fn rebuilding(mgr: &NodeManager) -> bool {
    mgr.reindex.load(Ordering::SeqCst) == crate::node::process::REINDEX_RUNNING
}

/// "Update and restart": download, check and put the new version in place, then restart on it.
#[tauri::command]
pub fn app_update_start(
    app: AppHandle,
    upd: State<'_, Arc<AppUpdater>>,
    mgr: State<'_, Arc<NodeManager>>,
) -> Result<(), String> {
    mgr.still_here()?;
    {
        let mut p = upd.progress.lock().unwrap();
        if p.running {
            return Ok(());
        }
        // Obliterate claims the node and then looks at this flag; this sets the flag and then looks at the node. So
        // the two never both go ahead.
        mgr.app_updating.store(true, Ordering::SeqCst);
        if let Some(what) = busy(&mgr) {
            mgr.app_updating.store(false, Ordering::SeqCst);
            return Err(format!("Please wait: {what}"));
        }
        *p = Progress { running: true, stage: "signature".into(), ..Default::default() };
    }
    // Not while the background part is at an automatic round (the lock is held for the whole update).
    let Some(lock) = auto_lock(&mgr.app_dir) else {
        mgr.app_updating.store(false, Ordering::SeqCst);
        *upd.progress.lock().unwrap() = Progress::default();
        return Err(AUTO_BUSY.into());
    };
    forget_failure(&mgr.app_dir);
    let (upd, mgr) = (upd.inner().clone(), mgr.inner().clone());
    tauri::async_runtime::spawn(async move {
        let _lock = lock;
        let how = install_kind().await;
        let result = update(&upd.http, &upd.src, &how, &upd.progress, VERSION, &|| mgr.still_here()).await;
        match result.map_err(|s| s.why) {
            Ok(version) => {
                crate::activity::note(&format!("FreeBank app {version} is in place; restarting on it"));
                restart_when_free(&app, &mgr, &upd.progress).await;
            }
            Err(e) => {
                mgr.app_updating.store(false, Ordering::SeqCst);
                crate::activity::note(&format!("App update failed: {e}"));
                let mut p = upd.progress.lock().unwrap();
                p.running = false;
                p.error = Some(e);
            }
        }
    });
    Ok(())
}

/// Restart once nothing holds the node (a stop, a node install or update, a rebuild), then claim it so nothing starts
/// meanwhile. It waits as long as that takes: the screen says what for, and closing FreeBank by hand opens the new
/// version too. Never after Obliterate.
async fn restart_when_free(app: &AppHandle, mgr: &NodeManager, p: &Mutex<Progress>) {
    loop {
        if mgr.still_here().is_err() {
            mgr.app_updating.store(false, Ordering::SeqCst);
            set(p, |s| {
                s.running = false;
                s.note = None;
                s.error = Some("FreeBank was removed from this computer, so it doesn't restart.".into());
            });
            return;
        }
        let mut held = busy(mgr);
        if held.is_none() && rebuilding(mgr) {
            // A rebuild's end is noticed when the node's status is read; the Node tab does that only while it is open.
            let _ = crate::node::process::status(mgr).await;
            if rebuilding(mgr) {
                held = Some("The FreeBank node is rebuilding its data.".into());
            }
        }
        set(p, |s| {
            s.stage = "restart".into();
            s.note = held.clone();
        });
        if held.is_none() {
            if let Ok(claim) = mgr.busy("Restarting FreeBank on its new version…") {
                // Kept until the app exits. The exit stops the node without it (node::background::at_exit).
                std::mem::forget(claim);
                break;
            }
        }
        tokio::time::sleep(Duration::from_secs(if rebuilding(mgr) { 3 } else { 1 })).await;
    }
    crate::front::mark(&crate::network::top_of(&mgr.app_dir));
    app.request_restart();
}

fn set(p: &Mutex<Progress>, f: impl FnOnce(&mut Progress)) {
    f(&mut p.lock().unwrap());
}

/// Why an update didn't go ahead, and whether that was the release's own doing (`release`): no package for this system
/// in its signed checksums, a download that doesn't match them or is far too big, or a new version that couldn't be
/// put in place. Anything else passes (the network, a server error, the node busy, not signed yet, nothing newer): an
/// automatic round tries again at the next one.
#[derive(Debug, Clone, PartialEq)]
struct Stop {
    why: String,
    release: bool,
}

impl Stop {
    fn release(why: String) -> Self {
        Stop { why, release: true }
    }
}

impl From<String> for Stop {
    fn from(why: String) -> Self {
        Stop { why, release: false }
    }
}

impl From<&str> for Stop {
    fn from(why: &str) -> Self {
        why.to_string().into()
    }
}

/// Fetch the latest signed release and put it in place of this copy; its version. Nothing is changed unless the
/// download matches its line in the signed SHA256SUMS, and `go_on` (the app is still here) still holds just before.
async fn update(
    http: &reqwest::Client,
    src: &Source,
    how: &Install,
    p: &Mutex<Progress>,
    current: &str,
    go_on: &(dyn Fn() -> Result<(), String> + Sync),
) -> Result<String, Stop> {
    let deb = matches!(how, Install::Deb { .. });
    let target = match how {
        Install::AppImage(t) | Install::Bundle(t) => t.clone(),
        // Downloaded to the temporary folder; the install reads it from the open file, never by its name.
        Install::Deb { prompt: true, .. } => std::env::temp_dir().join("freebank.deb"),
        Install::Deb { .. } => {
            return Err("This computer has no pkexec to ask for your password, so FreeBank can't install the new \
                        package: Software Updater or the release page has it."
                .into())
        }
        Install::Other(why) => return Err(why.clone().into()),
    };
    let release = latest(http, src).await?.ok_or("The latest release isn't signed yet. Try again later.")?;
    if !newer(&release.version, current) {
        return Err(format!("FreeBank {current} is already the newest version.").into());
    }
    let name = if deb { deb_asset(&release.version) } else { asset(&release.version) };
    let name = name.ok_or_else(|| Stop::release("FreeBank has no update for this system.".into()))?;
    let want = install::listed_hash(&release.sums, &name)
        .ok_or_else(|| Stop::release(format!("{name} isn't in the release's signed checksums.")))?;
    set(p, |s| {
        s.stage = "download".into();
        s.version = Some(release.version.clone());
    });

    let (tmp, mut file) = fresh_beside(&target, if deb { ".deb" } else { "" })?;
    let url = format!("{}/v{}/{}", src.by_tag, release.version, name);
    let got = download_to(http, &url, &mut file, install::STALL, |bytes, total| {
        set(p, |s| {
            s.bytes = bytes;
            s.total = total;
        })
    })
    .await;
    set(p, |s| s.stage = "verify".into());
    let checked = got.and_then(|got| {
        if got == want {
            Ok(())
        } else {
            Err(Stop::release(format!(
                "The download didn't match the release's signed checksums, so nothing was changed. Please try again. \
                 (expected {want}, got {got})"
            )))
        }
    });
    let result = match checked.and_then(|()| go_on().map_err(Stop::from)) {
        Err(e) => Err(e),
        Ok(()) => {
            set(p, |s| s.stage = if deb { "install" } else { "replace" }.into());
            // The checked file goes on by its handle, not by its name (the .deb as the root script's stdin, checked
            // again there); the file work runs off the async threads.
            let (how, new, version) = (how.clone(), tmp.clone(), release.version.clone());
            tokio::task::spawn_blocking(move || match how {
                Install::AppImage(image) => replace_file(file, &new, &image),
                Install::Bundle(bundle) => swap_bundle(file, &bundle, &version, mac_os_version()),
                Install::Deb { .. } => {
                    let script = crate::admin::deb_install_script(&want, &version)?;
                    std::io::Seek::rewind(&mut file).map_err(|e| format!("Couldn't read the download again: {e}"))?;
                    crate::admin::run_as_root_with(&script, file.into())
                }
                Install::Other(_) => Err("This copy of FreeBank can't update itself.".into()),
            })
            .await
            .unwrap_or_else(|e| Err(format!("The update stopped: {e}")))
            .map_err(Stop::release)
        }
    };
    let _ = std::fs::remove_file(&tmp);
    result.map(|()| release.version)
}

/// A new file beside `target`, under a name nothing else uses, readable only by this user. Open for reading too: the
/// Mac update is unpacked from this very handle (security re-review, 2026-10-03: write-only, it never could be).
fn fresh_beside(target: &Path, suffix: &str) -> Result<(PathBuf, std::fs::File), String> {
    let dir = target.parent().unwrap_or(Path::new("."));
    for _ in 0..8 {
        let p = dir.join(format!(".freebank-update-{:016x}{suffix}", rand::random::<u64>()));
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(&p) {
            Ok(f) => return Ok((p, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Couldn't write in {}: {e}", dir.display())),
        }
    }
    Err(format!("Couldn't write in {}.", dir.display()))
}

/// Stream `url` into `f`, reporting bytes as they arrive; the SHA-256 of what was written. Asked again after a server
/// error or a dropped connection, as the node's downloads are (`install::get_retrying`), and given up once nothing has
/// come for `stall`; a slow link takes as long as it takes.
async fn download_to(
    http: &reqwest::Client,
    url: &str,
    f: &mut std::fs::File,
    stall: Duration,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<String, Stop> {
    let mut resp = install::get_retrying(http, url, install::Limit::Stall(stall))
        .await
        .and_then(|r| r.error_for_status().map_err(|e| e.to_string()))
        .map_err(|e| install::download_failed(url, &e))?;
    let total = resp.content_length();
    progress(0, total);
    let mut h = Sha256::new();
    let mut got = 0u64;
    while let Some(chunk) = install::next_chunk(&mut resp, stall).await.map_err(|e| format!("Download interrupted: {e}"))? {
        let chunk = chunk.as_ref();
        got += chunk.len() as u64;
        if got > MAX_DOWNLOAD {
            return Err(Stop::release("The download is far bigger than any FreeBank package, so it was stopped.".into()));
        }
        f.write_all(chunk).map_err(|e| format!("Couldn't save the download: {e}"))?;
        h.update(chunk);
        progress(got, total);
    }
    f.sync_all().map_err(|e| format!("Couldn't save the download: {e}"))?;
    Ok(hex::encode(h.finalize()))
}

/// The checked AppImage (`file`, at `new`) takes `image`'s place: as executable as the old one, never writable by
/// others.
fn replace_file(file: std::fs::File, new: &Path, image: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let old = std::fs::metadata(image).map(|m| m.permissions().mode()).unwrap_or(0o755);
        let mode = (old | 0o500) & 0o755;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("Couldn't prepare the new version: {e}"))?;
    }
    drop(file);
    std::fs::rename(new, image).map_err(|e| format!("Couldn't put the new version in place: {e}"))
}

/// Unpack the new FreeBank.app from the checked `archive` (its handle, read from the start) beside `bundle`, check it,
/// and exchange the two; the old bundle then goes with the unpacking folder. `os`: this Mac's macOS version.
fn swap_bundle(mut archive: std::fs::File, bundle: &Path, version: &str, os: Option<(u32, u32, u32)>) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    let dir = bundle.parent().unwrap_or(Path::new("."));
    let stage = dir.join(format!(".freebank-update-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&stage).map_err(|e| format!("Couldn't write in {}: {e}", dir.display()))?;
    let result = (|| {
        archive.seek(SeekFrom::Start(0)).map_err(|e| format!("Couldn't read the download: {e}"))?;
        let mut a = tar::Archive::new(flate2::read::GzDecoder::new(&mut archive));
        // No set-id bits, and nothing writable by group or others.
        a.set_mask(0o022);
        a.unpack(&stage).map_err(|e| format!("Couldn't unpack the new version: {e}"))?;
        let new = stage.join("FreeBank.app");
        check_bundle(&new, version, os)?;
        exchange(&new, bundle, true).map_err(|e| moved_refused(bundle, e))?;
        // Finder and the Dock look again at a bundle whose date changed.
        let _ = std::process::Command::new("/usr/bin/touch").arg(bundle).status();
        Ok(())
    })();
    // The old bundle is in there now; if it can't go, the next start sweeps it (`sweep_leftovers`).
    let _ = std::fs::remove_dir_all(&stage);
    result
}

/// Afterwards `a` holds what `b` held, and `b` what `a` held. In one step where the disk allows it (APFS and HFS+ on a
/// Mac, Linux's own file systems), with `atomic`; else `b` steps aside to a hidden name, `a` takes its place (`b` goes
/// back if that fails), and the old `b` moves to `a`'s name.
fn exchange(a: &Path, b: &Path, atomic: bool) -> std::io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if atomic {
        use std::os::unix::ffi::OsStrExt;
        let ca = std::ffi::CString::new(a.as_os_str().as_bytes())?;
        let cb = std::ffi::CString::new(b.as_os_str().as_bytes())?;
        // SAFETY: two valid C strings that outlive the call.
        #[cfg(target_os = "macos")]
        let r = unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_SWAP) };
        #[cfg(target_os = "linux")]
        let r = unsafe { libc::renameat2(libc::AT_FDCWD, ca.as_ptr(), libc::AT_FDCWD, cb.as_ptr(), libc::RENAME_EXCHANGE) };
        if r == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        // Only "this disk can't" falls back; anything else (a permission, App Management) is the answer.
        let cant = |c: i32| c == libc::ENOTSUP || c == libc::EOPNOTSUPP || c == libc::EINVAL || c == libc::ENOSYS;
        if !e.raw_os_error().is_some_and(cant) {
            return Err(e);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = atomic;
    let aside = b.with_file_name(format!(".freebank-old-{:016x}.app", rand::random::<u64>()));
    std::fs::rename(b, &aside)?;
    if let Err(e) = std::fs::rename(a, b) {
        let _ = std::fs::rename(&aside, b);
        return Err(e);
    }
    // If this one fails, the old copy stays under its hidden name until the next start sweeps it.
    let _ = std::fs::rename(&aside, a);
    Ok(())
}

fn moved_refused(bundle: &Path, e: std::io::Error) -> String {
    #[cfg(unix)]
    let not_permitted = e.raw_os_error() == Some(libc::EPERM);
    #[cfg(not(unix))]
    let not_permitted = false;
    let hint = if not_permitted {
        " If macOS asks whether FreeBank may change apps, allow it in System Settings → Privacy & Security → App \
         Management, or download the new version."
    } else {
        " Download the new version instead."
    };
    format!("Couldn't replace {} ({e}).{hint}", bundle.display())
}

/// The unpacked bundle is FreeBank, at the version the signed checksums named, with its program, for a macOS this Mac
/// has (`os`; a version that needs a newer one would install and then not open).
fn check_bundle(app: &Path, version: &str, os: Option<(u32, u32, u32)>) -> Result<(), String> {
    let wrong = |what: &str| format!("The new version doesn't look right ({what}), so nothing was changed.");
    let plist = std::fs::read(app.join("Contents/Info.plist")).map_err(|_| wrong("no Info.plist"))?;
    let text = String::from_utf8_lossy(&plist);
    if plist_string(&text, "CFBundleIdentifier") != Some("com.ecxfreebank.freebank") {
        return Err(wrong("another app's bundle"));
    }
    if plist_string(&text, "CFBundleShortVersionString") != Some(version) {
        return Err(wrong("another version"));
    }
    let exe = plist_string(&text, "CFBundleExecutable").ok_or_else(|| wrong("no program named"))?;
    if exe.contains('/') || !app.join("Contents/MacOS").join(exe).is_file() {
        return Err(wrong("no program"));
    }
    if let (Some(os), Some(min)) = (os, plist_string(&text, "LSMinimumSystemVersion").and_then(loose_version)) {
        if os < min {
            return Err(format!(
                "FreeBank {version} needs macOS {}.{} or later, and this Mac has {}.{}.{}, so nothing was changed.",
                min.0, min.1, os.0, os.1, os.2
            ));
        }
    }
    Ok(())
}

/// "14", "14.2" or "14.2.1" as numbers (a missing part is 0).
fn loose_version(v: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = v.trim().split('.').collect();
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n = |i: usize| parts.get(i).map_or(Some(0), |p| p.parse().ok());
    Some((n(0)?, n(1)?, n(2)?))
}

/// This Mac's macOS version (`sw_vers`); None elsewhere, or when it can't be read.
fn mac_os_version() -> Option<(u32, u32, u32)> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok()?;
    loose_version(std::str::from_utf8(&out.stdout).ok()?)
}

/// At start: what an interrupted update left beside the app (`.freebank-update-…`, `.freebank-old-….app`), or for the
/// Debian package in the temporary folder (`.freebank-update-….deb`), goes, once an hour old. Only those names, only
/// this user's, never through a link.
pub fn sweep_leftovers() {
    match this_install() {
        Install::AppImage(target) | Install::Bundle(target) => {
            if let Some(dir) = target.parent() {
                sweep(dir, Duration::from_secs(3600));
            }
        }
        Install::Deb { .. } => sweep(&std::env::temp_dir(), Duration::from_secs(3600)),
        Install::Other(_) => {}
    }
}

fn leftover_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".freebank-update-").or_else(|| name.strip_prefix(".freebank-old-")) else {
        return false;
    };
    let hex = rest.strip_suffix(".app").or_else(|| rest.strip_suffix(".deb")).unwrap_or(rest);
    hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// How long since the entry last changed: its ctime where there is one (a rename updates it, so a bundle just set aside
/// counts as new), else its mtime.
fn changed_age(m: &std::fs::Metadata) -> Option<Duration> {
    #[cfg(unix)]
    {
        let ctime = std::time::UNIX_EPOCH + Duration::from_secs(u64::try_from(std::os::unix::fs::MetadataExt::ctime(m)).ok()?);
        return ctime.elapsed().ok();
    }
    #[cfg(not(unix))]
    m.modified().ok()?.elapsed().ok()
}

fn sweep(dir: &Path, min_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if !e.file_name().to_str().is_some_and(leftover_name) {
            continue;
        }
        let path = e.path();
        let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::uid(&m) != unsafe { libc::getuid() } {
            continue;
        }
        if !changed_age(&m).is_some_and(|age| age >= min_age) {
            continue;
        }
        let _ = if m.is_dir() {
            std::fs::remove_dir_all(&path)
        } else if m.is_file() {
            std::fs::remove_file(&path)
        } else {
            continue;
        };
    }
}

/// The string after `<key>KEY</key>` in an XML property list (Tauri writes Info.plist as XML).
fn plist_string<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let at = plist.find(&format!("<key>{key}</key>"))? + key.len() + "<key></key>".len();
    let rest = plist[at..].trim_start().strip_prefix("<string>")?;
    rest.split_once("</string>").map(|(v, _)| v)
}

// ---- Automatic updates (v0.4.2, opt in; Settings > App updates) ---------------------------------------------------
//
// With `auto_update` on, the app and its background part each try a round every few hours; a lock file lets one at a
// time go ahead. A round is exactly the update above (signed SHA256SUMS, the download checked against its line, the
// Mac bundle checked again before the swap), without the restart: the new version runs from the next start, and the
// app says so. `UPDATED_TO` records what was put in place, so a copy still running the old version doesn't fetch it
// again.

/// How often a round runs, and how long after a start the first one waits.
pub const AUTO_EVERY: Duration = Duration::from_secs(6 * 3600);
pub const AUTO_FIRST: Duration = Duration::from_secs(5 * 60);
const UPDATED_TO: &str = "updated-to";
/// The last automatic round that failed: that version isn't tried again by itself (a newer one is, or a manual update).
const AUTO_FAILED: &str = "auto-failed.json";
const AUTO_LOCK: &str = "update.lock";
pub(crate) const AUTO_BUSY: &str = "An automatic update is under way; try again in a few minutes.";

fn auto_on(app_dir: &Path) -> bool {
    std::fs::read(app_dir.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<crate::node::Settings>(&b).ok())
        .is_some_and(|s| s.auto_update)
}

/// The version at the Mac bundle's place, from its Info.plist; None for anything else (an AppImage carries no
/// readable version) or an unreadable bundle.
fn version_in_place(how: &Install) -> Option<String> {
    let Install::Bundle(b) = how else { return None };
    let text = std::fs::read_to_string(b.join("Contents/Info.plist")).ok()?;
    plist_string(&text, "CFBundleShortVersionString").map(str::to_string)
}

/// The version an automatic round put in place that this copy isn't running yet, checked against the bundle where
/// it can be. Once a start runs it (or a newer one), or the copy in place isn't it, the record goes.
pub fn installed_pending(app_dir: &Path, running: &str) -> Option<String> {
    pending_in(app_dir, running, None)
}

fn pending_in(app_dir: &Path, running: &str, in_place: Option<&str>) -> Option<String> {
    let v = std::fs::read_to_string(app_dir.join(UPDATED_TO)).ok()?.trim().to_string();
    if newer(&v, running) && in_place.is_none_or(|p| p == v) {
        Some(v)
    } else {
        let _ = std::fs::remove_file(app_dir.join(UPDATED_TO));
        None
    }
}

/// dpkg's record of what is installed: every user can read it, so no password is needed.
const DPKG_STATUS: &str = "/var/lib/dpkg/status";

/// For the Debian package: a newer version that apt or Software Updater installed while this copy runs, which Restart
/// now opens (the restart starts /usr/bin/freebank again, and that is now the new version). Linux names a running
/// program that has been replaced "… (deleted)", so dpkg's record is read only once that has happened.
async fn deb_waiting() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    tokio::task::spawn_blocking(move || deb_waiting_in(&exe, Path::new(DPKG_STATUS), VERSION)).await.ok().flatten()
}

fn deb_waiting_in(exe: &Path, status: &Path, running: &str) -> Option<String> {
    if running_path(exe.to_path_buf()) == exe {
        return None;
    }
    let v = deb_version(&std::fs::read_to_string(status).ok()?)?;
    newer(&v, running).then_some(v)
}

/// The version of the "freebank" package in dpkg's status file, once it is fully installed (not while apt is part way
/// through unpacking or setting it up). An epoch or a Debian revision around it is left off.
fn deb_version(status: &str) -> Option<String> {
    for entry in status.split("\n\n") {
        let field = |name: &str| {
            entry.lines().find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(':')).map(str::trim))
        };
        if field("Package") != Some("freebank") {
            continue;
        }
        if field("Status").and_then(|s| s.split_whitespace().nth(2)) != Some("installed") {
            return None;
        }
        let v = field("Version")?;
        let v = v.split_once(':').map_or(v, |(_, v)| v);
        let v = v.split_once('-').map_or(v, |(v, _)| v);
        return parse_version(v).map(|_| v.to_string());
    }
    None
}

#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct AutoFailed {
    pub version: String,
    pub reason: String,
    pub at: u64,
}

fn auto_failed(app_dir: &Path) -> Option<AutoFailed> {
    serde_json::from_slice(&std::fs::read(app_dir.join(AUTO_FAILED)).ok()?).ok()
}

fn forget_failure(app_dir: &Path) {
    let _ = std::fs::remove_file(app_dir.join(AUTO_FAILED));
}

/// An exclusive, non-blocking lock on `update.lock`, held while the File lives; None when another FreeBank process
/// holds it. Taken by automatic rounds and by "Update and restart", so the app and its background part never update
/// at once.
#[cfg(unix)]
pub(crate) fn auto_lock(app_dir: &Path) -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    let _ = std::fs::create_dir_all(app_dir);
    let f = std::fs::OpenOptions::new().create(true).write(true).open(app_dir.join(AUTO_LOCK)).ok()?;
    // SAFETY: flock on a descriptor this File owns; released when it closes.
    (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(f)
}
#[cfg(not(unix))]
pub(crate) fn auto_lock(_app_dir: &Path) -> Option<std::fs::File> {
    None
}

/// One automatic round: Some(version) when it put a newer signed release in place. Quiet when off, when another
/// process is at it, when this copy can't update itself, when there's nothing new, when that version is already in
/// place, or when it failed before (until a newer release, or a manual update). `p` is the progress the screen reads.
pub async fn auto_round(
    app_dir: &Path,
    http: &reqwest::Client,
    p: &Mutex<Progress>,
    go_on: &(dyn Fn() -> Result<(), String> + Sync),
) -> Option<String> {
    if !auto_on(app_dir) {
        return None;
    }
    let _lock = auto_lock(app_dir)?;
    let how = install_kind().await;
    if !matches!(how, Install::AppImage(_) | Install::Bundle(_)) {
        return None;
    }
    let src = Source::new();
    let release = latest(http, &src).await.ok().flatten()?;
    if !newer(&release.version, VERSION) {
        return None;
    }
    let in_place = version_in_place(&how);
    if in_place.as_deref() == Some(release.version.as_str())
        || (in_place.is_none() && installed_pending(app_dir, VERSION).as_deref() == Some(release.version.as_str()))
    {
        let _ = std::fs::write(app_dir.join(UPDATED_TO), &release.version);
        return None;
    }
    if auto_failed(app_dir).is_some_and(|f| f.version == release.version) {
        return None;
    }
    let result = update(http, &src, &how, p, VERSION, go_on).await;
    after_round(app_dir, &release.version, result)
}

/// What a round leaves behind. Put in place: the version, recorded. Stopped by the release itself: recorded, so that
/// version isn't tried again by itself (a newer one is, or a manual update). Stopped by anything passing (the network,
/// the node busy): nothing recorded, so the next round tries again.
fn after_round(app_dir: &Path, version: &str, result: Result<String, Stop>) -> Option<String> {
    match result {
        Ok(v) => {
            if let Err(e) = std::fs::write(app_dir.join(UPDATED_TO), &v) {
                crate::activity::note(&format!("FreeBank app {v} is in place, but its record couldn't be written: {e}"));
            }
            forget_failure(app_dir);
            crate::activity::note(&format!("FreeBank app {v} was put in place by itself; it runs from the next start"));
            Some(v)
        }
        Err(Stop { why, release }) => {
            if release {
                let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let f = AutoFailed { version: version.to_string(), reason: why.clone(), at };
                let _ = std::fs::write(app_dir.join(AUTO_FAILED), serde_json::to_vec(&f).unwrap_or_default());
            }
            crate::activity::note(&format!("Automatic app update to {version} didn't go ahead: {why}"));
            None
        }
    }
}

#[derive(Serialize)]
pub struct AutoInfo {
    pub on: bool,
    /// Put in place by an automatic round (or, for the Debian package, installed by apt or Software Updater), not
    /// running yet.
    pub installed: Option<String>,
    /// This copy can update itself (an AppImage or the Mac app in Applications); otherwise the switch has no effect.
    pub can: bool,
    /// The last automatic round that failed, and why: that version waits for a manual update.
    pub failed: Option<AutoFailed>,
}

#[tauri::command]
pub async fn app_auto_update_get(mgr: State<'_, Arc<NodeManager>>) -> Result<AutoInfo, String> {
    let on = mgr.settings.lock().await.auto_update;
    let how = install_kind().await;
    let can = matches!(how, Install::AppImage(_) | Install::Bundle(_));
    let installed = match how {
        Install::Deb { .. } => deb_waiting().await,
        _ => pending_in(&mgr.app_dir, VERSION, version_in_place(&how).as_deref()),
    };
    let failed = auto_failed(&mgr.app_dir).filter(|f| newer(&f.version, VERSION));
    Ok(AutoInfo { on, installed, can, failed })
}

#[tauri::command]
pub async fn app_auto_update_set(mgr: State<'_, Arc<NodeManager>>, on: bool) -> Result<(), String> {
    mgr.still_here()?;
    let mut s = mgr.settings.lock().await.clone();
    s.auto_update = on;
    mgr.save_settings(s).await
}

/// "Restart now" after an automatic round, or after apt or Software Updater installed a newer Debian package: the usual
/// restart, once nothing holds the node, with its progress on screen.
#[tauri::command]
pub async fn app_update_restart(
    app: AppHandle,
    upd: State<'_, Arc<AppUpdater>>,
    mgr: State<'_, Arc<NodeManager>>,
) -> Result<(), String> {
    mgr.still_here()?;
    let waiting = match install_kind().await {
        Install::Deb { .. } => deb_waiting().await,
        _ => installed_pending(&mgr.app_dir, VERSION),
    };
    if waiting.is_none() {
        return Err("There's no new version waiting to start.".into());
    }
    {
        let mut p = upd.progress.lock().unwrap();
        if p.running {
            return Ok(());
        }
        *p = Progress { running: true, stage: "restart".into(), ..Default::default() };
    }
    mgr.app_updating.store(true, Ordering::SeqCst);
    let (upd, mgr) = (upd.inner().clone(), mgr.inner().clone());
    tauri::async_runtime::spawn(async move { restart_when_free(&app, &mgr, &upd.progress).await });
    Ok(())
}

/// The app's own rounds, for as long as it runs. A round shows on screen as an update under way (so "Update and
/// restart" can't start a second one), and holds `app_updating` (which keeps Obliterate and node work apart) only
/// for the step that puts the new version in place.
pub fn spawn_auto(upd: Arc<AppUpdater>, mgr: Arc<NodeManager>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AUTO_FIRST).await;
        loop {
            let ours = {
                let mut p = upd.progress.lock().unwrap();
                if p.running || mgr.still_here().is_err() {
                    false
                } else {
                    *p = Progress { running: true, stage: "signature".into(), ..Default::default() };
                    true
                }
            };
            if ours {
                let set = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let (m, s) = (mgr.clone(), set.clone());
                let go_on = move || -> Result<(), String> {
                    m.still_here()?;
                    // As app_update_start: the flag first, then the node; the two never both go ahead.
                    m.app_updating.store(true, Ordering::SeqCst);
                    s.store(true, Ordering::SeqCst);
                    if let Some(what) = busy(&m) {
                        m.app_updating.store(false, Ordering::SeqCst);
                        s.store(false, Ordering::SeqCst);
                        return Err(format!("Please wait: {what}"));
                    }
                    Ok(())
                };
                auto_round(&mgr.app_dir, &upd.http, &upd.progress, &go_on).await;
                if set.load(Ordering::SeqCst) {
                    mgr.app_updating.store(false, Ordering::SeqCst);
                }
                *upd.progress.lock().unwrap() = Progress::default();
            }
            tokio::time::sleep(AUTO_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto_dir(what: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fb-auto-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_record_goes_when_the_copy_in_place_isnt_that_version() {
        let d = auto_dir("inplace");
        std::fs::write(d.as_path().join(UPDATED_TO), "0.4.3").unwrap();
        assert_eq!(pending_in(d.as_path(), "0.4.2", Some("0.4.3")).as_deref(), Some("0.4.3"));
        assert_eq!(pending_in(d.as_path(), "0.4.2", Some("0.4.2")), None, "an older copy was put back by hand");
        assert!(!d.as_path().join(UPDATED_TO).exists());
    }

    #[test]
    fn a_failed_round_is_remembered_until_forgotten() {
        let d = auto_dir("failed");
        assert_eq!(auto_failed(d.as_path()), None);
        let f = AutoFailed { version: "0.4.3".into(), reason: "needs macOS 15".into(), at: 1 };
        std::fs::write(d.as_path().join(AUTO_FAILED), serde_json::to_vec(&f).unwrap()).unwrap();
        assert_eq!(auto_failed(d.as_path()), Some(f));
        forget_failure(d.as_path());
        assert_eq!(auto_failed(d.as_path()), None);
    }

    /// dpkg's status file as it reads mid-list: other packages around ours, a description with continuation lines.
    fn status_with(entry: &str) -> String {
        format!(
            "Package: freebank-extra\nStatus: install ok installed\nVersion: 9.9.9\n\n\
             Package: freebanker\nStatus: install ok installed\nVersion: 8.8.8\n\n\
             {entry}\n\n\
             Package: zlib1g\nStatus: install ok installed\nPriority: optional\nVersion: 1:1.3.dfsg-3.1ubuntu2.1\n\
             Description: compression library - runtime\n zlib is a library implementing the deflate method\n"
        )
    }

    #[test]
    fn the_debian_packages_version_is_read_from_dpkgs_record() {
        let ours = |status: &str, version: &str| {
            format!(
                "Package: freebank\nStatus: {status}\nPriority: optional\nSection: utils\nInstalled-Size: 31000\n\
                 Maintainer: FreeBank\nArchitecture: amd64\nVersion: {version}\nDepends: libwebkit2gtk-4.1-0, \
                 libgtk-3-0\nDescription: FreeBank\n A free-banking drivechain."
            )
        };
        assert_eq!(deb_version(&status_with(&ours("install ok installed", "0.7.24"))).as_deref(), Some("0.7.24"));
        assert_eq!(deb_version(&status_with(&ours("hold ok installed", "0.7.24"))).as_deref(), Some("0.7.24"), "held");
        assert_eq!(deb_version(&status_with(&ours("install ok installed", "1:0.7.24-2"))).as_deref(), Some("0.7.24"));
        for part_way in ["install ok unpacked", "install ok half-installed", "install ok half-configured"] {
            assert_eq!(deb_version(&status_with(&ours(part_way, "0.7.24"))), None, "{part_way}: apt isn't done yet");
        }
        assert_eq!(deb_version(&status_with(&ours("deinstall ok config-files", "0.7.24"))), None, "removed");
        assert_eq!(deb_version(&status_with(&ours("install ok installed", "0.7"))), None, "not three numbers");
        assert_eq!(deb_version(&status_with("Package: other\nStatus: install ok installed\nVersion: 1.0.0")), None);
        assert_eq!(deb_version(""), None);
    }

    #[test]
    fn a_newer_package_installed_under_the_running_app_waits_for_restart_now() {
        let d = auto_dir("deb");
        let status = d.as_path().join("status");
        let installed = |v: &str| {
            let entry = format!("Package: freebank\nStatus: install ok installed\nArchitecture: amd64\nVersion: {v}");
            std::fs::write(&status, status_with(&entry)).unwrap();
        };
        let replaced = Path::new("/usr/bin/freebank (deleted)");
        installed("0.7.24");
        assert_eq!(deb_waiting_in(replaced, &status, "0.7.23").as_deref(), Some("0.7.24"));
        assert_eq!(
            deb_waiting_in(Path::new("/usr/bin/freebank"), &status, "0.7.23"),
            None,
            "the running program is still the one installed: nothing was put in its place"
        );
        assert_eq!(deb_waiting_in(replaced, &status, "0.7.24"), None, "the same version again");
        assert_eq!(deb_waiting_in(replaced, &status, "0.7.25"), None, "an older package put back");
        installed("0.7.26");
        assert_eq!(deb_waiting_in(replaced, &status, "0.7.24").as_deref(), Some("0.7.26"), "the newest one installed");
        std::fs::remove_file(&status).unwrap();
        assert_eq!(deb_waiting_in(replaced, &status, "0.7.23"), None, "no record to read");
        std::fs::remove_dir_all(d.as_path()).unwrap();
    }

    #[test]
    fn an_automatic_update_waits_for_the_next_start_and_is_then_forgotten() {
        let d = auto_dir("pending");
        assert_eq!(installed_pending(d.as_path(), "0.4.2"), None);
        std::fs::write(d.as_path().join(UPDATED_TO), "0.4.3\n").unwrap();
        assert_eq!(installed_pending(d.as_path(), "0.4.2").as_deref(), Some("0.4.3"), "put in place, not running yet");
        assert_eq!(installed_pending(d.as_path(), "0.4.3"), None, "running it now");
        assert!(!d.as_path().join(UPDATED_TO).exists(), "the record goes once it runs");
    }

    #[test]
    fn automatic_updates_are_off_unless_turned_on() {
        let d = auto_dir("on");
        assert!(!auto_on(d.as_path()), "no settings");
        std::fs::write(d.as_path().join("settings.json"), r#"{"keep_running": true}"#).unwrap();
        assert!(!auto_on(d.as_path()), "older settings without the switch");
        std::fs::write(d.as_path().join("settings.json"), r#"{"auto_update": true}"#).unwrap();
        assert!(auto_on(d.as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn one_process_at_a_time() {
        let d = auto_dir("lock");
        let first = auto_lock(d.as_path());
        assert!(first.is_some());
        assert!(auto_lock(d.as_path()).is_none(), "held");
        drop(first);
        assert!(auto_lock(d.as_path()).is_some(), "free again");
    }
    use ssh_key::{private::Ed25519Keypair, HashAlg, LineEnding, PrivateKey};

    /// A throwaway release key (fixed seed) and its public half.
    fn test_key() -> (PrivateKey, String) {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let public = key.public_key().to_openssh().unwrap();
        (key, public)
    }

    fn sign(key: &PrivateKey, sums: &str) -> Vec<u8> {
        key.sign("file", HashAlg::Sha512, sums.as_bytes()).unwrap().to_pem(LineEnding::LF).unwrap().into_bytes()
    }

    fn sha(b: &[u8]) -> String {
        hex::encode(Sha256::digest(b))
    }

    /// A tiny HTTP server for the given paths; the paths asked for, in order.
    fn serve(files: Vec<(String, Vec<u8>)>) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                log.lock().unwrap().push(path.clone());
                let mut s = stream;
                match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = s.write_all(body);
                    }
                    None => {
                        let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
        (base, asked)
    }

    fn source(base: &str, key: &str) -> Source {
        Source { latest: format!("{base}/latest"), by_tag: base.to_string(), key: key.to_string() }
    }

    fn sums_for(v: &str, appimage: &[u8], tarball: &[u8]) -> String {
        format!(
            "{}  freebank_{v}_amd64.deb\n{}  FreeBank_{v}_amd64.AppImage\n{}  FreeBank_{v}_universal.app.tar.gz\n{}  FreeBank_{v}_universal.dmg\n",
            sha(b"deb"),
            sha(appimage),
            sha(tarball),
            sha(b"dmg")
        )
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.2.4"), Some((0, 2, 4)));
        for bad in ["0.2", "0.2.4.1", "0.2.+4", "0.2.-4", "v0.2.4", "0.2.4 ", "", "0..4", "0.2.4a", "0.2.1234567"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert!(newer("0.2.10", "0.2.9"), "numbers, not text");
        assert!(newer("0.3.0", "0.2.99"));
        assert!(!newer("0.2.4", "0.2.4"));
        assert!(!newer("0.2.3", "0.2.4"), "never back to an older version");
        assert!(!newer("junk", "0.2.4"));
    }

    #[test]
    fn the_release_version_comes_from_its_packages() {
        assert_eq!(release_version(&sums_for("0.2.5", b"a", b"t")), Ok("0.2.5".into()));
        // sha256sum's binary mode marks names with '*'.
        assert_eq!(release_version(&format!("{}  *FreeBank_0.2.6_amd64.AppImage\n", sha(b"a"))), Ok("0.2.6".into()));
        // Other files (latest.json, a README) don't count; packages that disagree refuse the release.
        let mixed = format!("{}  README\n{}  FreeBank_0.2.5_amd64.AppImage\n{}  freebank_0.2.6_amd64.deb\n", sha(b"r"), sha(b"a"), sha(b"d"));
        assert!(release_version(&mixed).is_err());
        assert!(release_version(&format!("{}  freebank-0.2.18-x86_64-linux-gnu.tar.gz\n", sha(b"n"))).is_err(), "a node release isn't an app release");
        assert!(release_version("").is_err());
    }

    #[test]
    fn an_apt_line_counts_only_when_it_is_not_commented_out() {
        let tmp = std::env::temp_dir().join(format!("fb-apt-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("sources.list.d")).unwrap();
        assert!(!apt_repository_set_up(&tmp));
        std::fs::write(tmp.join("sources.list.d/freebank.list"), "# deb https://apt.ecxfreebank.com stable main\n").unwrap();
        assert!(!apt_repository_set_up(&tmp));
        std::fs::write(
            tmp.join("sources.list.d/freebank.list"),
            "deb [signed-by=/usr/share/keyrings/freebank-archive-keyring.gpg] https://apt.ecxfreebank.com stable main\n",
        )
        .unwrap();
        assert!(apt_repository_set_up(&tmp));
        // apt doesn't read a .save copy, nor a deb822 file turned off.
        std::fs::remove_file(tmp.join("sources.list.d/freebank.list")).unwrap();
        std::fs::write(tmp.join("sources.list.d/freebank.list.save"), "deb https://apt.ecxfreebank.com stable main\n").unwrap();
        assert!(!apt_repository_set_up(&tmp));
        std::fs::write(
            tmp.join("sources.list.d/freebank.sources"),
            "Types: deb\nURIs: https://apt.ecxfreebank.com\nSuites: stable\nComponents: main\nEnabled: no\n",
        )
        .unwrap();
        assert!(!apt_repository_set_up(&tmp));
        std::fs::write(
            tmp.join("sources.list.d/freebank.sources"),
            "Types: deb\nURIs: https://apt.ecxfreebank.com\nSuites: stable\nComponents: main\n",
        )
        .unwrap();
        assert!(apt_repository_set_up(&tmp));
        // Another repository turned off in the same file doesn't turn ours off; "false" is off too.
        std::fs::write(
            tmp.join("sources.list.d/freebank.sources"),
            "Types: deb\nURIs: https://example.com\nEnabled: no\n\nTypes: deb\nURIs: https://apt.ecxfreebank.com\nSuites: stable\n",
        )
        .unwrap();
        assert!(apt_repository_set_up(&tmp));
        std::fs::write(
            tmp.join("sources.list.d/freebank.sources"),
            "Types: deb\nURIs: https://apt.ecxfreebank.com\nSuites: stable\nEnabled: false\n",
        )
        .unwrap();
        assert!(!apt_repository_set_up(&tmp));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn the_package_is_still_the_package_after_apt_replaced_it() {
        assert_eq!(running_path("/usr/bin/freebank (deleted)".into()), Path::new("/usr/bin/freebank"));
        assert_eq!(running_path("/usr/bin/freebank".into()), Path::new("/usr/bin/freebank"));
        assert_eq!(running_path("/home/a/FreeBank.AppImage".into()), Path::new("/home/a/FreeBank.AppImage"));
    }

    #[test]
    fn a_mac_app_runs_from_a_bundle_it_can_replace() {
        assert_eq!(
            mac_bundle(Path::new("/private/var/folders/x/AppTranslocation/ABC/d/FreeBank.app/Contents/MacOS/freebank")),
            Install::Other(TRANSLOCATED.into())
        );
        assert!(matches!(mac_bundle(Path::new("/usr/bin/freebank")), Install::Other(_)));
        // Beside the source: folders only this user can change (on a Debian or Ubuntu machine, group-writable by the
        // user's own group).
        let src = Path::new(env!("CARGO_MANIFEST_DIR"));
        let tmp = src.join(format!(".fb-bundle-{}", std::process::id()));
        let exe = tmp.join("FreeBank.app/Contents/MacOS/freebank");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        if crate::phone::login_item::safe_place(src).is_ok() {
            assert_eq!(mac_bundle(&exe), Install::Bundle(tmp.join("FreeBank.app")));
        } else {
            eprintln!("skipped: {} is a place other users could change", src.display());
        }
        std::fs::remove_dir_all(&tmp).unwrap();
        // Under /tmp, which every user can write: no self-update there.
        let shared = std::env::temp_dir().join(format!("fb-bundle-{}", std::process::id()));
        let exe = shared.join("FreeBank.app/Contents/MacOS/freebank");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert!(matches!(mac_bundle(&exe), Install::Other(_)));
        std::fs::remove_dir_all(&shared).unwrap();
        // A folder this user can't write (a disk image is read-only): the release page instead.
        assert!(writable(Path::new("/proc/1/FreeBank.app")).is_err());
    }

    #[test]
    fn what_the_check_says() {
        let sums = |v: &str| asset(v).map(|a| format!("{}  {a}\n", sha(b"p"))).unwrap_or_default();
        let r = |v: &str| Ok(Some(Release { version: v.into(), sums: sums(v) }));
        let c = check_result(r("9.0.0"), &Install::AppImage("/x".into()));
        assert!(c.available && c.how == "self" && c.error.is_none());
        assert_eq!(c.page.as_deref(), Some("https://github.com/mbdrivechains/freebank-app/releases/tag/v9.0.0"));
        assert!(!check_result(r(VERSION), &Install::AppImage("/x".into())).available);
        assert_eq!(check_result(r("9.0.0"), &Install::Deb { apt: true, prompt: false }).how, "apt");
        assert_eq!(check_result(r("9.0.0"), &Install::Deb { apt: false, prompt: false }).how, "deb");
        // The Debian package updates from here only with the password prompt and the release's .deb.
        let with_deb = |v: &str| {
            let deb = deb_asset(v).map(|a| format!("{}  {a}\n", sha(b"d"))).unwrap_or_default();
            Ok(Some(Release { version: v.into(), sums: format!("{}{deb}", sums(v)) }))
        };
        let can = cfg!(all(target_os = "linux", target_arch = "x86_64"));
        let c = check_result(with_deb("9.0.0"), &Install::Deb { apt: true, prompt: true });
        assert_eq!((c.how, c.prompt, c.available), ("apt", can, true));
        assert_eq!(check_result(with_deb("9.0.0"), &Install::Deb { apt: false, prompt: true }).prompt, can);
        assert!(!check_result(with_deb("9.0.0"), &Install::Deb { apt: true, prompt: false }).prompt);
        assert!(!check_result(r("9.0.0"), &Install::Deb { apt: true, prompt: true }).prompt, "no .deb in the release");
        assert!(!check_result(with_deb("9.0.0"), &Install::AppImage("/x".into())).prompt);
        let other = check_result(r("9.0.0"), &Install::Other("why".into()));
        assert_eq!((other.how, other.why.as_deref()), ("download", Some("why")));
        // A release without this system's package: the release page instead.
        let missing = check_result(Ok(Some(Release { version: "9.0.0".into(), sums: String::new() })), &Install::AppImage("/x".into()));
        assert!(missing.available && missing.how == "download" && missing.why.is_some());
        // Not signed yet: nothing offered, and no error either.
        let unsigned = check_result(Ok(None), &Install::AppImage("/x".into()));
        assert!(!unsigned.available && unsigned.latest.is_none() && unsigned.error.is_none());
        assert!(check_result(Err("bad".into()), &Install::AppImage("/x".into())).error.is_some());
    }

    #[test]
    fn the_plist_is_read_as_tauri_writes_it() {
        let p = "<dict>\n\t<key>CFBundleExecutable</key>\n\t<string>freebank</string>\n\t<key>CFBundleIdentifier</key>\n\t<string>com.ecxfreebank.freebank</string>\n</dict>";
        assert_eq!(plist_string(p, "CFBundleExecutable"), Some("freebank"));
        assert_eq!(plist_string(p, "CFBundleIdentifier"), Some("com.ecxfreebank.freebank"));
        assert_eq!(plist_string(p, "CFBundleShortVersionString"), None);
    }

    /// Run `update` against a served release; the AppImage folder afterwards. `go_on`: the app is still here.
    async fn update_appimage(
        sums: String,
        sig: Vec<u8>,
        served: Vec<u8>,
        key: &str,
        go_on: impl Fn() -> Result<(), String> + Sync,
    ) -> (Result<String, Stop>, Vec<u8>, usize, Vec<String>) {
        let v = "9.0.0";
        let (base, asked) = serve(vec![
            ("/latest/SHA256SUMS".into(), sums.into_bytes()),
            (format!("/v{v}/SHA256SUMS.sig"), sig),
            (format!("/v{v}/FreeBank_{v}_amd64.AppImage"), served),
        ]);
        let dir = std::env::temp_dir().join(format!("fb-update-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("FreeBank_0.2.4_amd64.AppImage");
        std::fs::write(&image, b"old").unwrap();
        let p = Mutex::new(Progress::default());
        let r = update(&reqwest::Client::new(), &source(&base, key), &Install::AppImage(image.clone()), &p, "0.2.4", &go_on).await;
        let now = std::fs::read(&image).unwrap();
        let files = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        let asked = asked.lock().unwrap().clone();
        (r, now, files, asked)
    }

    #[tokio::test]
    async fn an_appimage_is_replaced_only_by_a_signed_matching_download() {
        let (key, public) = test_key();
        let new = b"new appimage".to_vec();
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return; // the AppImage is the Linux package
        }
        let sums = sums_for("9.0.0", &new, b"t");

        // Signed and matching: in place, executable, and no stray file left beside it.
        let (r, now, files, _) = update_appimage(sums.clone(), sign(&key, &sums), new.clone(), &public, || Ok(())).await;
        assert_eq!(r, Ok("9.0.0".into()));
        assert_eq!(now, new);
        assert_eq!(files, 1);

        // Another key's signature: refused before any download.
        let other = PrivateKey::from(Ed25519Keypair::from_seed(&[8; 32]));
        let (r, now, files, asked) = update_appimage(sums.clone(), sign(&other, &sums), new.clone(), &public, || Ok(())).await;
        assert!(r.unwrap_err().why.contains("signature"));
        assert_eq!((now.as_slice(), files), (&b"old"[..], 1));
        assert_eq!(asked, ["/latest/SHA256SUMS", "/v9.0.0/SHA256SUMS.sig"], "the package is never asked for");

        // Signed, but the download differs from its line: nothing changes.
        let (r, now, files, _) = update_appimage(sums.clone(), sign(&key, &sums), b"tampered".to_vec(), &public, || Ok(())).await;
        assert!(r.unwrap_err().why.contains("didn't match"));
        assert_eq!((now.as_slice(), files), (&b"old"[..], 1));

        // Obliterate ran meanwhile: the checked download isn't put in place.
        let removed = || Err("FreeBank has been removed from this computer.".to_string());
        let (r, now, files, _) = update_appimage(sums.clone(), sign(&key, &sums), new.clone(), &public, removed).await;
        assert!(r.unwrap_err().why.contains("removed"));
        assert_eq!((now.as_slice(), files), (&b"old"[..], 1));

        // Not signed yet: not offered. Its signature is looked for by its tag only.
        let (base, asked) = serve(vec![
            ("/latest/SHA256SUMS".into(), sums.clone().into_bytes()),
            ("/latest/SHA256SUMS.sig".into(), sign(&key, &sums)),
        ]);
        assert_eq!(latest(&reqwest::Client::new(), &source(&base, &public)).await, Ok(None));
        assert_eq!(*asked.lock().unwrap(), ["/latest/SHA256SUMS", "/v9.0.0/SHA256SUMS.sig"]);

        // A checksums file far too big is never read whole.
        let (base, _) = serve(vec![
            ("/latest/SHA256SUMS".into(), vec![b'0'; 100 * 1024]),
            ("/v9.0.0/SHA256SUMS.sig".into(), sign(&key, &sums)),
        ]);
        assert!(latest(&reqwest::Client::new(), &source(&base, &public)).await.unwrap_err().contains("far bigger"));
    }

    #[tokio::test]
    async fn an_older_or_same_release_is_never_installed() {
        let (key, public) = test_key();
        let sums = sums_for("0.2.4", b"a", b"t");
        let (base, asked) = serve(vec![
            ("/latest/SHA256SUMS".into(), sums.clone().into_bytes()),
            ("/v0.2.4/SHA256SUMS.sig".into(), sign(&key, &sums)),
        ]);
        let p = Mutex::new(Progress::default());
        let r = update(&reqwest::Client::new(), &source(&base, &public), &Install::AppImage("/nonexistent/x".into()), &p, "0.2.4", &|| Ok(()))
            .await;
        assert!(r.unwrap_err().why.contains("already the newest"));
        assert_eq!(*asked.lock().unwrap(), ["/latest/SHA256SUMS", "/v0.2.4/SHA256SUMS.sig"]);
    }

    /// While GitHub's latest moved from 0.2.5 to 0.2.6, its SHA256SUMS redirect stayed on 0.2.5 for minutes and its
    /// SHA256SUMS.sig redirect already went to 0.2.6. The signature is taken by the tag the checksums name, so that is
    /// 0.2.5, signed: no error, and nothing newer offered until the checksums move too.
    #[tokio::test]
    async fn a_stale_latest_checksums_file_is_its_own_release_signed_not_an_error() {
        let (key, public) = test_key();
        let http = reqwest::Client::new();
        let (old, new) = (sums_for("0.2.5", b"a5", b"t5"), sums_for("0.2.6", b"a6", b"t6"));
        let by_tag = |v: &str, sums: &str| vec![(format!("/v{v}/SHA256SUMS"), sums.as_bytes().to_vec()), (format!("/v{v}/SHA256SUMS.sig"), sign(&key, sums))];
        let mut files = vec![("/latest/SHA256SUMS".to_string(), old.clone().into_bytes()), ("/latest/SHA256SUMS.sig".to_string(), sign(&key, &new))];
        files.extend(by_tag("0.2.5", &old));
        files.extend(by_tag("0.2.6", &new));
        let (base, asked) = serve(files.clone());
        let found = latest(&http, &source(&base, &public)).await;
        assert_eq!(found, Ok(Some(Release { version: "0.2.5".into(), sums: old.clone() })));
        assert_eq!(*asked.lock().unwrap(), ["/latest/SHA256SUMS", "/v0.2.5/SHA256SUMS.sig"], "never latest's signature");
        let c = check_result(found, &Install::AppImage("/x".into()));
        assert_eq!((c.latest.as_deref(), c.error.as_deref()), (Some("0.2.5"), None));
        assert_eq!(c.available, newer("0.2.5", VERSION));

        // Once the checksums redirect moves too: 0.2.6, signed.
        files[0].1 = new.clone().into_bytes();
        let (base, asked) = serve(files);
        assert_eq!(latest(&http, &source(&base, &public)).await, Ok(Some(Release { version: "0.2.6".into(), sums: new.clone() })));
        assert_eq!(*asked.lock().unwrap(), ["/latest/SHA256SUMS", "/v0.2.6/SHA256SUMS.sig"]);

        // The tag's signature is still checked: one that isn't the checksums' is refused as before.
        let (base, _) = serve(vec![("/latest/SHA256SUMS".into(), old.clone().into_bytes()), ("/v0.2.5/SHA256SUMS.sig".into(), sign(&key, &new))]);
        assert_eq!(
            latest(&http, &source(&base, &public)).await,
            Err("The latest release's signature didn't check out (the signature doesn't match the checksums), so it isn't offered.".into())
        );

        // A version that isn't three runs of digits never makes an address: no FreeBank packages, nothing more asked.
        let odd = format!("{}  FreeBank_0.2.5%2F..%2Fx_amd64.AppImage\n{}  FreeBank_..%2F1.2.3_amd64.AppImage\n", sha(b"a"), sha(b"b"));
        let (base, asked) = serve(vec![("/latest/SHA256SUMS".into(), odd.into_bytes())]);
        assert_eq!(latest(&http, &source(&base, &public)).await, Err("The latest release lists no FreeBank packages.".into()));
        assert_eq!(*asked.lock().unwrap(), ["/latest/SHA256SUMS"]);
    }

    /// A gzipped tar of a FreeBank.app with this Info.plist (needing macOS 14.0).
    fn bundle_tarball(id: &str, version: &str) -> Vec<u8> {
        let plist = format!(
            "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>CFBundleExecutable</key>\n\t<string>freebank</string>\n\t<key>CFBundleIdentifier</key>\n\t<string>{id}</string>\n\t<key>CFBundleShortVersionString</key>\n\t<string>{version}</string>\n\t<key>LSMinimumSystemVersion</key>\n\t<string>14.0</string>\n</dict>\n</plist>\n"
        );
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (path, body, mode) in [
            ("FreeBank.app/Contents/Info.plist", plist.as_bytes(), 0o644),
            // Set-id and group-writable in the archive: unpacked without either.
            ("FreeBank.app/Contents/MacOS/freebank", &b"new program"[..], 0o4775),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(mode);
            h.set_cksum();
            b.append_data(&mut h, path, body).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn a_mac_bundle_is_swapped_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("fb-swap-{}", std::process::id()));
        let bundle = dir.join("FreeBank.app");
        let reset = || {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
            std::fs::write(bundle.join("Contents/MacOS/freebank"), b"old program").unwrap();
        };
        let left = || std::fs::read_dir(&dir).unwrap().count();
        let archive = std::env::temp_dir().join(format!("fb-swap-{}.tar.gz", std::process::id()));
        let open = || std::fs::File::open(&archive).unwrap();

        reset();
        std::fs::write(&archive, bundle_tarball("com.ecxfreebank.freebank", "9.0.0")).unwrap();
        assert_eq!(swap_bundle(open(), &bundle, "9.0.0", Some((15, 1, 0))), Ok(()));
        assert_eq!(std::fs::read(bundle.join("Contents/MacOS/freebank")).unwrap(), b"new program");
        assert_eq!(left(), 1, "the old bundle and the unpacked copy are gone");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(bundle.join("Contents/MacOS/freebank")).unwrap().permissions().mode();
            assert_eq!(mode & 0o7777, 0o755, "executable; no set-id bit, nothing group-writable");
        }

        // Another app, another version than the signed checksums named, or one this Mac's macOS is too old for:
        // the old bundle stays, untouched.
        for (id, v, os, why) in [
            ("com.example.other", "9.0.0", None, "doesn't look right"),
            ("com.ecxfreebank.freebank", "9.0.1", None, "doesn't look right"),
            ("com.ecxfreebank.freebank", "9.0.0", Some((13, 6, 1)), "needs macOS 14.0"),
        ] {
            reset();
            std::fs::write(&archive, bundle_tarball(id, v)).unwrap();
            assert!(swap_bundle(open(), &bundle, "9.0.0", os).unwrap_err().contains(why), "{id} {v} {os:?}");
            assert_eq!(std::fs::read(bundle.join("Contents/MacOS/freebank")).unwrap(), b"old program");
            assert_eq!(left(), 1);
        }

        // Where the disk can't exchange in one step: two renames, with the same result.
        reset();
        let new = dir.join("new.app");
        std::fs::create_dir_all(new.join("Contents/MacOS")).unwrap();
        std::fs::write(new.join("Contents/MacOS/freebank"), b"new program").unwrap();
        exchange(&new, &bundle, false).unwrap();
        assert_eq!(std::fs::read(bundle.join("Contents/MacOS/freebank")).unwrap(), b"new program");
        assert_eq!(std::fs::read(new.join("Contents/MacOS/freebank")).unwrap(), b"old program");
        assert_eq!(left(), 2, "no hidden copy left beside them");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_file(&archive).unwrap();
    }

    #[tokio::test]
    async fn a_mac_bundle_updates_from_the_downloaded_file() {
        // The whole Mac path through update(): the tarball is unpacked from the very handle it was downloaded into.
        // (Served under this system's package name, so it runs on Linux too.)
        let (key, public) = test_key();
        let v = "9.0.0";
        let tarball = bundle_tarball("com.ecxfreebank.freebank", v);
        let name = asset(v).expect("this system has an update package");
        let sums = format!("{}  {name}\n", sha(&tarball));
        let (base, asked) = serve(vec![
            ("/latest/SHA256SUMS".into(), sums.clone().into_bytes()),
            (format!("/v{v}/SHA256SUMS.sig"), sign(&key, &sums)),
            (format!("/v{v}/{name}"), tarball),
        ]);
        let dir = std::env::temp_dir().join(format!("fb-bundle-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = dir.join("FreeBank.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        std::fs::write(bundle.join("Contents/MacOS/freebank"), b"old program").unwrap();
        let p = Mutex::new(Progress::default());
        let r = update(&reqwest::Client::new(), &source(&base, &public), &Install::Bundle(bundle.clone()), &p, "0.2.4", &|| Ok(()))
            .await;
        assert_eq!(r, Ok(v.to_string()));
        assert_eq!(*asked.lock().unwrap(), ["/latest/SHA256SUMS".to_string(), format!("/v{v}/SHA256SUMS.sig"), format!("/v{v}/{name}")]);
        assert_eq!(std::fs::read(bundle.join("Contents/MacOS/freebank")).unwrap(), b"new program");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the download, the unpacking folder and the old bundle are gone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The node busy at the last step, nothing newer after all, or the package not there: passing, so an automatic
    /// round tries again at the next one. A download that doesn't match its signed line is the release's own: that
    /// version isn't tried again by itself.
    #[tokio::test]
    async fn only_the_releases_own_failures_keep_automatic_rounds_off_that_version() {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return; // the AppImage is the Linux package
        }
        let (key, public) = test_key();
        let new = b"new appimage".to_vec();
        let sums = sums_for("9.0.0", &new, b"t");
        let d = auto_dir("after-round");
        let busy = || Err("Please wait: The FreeBank node is being updated.".to_string());
        let (r, now, _, _) = update_appimage(sums.clone(), sign(&key, &sums), new.clone(), &public, busy).await;
        assert_eq!(r, Err(Stop { why: "Please wait: The FreeBank node is being updated.".into(), release: false }));
        assert_eq!(now, b"old");
        assert_eq!(after_round(&d, "9.0.0", r), None);
        assert_eq!(auto_failed(&d), None, "the next round tries again");

        let p = Mutex::new(Progress::default());
        let image = Install::AppImage(d.join("FreeBank_0.2.4_amd64.AppImage"));
        let same = sums_for("0.2.4", b"a", b"t");
        let (base, _) = serve(vec![("/latest/SHA256SUMS".into(), same.clone().into_bytes()), ("/v0.2.4/SHA256SUMS.sig".into(), sign(&key, &same))]);
        let r = update(&reqwest::Client::new(), &source(&base, &public), &image, &p, "0.2.4", &|| Ok(())).await;
        assert!(r.as_ref().is_err_and(|e| e.why.contains("already the newest") && !e.release), "{r:?}");
        assert_eq!(after_round(&d, "9.0.0", r), None);
        assert_eq!(auto_failed(&d), None);

        let (base, _) = serve(vec![("/latest/SHA256SUMS".into(), sums.clone().into_bytes()), ("/v9.0.0/SHA256SUMS.sig".into(), sign(&key, &sums))]);
        let r = update(&reqwest::Client::new(), &source(&base, &public), &image, &p, "0.2.4", &|| Ok(())).await;
        assert!(r.as_ref().is_err_and(|e| e.why.starts_with("Download failed: ") && !e.release), "{r:?}");
        assert_eq!(after_round(&d, "9.0.0", r), None);
        assert_eq!(auto_failed(&d), None);

        let (r, _, _, _) = update_appimage(sums.clone(), sign(&key, &sums), b"tampered".to_vec(), &public, || Ok(())).await;
        assert!(r.as_ref().is_err_and(|e| e.why.contains("didn't match") && e.release), "{r:?}");
        assert_eq!(after_round(&d, "9.0.0", r), None);
        assert_eq!(auto_failed(&d).map(|f| f.version).as_deref(), Some("9.0.0"));

        // Put in place: recorded, and the failure forgotten.
        let (r, _, _, _) = update_appimage(sums.clone(), sign(&key, &sums), new.clone(), &public, || Ok(())).await;
        assert_eq!(after_round(&d, "9.0.0", r).as_deref(), Some("9.0.0"));
        assert_eq!(auto_failed(&d), None);
        assert_eq!(std::fs::read_to_string(d.join(UPDATED_TO)).unwrap(), "9.0.0");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A server whose first `errors` answers are 504s, then `pieces`, `gap` apart, declaring `declared` bytes (None:
    /// what it sends) and then quiet for `quiet` before it closes; and how many requests it had.
    fn flaky(errors: usize, pieces: Vec<Vec<u8>>, gap: Duration, declared: Option<usize>, quiet: Duration) -> (String, Arc<Mutex<usize>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let n = {
                    let mut c = count.lock().unwrap();
                    *c += 1;
                    *c
                };
                let mut s = stream;
                if n <= errors {
                    let _ = write!(s, "HTTP/1.1 504 Gateway Time-out\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let len = declared.unwrap_or(pieces.iter().map(Vec::len).sum());
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
                for p in &pieces {
                    std::thread::sleep(gap);
                    let _ = s.write_all(p).and_then(|_| s.flush());
                }
                std::thread::sleep(quiet);
            }
        });
        (base, asked)
    }

    /// GitHub's servers answer release files with a server error on and off: the package is asked for again, as the
    /// node's files are, and on a slow link its download goes on for as long as bytes keep coming.
    #[tokio::test]
    async fn the_package_is_asked_for_again_after_a_server_error_and_a_slow_download_goes_on() {
        let pieces: Vec<Vec<u8>> = (0..5u8).map(|i| vec![b'a' + i; 100]).collect();
        let (base, asked) = flaky(1, pieces.clone(), Duration::from_millis(400), None, Duration::ZERO);
        let d = auto_dir("flaky");
        let mut f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(d.join("package")).unwrap();
        let mut seen = 0;
        let got = download_to(&reqwest::Client::new(), &format!("{base}/v9.0.0/FreeBank_9.0.0_amd64.AppImage"), &mut f, Duration::from_secs(1), |n, _| seen = n).await;
        assert_eq!(got, Ok(sha(&pieces.concat())));
        assert_eq!((*asked.lock().unwrap(), seen), (2, 500), "one server error, then 2 s of pieces at most 0.4 s apart");
        // Bytes stop coming: given up once none has come for the stall limit, and passing for an automatic round.
        let (base, _) = flaky(0, vec![vec![b'x'; 100]], Duration::ZERO, Some(1000), Duration::from_secs(4));
        let started = std::time::Instant::now();
        let got = download_to(&reqwest::Client::new(), &format!("{base}/v9.0.0/y"), &mut f, Duration::from_secs(1), |_, _| {}).await;
        assert_eq!(got, Err(Stop { why: "Download interrupted: the server sent nothing for 2 minutes. Try again.".into(), release: false }));
        assert!(started.elapsed() < Duration::from_secs(3), "given up after the stall limit");
        // A 4xx answer stands: not asked again, and passing for an automatic round.
        let (base, asked) = serve(vec![]);
        let got = download_to(&reqwest::Client::new(), &format!("{base}/v9.0.0/x"), &mut f, Duration::from_secs(1), |_, _| {}).await;
        assert!(got.as_ref().is_err_and(|e| e.why.starts_with("Download failed: ") && !e.release), "{got:?}");
        assert_eq!(asked.lock().unwrap().len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// One answer with no Content-Length: the body runs until the connection closes.
    fn serve_unsized(body: Vec<u8>) -> String {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let mut s = stream;
                let _ = write!(s, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(&body);
            }
        });
        base
    }

    #[tokio::test]
    async fn small_files_are_capped_even_without_a_length() {
        let http = reqwest::Client::new();
        let big = serve_unsized(vec![b'0'; 100 * 1024]);
        assert!(install::download_bytes(&http, &format!("{big}/SHA256SUMS")).await.unwrap_err().contains("far bigger"));
        let small = serve_unsized(b"abc  FreeBank_9.0.0_amd64.AppImage\n".to_vec());
        assert_eq!(
            install::download_bytes(&http, &format!("{small}/SHA256SUMS")).await,
            Ok(Some(b"abc  FreeBank_9.0.0_amd64.AppImage\n".to_vec()))
        );
    }

    #[test]
    fn the_test_server_must_be_on_this_computer() {
        assert!(loopback("http://127.0.0.1:8765"));
        assert!(loopback("http://[::1]:8765"));
        for far in [
            "https://127.0.0.1:8765",
            "http://10.0.0.1:8765",
            "http://example.com",
            "http://localhost:8765",
            "http://u@127.0.0.1:8765",
            "http://127.0.0.1:8765/x",
            "http://127.0.0.1:8765/?a",
            "not a url",
        ] {
            assert!(!loopback(far), "{far}");
        }
    }

    #[test]
    fn leftovers_go_only_by_name_and_age() {
        let dir = std::env::temp_dir().join(format!("fb-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".freebank-old-0123456789abcdef.app/Contents")).unwrap();
        std::fs::write(dir.join(".freebank-update-0123456789abcdef"), b"half a download").unwrap();
        std::fs::write(dir.join(".freebank-update-0011223344556677.deb"), b"a .deb never installed").unwrap();
        std::fs::write(dir.join(".freebank-update-xyz"), b"not ours").unwrap();
        std::fs::write(dir.join(".freebank-update-xyz.deb"), b"not ours either").unwrap();
        std::fs::write(dir.join("FreeBank_0.2.4_amd64.AppImage"), b"the app").unwrap();
        let outside = dir.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"k").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, dir.join(".freebank-update-fedcba9876543210")).unwrap();
        // Too young: nothing goes.
        sweep(&dir, Duration::from_secs(3600));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), if cfg!(unix) { 8 } else { 7 });
        sweep(&dir, Duration::ZERO);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        let mut want = vec![".freebank-update-xyz", ".freebank-update-xyz.deb", "FreeBank_0.2.4_amd64.AppImage", "outside"];
        if cfg!(unix) {
            want.insert(0, ".freebank-update-fedcba9876543210");
        }
        assert_eq!(left, want, "only the three leftovers went; never through a link");
        assert!(outside.join("keep").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
