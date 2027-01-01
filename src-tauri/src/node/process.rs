//! Running freebankd as this app's child: start, stop (RPC `stop`, then SIGTERM), and the
//! progress/status reads the screens poll. A node the app didn't start is only read, never stopped.
//! A node the app started before it last closed, recognised again at launch (background.rs), is
//! managed like its own child.

use super::background::{self, PidFile};
use super::{conf_tag, detect, install, lock, pin_hash, pin_height, restart, NodeManager};
use serde::Serialize;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Start freebankd with the settings on file. Errors are written for the screen. With "Keep
/// FreeBank's node running after I close the app" on, the node starts in its own session, so it
/// outlives the app; otherwise (on Linux) the kernel stops it if the app dies.
pub async fn start(mgr: &NodeManager) -> Result<(), String> {
    freebank_on()?;
    read_release_first(mgr).await?;
    let unclean = stopped_uncleanly(Path::new(&mgr.settings.lock().await.datadir));
    ensure_stack(mgr).await?;
    if unclean {
        wait_after_unclean(mgr).await?;
    }
    start_opts(mgr, false).await
}

/// How long a start after an unclean stop waits for the eCash node to catch up (`stack::wait_caught_up`).
const UNCLEAN_WAIT_SECS: u64 = 600;

/// freebankd removes its pid file as it shuts down cleanly: one left behind while no process holds the data folder's
/// lock means it stopped uncleanly (a power cut, a crash), so its next start replays its last blocks. (Not the pid
/// itself: after a reboot that number may be another program's.)
pub(crate) fn stopped_uncleanly(datadir: &Path) -> bool {
    datadir.join("freebankd.pid").is_file() && lock::in_use(datadir, &[]).is_none()
}

/// How long the first start in a run of the app waits for the newest release's read (`read_release_first`).
const FIRST_READ_SECS: u64 = 20;

/// What the screens say meanwhile.
const READING_RELEASE: &str = "Checking FreeBank's newest release first, in case the test network moved to a new chain…";

/// Easynet (v0.7.33): the first start in a run of the app reads the newest release first, for up to `FIRST_READ_SECS`.
/// A chain that moved while the app was closed is then known before anything starts: an older node is refused
/// (`below_min`) and setup offers its update. Before, the old node ran on the old chain for about a minute, until the
/// background read offered the move. A read that fails or runs long (offline, GitHub slow) lets the start go on with
/// the chain as kept. Anything else asked of the node meanwhile (`busy`) ends the wait, and this start with it.
async fn read_release_first(mgr: &NodeManager) -> Result<(), String> {
    if !crate::network::reads_chain_file(crate::network::current()) || mgr.release_read_first.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    if mgr.settings.lock().await.installed_tag.is_none() {
        return Ok(());
    }
    *mgr.l1_wait.lock().unwrap() = Some(READING_RELEASE.into());
    let read = tokio::time::timeout(Duration::from_secs(FIRST_READ_SECS), mgr.latest_release(false));
    let r = tokio::select! {
        r = read => {
            if r.is_err() {
                crate::activity::note("node: the newest release's read ran long; starting with the chain as kept");
            }
            Ok(())
        }
        _ = mgr.l1_wait_end.notified() => Err("The FreeBank node didn't start: something else was asked of it while it waited.".to_string()),
    };
    *mgr.l1_wait.lock().unwrap() = None;
    r
}

/// What the screens say while a start waits (`NodeManager::l1_wait`).
const WAITING_FOR_L1: &str =
    "The FreeBank node stopped uncleanly last time (a power cut?), so it waits for its eCash node to catch up before it starts…";

/// After an unclean stop the node replays its last blocks against the eCash view as it starts, and a view still behind
/// marks good blocks invalid (2026-10-25). So it waits for the app's own eCash node to catch up first, up to
/// UNCLEAN_WAIT_SECS; past that it starts anyway, and `recheck` checks such a block again later (v0.6.8). The screens
/// show the wait, and anything else asked of the node meanwhile (Stop, a network switch, an update: `busy`) ends it,
/// and this start with it.
async fn wait_after_unclean(mgr: &NodeManager) -> Result<(), String> {
    crate::activity::note("node: it stopped uncleanly last time; its start waits for the eCash node to catch up");
    *mgr.l1_wait.lock().unwrap() = Some(WAITING_FOR_L1.into());
    // The wait has its own limit; this one holds whatever it waits on (ux's 11-29 walk: a start screen on "Warming up"
    // for 17 minutes after an unclean stop and a failed update, not seen again on a clean setup).
    let wait = tokio::time::timeout(Duration::from_secs(UNCLEAN_WAIT_SECS + 60), crate::stack::wait_caught_up(mgr, UNCLEAN_WAIT_SECS));
    let r = tokio::select! {
        caught_up = wait => {
            if !caught_up.unwrap_or(false) {
                crate::activity::note("node: the eCash node hasn't caught up; starting anyway (a block marked invalid meanwhile is checked again later)");
            }
            Ok(())
        }
        _ = mgr.l1_wait_end.notified() => Err("The FreeBank node didn't start: something else was asked of it while it waited.".to_string()),
    };
    *mgr.l1_wait.lock().unwrap() = None;
    r
}

/// The app's own eCash node and enforcer first, when it runs them (v0.5.0): the FreeBank node needs both. Before the
/// node's lock is taken, so the Node tab isn't held while the eCash node comes up.
pub async fn ensure_stack(mgr: &NodeManager) -> Result<(), String> {
    let s = mgr.settings.lock().await.clone();
    if s.stack.as_ref().is_some_and(|st| st.in_use(&s)) {
        crate::stack::start(mgr).await?;
    }
    Ok(())
}

/// No -reindex start pending.
pub const REINDEX_IDLE: u8 = 0;
/// The app started the node with -reindex and it hasn't answered yet.
pub const REINDEX_RUNNING: u8 = 1;
/// That start failed too: say so, and wait for the user's next Start.
pub const REINDEX_GAVE_UP: u8 = 2;

/// freebankd stops with "Restart with -reindex" when its data folder needs rebuilding: one an older release wrote
/// in another record format (v0.2.18 moved to format 3, a consensus change: "every node must upgrade and restart
/// once with -reindex"), or one an unclean stop left out of step. Do that once, by ourselves: it rebuilds the
/// node's indexes from the blocks it already has; the wallet stays as it is. If that start fails too, say so, and
/// wait for the user's next Start.
pub(crate) fn needs_reindex(why: &str) -> bool {
    why.contains("Restart with -reindex")
}

async fn reap_or_reindex(mgr: &NodeManager, datadir: &Path) -> (bool, Option<String>) {
    let (running, exited) = reap(mgr, datadir).await;
    if running {
        return (running, exited);
    }
    match mgr.reindex.load(Ordering::SeqCst) {
        REINDEX_RUNNING => {
            mgr.reindex.store(REINDEX_GAVE_UP, Ordering::SeqCst);
            return (running, exited);
        }
        REINDEX_GAVE_UP => return (running, exited),
        _ => {}
    }
    if !exited.as_deref().is_some_and(needs_reindex) {
        return (running, exited);
    }
    // Only a folder that is FreeBank's is rebuilt: -reindex wipes the block index and chainstate it finds there.
    if !detect::reindex_ok(datadir) {
        crate::activity::note("node: asked for -reindex in a folder that isn't FreeBank's; not restarted");
        return (running, exited);
    }
    // Never in the middle of something else (a stop, an update, Remove FreeBank): that one decides.
    let Ok(_busy) = mgr.busy("Starting FreeBank to rebuild its data…") else {
        return (running, exited);
    };
    crate::activity::note("node: asked for -reindex; starting it once with -reindex");
    match start_opts(mgr, true).await {
        Ok(()) => (true, None),
        Err(e) => {
            mgr.reindex.store(REINDEX_GAVE_UP, Ordering::SeqCst);
            let msg = format!("{} Starting it with -reindex failed: {}", exited.unwrap_or_default(), e);
            *mgr.last_exit.lock().unwrap() = Some(msg.clone());
            (false, Some(msg))
        }
    }
}

/// A `-reindex` start ends when freebankd logs "Reindexing finished" (init.cpp, ThreadImport): its RPC answers long
/// before, while it is still replaying the blocks. Settled only for our own running node, so an answer from
/// another node on our port never clears a give-up.
fn settle_reindex(mgr: &NodeManager, datadir: &Path, ours_up: bool) {
    if ours_up && mgr.reindex.load(Ordering::SeqCst) == REINDEX_RUNNING && reindex_finished(mgr, datadir) {
        mgr.reindex.store(REINDEX_IDLE, Ordering::SeqCst);
        crate::activity::note("node: rebuilt its data");
    }
}

/// Where the node's two logs ended when the app last started it.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogMark {
    pub debug_log: u64,
    pub out: u64,
    /// How far reindex_finished has read debug.log.
    pub scanned: u64,
}

fn file_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Bytes of a file from `from` (capped to its last `max`), or None if it is shorter than `from` (rewritten since).
pub(crate) fn read_since(p: &Path, from: u64, max: u64) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    if len < from {
        return None;
    }
    f.seek(SeekFrom::Start(from.max(len.saturating_sub(max)))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn reindex_finished(mgr: &NodeManager, datadir: &Path) -> bool {
    let mut mark = mgr.log_mark.lock().unwrap();
    let Some(m) = mark.as_mut() else { return false };
    let Ok(mut f) = std::fs::File::open(datadir.join("debug.log")) else { return false };
    let len = f.metadata().map(|x| x.len()).unwrap_or(0);
    if len < m.scanned.max(m.debug_log) {
        // freebankd shrank its log as it started: read it again from the top.
        m.debug_log = 0;
        m.scanned = 0;
    }
    let from = m.scanned.max(m.debug_log);
    // In steps of 4 MiB at most; the next read starts 64 bytes back, so a line split between two reads is seen whole.
    let until = len.min(from + (4 << 20));
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_err() || f.take(until - from).read_to_end(&mut buf).is_err() {
        return false;
    }
    m.scanned = until.saturating_sub(64).max(from);
    String::from_utf8_lossy(&buf).contains("Reindexing finished")
}

/// Why our node stopped, from what this run wrote: debug.log's error, else the last line it printed (where a
/// program the system refuses to run says why, e.g. "built for macOS 15.0 which is newer than running OS").
fn exit_reason(mgr: &NodeManager, datadir: &Path) -> Option<String> {
    let mark = *mgr.log_mark.lock().unwrap();
    let Some(m) = mark else { return last_log_line(datadir) };
    if let Some(why) = read_since(&datadir.join("debug.log"), m.debug_log, 16384).and_then(|t| log_line_in(&t)) {
        return Some(why);
    }
    let out = read_since(&mgr.app_dir.join("logs").join("freebankd.out"), m.out, 4096)?;
    out.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(400).collect())
}

/// v0.7.5: on a network where FreeBank isn't open (eCash's mainnet for now) no FreeBank node starts.
pub fn freebank_on() -> Result<(), String> {
    if crate::network::current().freebank_on {
        Ok(())
    } else {
        // Legal (11-09): never "starts with a later release", which reads as a promise.
        Err(format!("FreeBank isn't open on {}'s mainnet yet: only the eCash wallet works there.", crate::network::current().l1))
    }
}

async fn start_opts(mgr: &NodeManager, reindex: bool) -> Result<(), String> {
    freebank_on()?;
    mgr.still_here()?;
    restart::load_moved(Path::new(&mgr.settings.lock().await.datadir));
    // The node this app left running when it last closed is the one to use, if it still runs.
    background::adopt_now(mgr).await;
    let mut child = mgr.child.lock().await;
    if let Some(c) = child.as_mut() {
        if c.try_wait().ok().flatten().is_none() {
            return Ok(());
        }
    }
    if background::adopted_running(mgr) {
        return Ok(());
    }
    // A new start: why an earlier node stopped no longer applies. Cleared before the checks below,
    // so a start that fails here isn't reported as that old exit. (Only `reap` sets it, under the
    // child lock held here.)
    *mgr.last_exit.lock().unwrap() = None;
    // It starts on the addresses as saved now: a move of the eCash node before this is in them. Cleared before they
    // are read, so a move after that is kept for `stack::follow_move`.
    *mgr.moved_from.lock().unwrap() = None;
    let s = mgr.settings.lock().await.clone();
    // The data folder, before anything here or freebankd touches it: one chosen under Advanced since Setup checked it
    // may be another node's (detect::start_refusal). An empty one is FreeBank's once freebankd starts in it (below).
    if let Some(why) = detect::start_refusal(Path::new(&s.datadir)) {
        return Err(why);
    }
    let fresh = detect::check_datadir(Path::new(&s.datadir)).kind == "new";
    // Hosted copies whose owner deleted them (v0.2.8): their wallet files move aside while the node is down.
    crate::phone::hosted::sweep_removed(&mgr.app_dir, Path::new(&s.datadir));
    let tag = s.installed_tag.clone().ok_or("FreeBank isn't installed yet.")?;
    let bin = mgr.freebankd(&tag);
    if !bin.is_file() {
        return Err(format!("{} is missing; please install again.", bin.display()));
    }
    if !mgr.verified(&tag) {
        return Err(format!(
            "FreeBank {} on this computer was installed before the app checked release signatures, so it \
             wasn't started. Download it again on the Node tab, or install again.",
            tag
        ));
    }
    // A release older than the network's chain (easynet's new chain needs v1.1.0): it would start an empty old chain.
    if crate::network::below_min(crate::network::current(), &tag) {
        return Err(crate::network::too_old(crate::network::current(), &tag));
    }
    // Another node in this folder, on whatever port: freebankd would refuse to start beside it.
    if let Some(u) = lock::in_use(Path::new(&s.datadir), &[]) {
        return Err(format!("{} Stop it first, or choose another data folder under Advanced.", u.say()));
    }
    if detect::port_busy(s.rpc_port) {
        return Err(format!(
            "Something is already using port {}. If it is another FreeBank node, stop it first, \
             or choose other ports under Advanced.",
            s.rpc_port
        ));
    }
    if detect::port_busy(s.p2p_port) {
        return Err(format!(
            "Something is already using port {}. Choose other ports under Advanced.",
            s.p2p_port
        ));
    }
    // The eCash chain started again (an easynet reset): the old chain's data moves aside first (restart.rs, v0.6.9).
    if let Some(away) = restart::settle_off_runtime(mgr, Path::new(&s.datadir)).await? {
        // Recorded, so Start over calls it "moved aside by FreeBank" and deletes it too.
        let mut now = mgr.settings.lock().await.clone();
        now.moved_aside.push(away);
        mgr.save_settings(now).await?;
    }
    restart::remember(Path::new(&s.datadir));
    if fresh {
        std::fs::create_dir_all(&s.datadir).map_err(|e| e.to_string())?;
        std::fs::write(Path::new(&s.datadir).join(super::DATADIR_MARK), b"").map_err(|e| e.to_string())?;
    }

    let logs = mgr.app_dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("freebankd.out"))
        .map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;

    let mut cmd = node_command(&bin);
    // Its own folder as working folder: not the app's, which in an AppImage is the AppImage's mount and would
    // keep it mounted as long as the node runs.
    if Path::new(&s.datadir).is_dir() {
        cmd.current_dir(&s.datadir);
    }
    let net = crate::network::current();
    cmd.args(crate::network::datadir_args(net, Path::new(&s.datadir)))
        .arg("-server=1")
        .arg("-mainchaintransport=enforcer")
        .arg(format!("-enforceraddr={}", s.enforcer))
        .arg(format!("-mainchainrest={}", s.rest))
        .arg(format!("-mainchainblockpin={}:{}", pin_height(), pin_hash()));
    if !net.l1_chain.is_empty() {
        cmd.arg(format!("-mainchainchain={}", net.l1_chain));
    }
    cmd
        // Always explicit, so an rpcport= line in freebank.conf can't hide the node from us.
        .arg(format!("-rpcport={}", s.rpc_port))
        .arg(format!("-port={}", s.p2p_port))
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err);
    if reindex {
        cmd.arg("-reindex");
    }
    let detach = s.keep_running;
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(move || {
            if detach {
                // Its own session: it outlives the app, and nothing sent to the app's terminal or
                // process group reaches it.
                libc::setsid();
            } else {
                // If the app dies without a clean exit, the kernel asks the node to shut down too.
                #[cfg(target_os = "linux")]
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            }
            // SIGTERM's default action, even if the app was started with it ignored (the app keeps such a signal
            // ignored, lib.rs; v0.4.10, check C6), so that SIGTERM still stops the node. Async-signal-safe.
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            Ok(())
        });
    }
    let debug_log = file_len(&Path::new(&s.datadir).join("debug.log"));
    let out_len = file_len(&logs.join("freebankd.out"));
    let c = cmd
        .spawn()
        .map_err(|e| format!("Couldn't start {}: {}", bin.display(), e))?;
    *mgr.log_mark.lock().unwrap() = Some(LogMark { debug_log, out: out_len, scanned: debug_log });
    mgr.detached.store(detach, Ordering::SeqCst);
    mgr.reindex.store(if reindex { REINDEX_RUNNING } else { REINDEX_IDLE }, Ordering::SeqCst);
    // So the next launch can recognise it, should it outlive the app (on purpose, or after a crash).
    if let Some(pid) = c.id() {
        let _ = background::write_pid(
            mgr,
            &PidFile {
                pid,
                datadir: s.datadir.clone(),
                rpc_port: s.rpc_port,
                tag,
                started: background::now(),
                detached: detach,
                left: None,
            },
        );
    }
    *child = Some(c);
    crate::activity::note(match (reindex, detach) {
        (true, _) => "node: started with -reindex",
        (false, true) => "node: started (keeps running when the app closes)",
        (false, false) => "node: started",
    });
    Ok(())
}

/// The node's command. Daemon mode on Linux: when FreeBank runs from its autostart entry, systemd keeps whatever it
/// starts in that entry's unit, which at logout gets SIGTERM and then SIGKILL after 5 seconds (and, before systemd
/// 250, is stopped as soon as FreeBank's background part exits). So there the node gets a scope of its own, with time to
/// shut down (`systemd-run --scope` runs it in place: the same process). Anywhere else, the node itself.
fn node_command(bin: &Path) -> tokio::process::Command {
    #[cfg(target_os = "linux")]
    {
        let autostart = std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|c| c.contains("autostart.service"));
        let systemd_run = Path::new("/usr/bin/systemd-run");
        if autostart && systemd_run.is_file() {
            let mut cmd = tokio::process::Command::new(systemd_run);
            cmd.args(["--user", "--scope", "--collect", "--quiet", "-p", "TimeoutStopSec=180", "--"]).arg(bin);
            return cmd;
        }
    }
    tokio::process::Command::new(bin)
}

/// Stop the node this app started: RPC `stop`, else SIGTERM (the RPC refuses during warm-up),
/// then wait for it to exit. Never SIGKILL: a hard kill risks the block index. A node recognised
/// from an earlier launch is stopped the same way (background::stop_adopted).
pub async fn stop(mgr: &NodeManager) -> Result<(), String> {
    crate::activity::note("node: stopping");
    let mut guard = mgr.child.lock().await;
    let Some(child) = guard.as_mut() else {
        drop(guard);
        return background::stop_adopted(mgr).await;
    };
    if child.try_wait().ok().flatten().is_some() {
        *guard = None;
        background::remove_pid(mgr);
        return Ok(());
    }
    let s = mgr.settings.lock().await.clone();
    let asked = detect::local_client(&mgr.http, &s)
        .call("stop", vec![])
        .await
        .is_ok();
    #[cfg(unix)]
    if !asked {
        if let Some(pid) = child.id() {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = asked;
    match tokio::time::timeout(Duration::from_secs(180), child.wait()).await {
        Ok(_) => {
            *guard = None;
            background::remove_pid(mgr);
            Ok(())
        }
        Err(_) => Err("FreeBank is still shutting down; give it a minute.".into()),
    }
}

/// The process ids of the node the app manages now (its child, or one recognised from an earlier
/// launch), for the lock checks: their locks are the app's own.
pub async fn managed_pids(mgr: &NodeManager) -> Vec<u32> {
    let mut pids = Vec::new();
    if let Some(c) = mgr.child.lock().await.as_mut() {
        if c.try_wait().ok().flatten().is_none() {
            pids.extend(c.id());
        }
    }
    if let Some(a) = mgr.adopted.lock().unwrap().as_ref() {
        pids.push(a.pid);
    }
    pids
}

/// Lines freebankd logs for every block that read like errors but aren't (v0.2.17,
/// validation.cpp:8886).
const LOG_NOISE: &[&str] = &["Failed to get latest withdrawal bundle from ldb"];

/// The last line of debug.log worth showing, without its timestamp: what the node is doing, for
/// the "warming up" screen, or once it has stopped, why. Skips freebankd's per-block noise. After
/// a stop ("Shutdown: In progress..." with no start since) it is the "Error: …" line before the
/// shutdown, or nothing for a clean stop.
pub(crate) fn last_log_line(datadir: &Path) -> Option<String> {
    log_line_in(&read_since(&datadir.join("debug.log"), 0, 8192)?)
}

/// last_log_line's choice within a piece of debug.log.
fn log_line_in(text: &str) -> Option<String> {
    // "2026-09-26 10:00:00 init message: Loading…" -> "Loading…"
    let msgs: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let b = line.as_bytes();
            let stamped = b.len() > 20 && b[4] == b'-' && b[10] == b' ' && b[13] == b':' && b[19] == b' ';
            let msg = if stamped { &line[20..] } else { line };
            msg.strip_prefix("init message: ").unwrap_or(msg)
        })
        .collect();
    let started = msgs.iter().rposition(|m| m.starts_with("FreeBank version v"));
    let stopped = msgs.iter().rposition(|m| m.starts_with("Shutdown: In progress"));
    match stopped {
        // A reason may be long ("… Restart with -reindex …" comes late in freebankd's). Most start with
        // "Error: "; the ones freebankd asks as a question in a GUI (v0.2.18's "on-disk records … are record
        // format 2 … Restart with -reindex") have an empty caption, so ": ".
        Some(s) if started.map_or(true, |b| s > b) => {
            let run = &msgs[started.map_or(0, |b| b + 1)..s];
            run.iter()
                .rev()
                .find_map(|m| m.strip_prefix(": ").or_else(|| m.starts_with("Error: ").then_some(*m)))
                .map(|m| m.chars().take(400).collect())
                .or_else(|| l1_behind(run))
        }
        _ => msgs
            .iter()
            .rev()
            .find(|m| !LOG_NOISE.iter().any(|n| m.contains(n)))
            .map(|m| m.chars().take(160).collect()),
    }
}

/// A node that stopped because its next block's eCash block isn't on this computer's eCash node yet (bmm-unknown at
/// start, which freebankd stops on). After the 12-02 power cut the eCash node had lost its last block and had no peers,
/// and the app said only "FreeBank stopped (exit status: 0)." (ux's FRICTION 88). The heights come from ConnectBlock's
/// "its L1 block … (height N) is above the L1's tip (height T)" when it wrote one.
fn l1_behind(run: &[&str]) -> Option<String> {
    run.iter().rev().find(|m| m.starts_with("Failed to connect best block (bmm-unknown"))?;
    let height_after = |m: &str, key: &str| -> Option<u64> {
        let rest = &m[m.find(key)? + key.len()..];
        rest[..rest.find(')')?].trim().parse().ok()
    };
    let heights = run.iter().rev().find(|m| m.contains("is above the L1's tip (height ")).and_then(|m| {
        // The first "(height " is the needed block's; -1 (not known) doesn't parse, and the plain sentence shows.
        Some((height_after(m, "(height ")?, height_after(m, "the L1's tip (height ")?))
    });
    Some(match heights {
        Some((need, tip)) if need > tip => format!(
            "Its next block needs eCash block {}, and your eCash node has only reached {}. Start again once your eCash \
             node has caught up.",
            detect::grouped(need),
            detect::grouped(tip)
        ),
        // No pointer to the Node tab: this shows on the start screen too, which has none (ux's walk of candidate 3).
        _ => "Its next block needs an eCash block your eCash node doesn't have yet. Start again once your eCash node has \
              caught up."
            .into(),
    })
}

/// The node this manager started (or recognised) still runs; Err with why once it has stopped (daemon mode's wake
/// watches a node it started this way).
pub async fn alive(mgr: &NodeManager) -> Result<(), String> {
    let datadir = PathBuf::from(mgr.settings.lock().await.datadir.clone());
    match reap(mgr, &datadir).await {
        (true, _) => Ok(()),
        (false, why) => Err(why.unwrap_or_else(|| "the FreeBank node isn't running".into())),
    }
}

/// If our child has exited, forget it and say why (once; later polls read `last_exit`). The same
/// for a node recognised from an earlier launch, which has gone once it lets go of its data folder.
async fn reap(mgr: &NodeManager, datadir: &Path) -> (bool, Option<String>) {
    let mut guard = mgr.child.lock().await;
    let Some(child) = guard.as_mut() else {
        drop(guard);
        if background::adopted_running(mgr) {
            return (true, None);
        }
        if background::forget_adopted(mgr) {
            let why = last_log_line(datadir).unwrap_or_default();
            let msg = format!("FreeBank stopped. {}", why).trim().to_string();
            crate::activity::note("node: stopped");
            *mgr.last_exit.lock().unwrap() = Some(msg.clone());
            return (false, Some(msg));
        }
        return (false, mgr.last_exit.lock().unwrap().clone());
    };
    match child.try_wait() {
        Ok(None) => (true, None),
        Ok(Some(status)) => {
            let why = exit_reason(mgr, datadir).unwrap_or_default();
            let msg = format!("FreeBank stopped ({}). {}", status, why).trim().to_string();
            crate::activity::note(&format!("node: stopped ({status})"));
            *guard = None;
            background::remove_pid(mgr);
            *mgr.last_exit.lock().unwrap() = Some(msg.clone());
            (false, Some(msg))
        }
        Err(e) => (true, Some(e.to_string())),
    }
}

#[derive(Debug, Serialize)]
pub struct NodeProgress {
    /// This app's freebankd process is alive.
    pub running: bool,
    pub exited: Option<String>,
    pub rpc: detect::Probe,
    pub explorer_tip: Option<u64>,
    pub peers: Option<u64>,
    pub log_line: Option<String>,
    /// The node is rebuilding its data with -reindex, once, for a new release.
    pub reindexing: bool,
    /// A start waiting for the eCash node after an unclean stop, in words (v0.7.11): the start screen says so in place of
    /// "Warming up".
    pub waiting: Option<String>,
}

pub async fn progress(mgr: &NodeManager) -> NodeProgress {
    let s = mgr.settings.lock().await.clone();
    let datadir = PathBuf::from(&s.datadir);
    background::adopt(mgr).await;
    let (running, exited) = reap_or_reindex(mgr, &datadir).await;
    let rpc = detect::probe(&mgr.http, &s).await;
    settle_reindex(mgr, &datadir, running && rpc.state == detect::RpcState::Up);
    // Only peers that finished the handshake (v0.7.6, alerts::handshaken).
    let peers = if rpc.state == detect::RpcState::Up {
        detect::local_client(&mgr.http, &s)
            .call("getpeerinfo", vec![])
            .await
            .ok()
            .map(|v| crate::alerts::handshaken(&v).len() as u64)
    } else {
        None
    };
    NodeProgress {
        running,
        exited,
        rpc,
        explorer_tip: mgr.explorer_tip().await,
        peers,
        log_line: last_log_line(&datadir),
        reindexing: running && mgr.reindex.load(Ordering::SeqCst) == REINDEX_RUNNING,
        waiting: mgr.l1_wait.lock().unwrap().clone(),
    }
}

#[derive(Debug, Serialize)]
pub struct Peer {
    pub addr: String,
    pub subver: String,
    pub inbound: bool,
    pub synced_blocks: Option<i64>,
}

/// What the Node tab shows. `state` says which of the fields are filled: the chain numbers and
/// peers only when "up"; `activity` when "busy" (stopping, restarting, updating).
#[derive(Debug, Serialize)]
pub struct NodeStatus {
    pub state: detect::RpcState,
    pub activity: Option<String>,
    pub message: String,
    /// The app started this node (now, or before it last closed) and manages it.
    pub managed: bool,
    /// The app has a freebankd it can start.
    pub installed: bool,
    /// The installed freebankd was put there before the app checked release signatures, so it
    /// won't be started until it is downloaded and checked again.
    pub unverified: bool,
    /// The node was started before the app last closed, and recognised again at this launch.
    pub adopted: bool,
    /// For such a node: since when it has run without the app (unix seconds; when the app closed
    /// and left it, or when it started if the app didn't close cleanly).
    pub background_since: Option<u64>,
    /// "Keep FreeBank's node running after I close the app" is on.
    pub keep_running: bool,
    /// The node the app manages will keep running when the app closes (the setting is on, and it
    /// can: see background::outlives_now).
    pub keeps_running: bool,
    pub exited: Option<String>,
    pub log_line: Option<String>,
    /// The node is rebuilding its data with -reindex, once, for a new release.
    pub reindexing: bool,
    pub version: String,
    pub blocks: u64,
    pub headers: u64,
    pub explorer_tip: Option<u64>,
    /// Its newest block's time (unix seconds).
    pub tip_time: Option<u64>,
    /// Whole hours without a new block, once that is two hours with nothing left to download (v0.7.6,
    /// alerts::quiet_hours): its network has paused, or it can't reach it. It isn't "In sync" then.
    pub quiet_hours: Option<u64>,
    pub l1_blocks: Option<u64>,
    /// Peers that finished the handshake (v0.7.6): a connection that never answered isn't one.
    pub peers: Vec<Peer>,
    pub tag: Option<String>,
    pub explorer: String,
    pub datadir: String,
    pub rest: String,
    pub enforcer: String,
    pub release: Option<String>,
    pub p2p_port: u16,
    /// False when freebank.conf says listen=0: no incoming peers.
    pub listens: bool,
    /// freebank.conf binds the peer port to this computer only.
    pub peers_local: bool,
    pub versions: Versions,
    /// The eCash node and enforcer are the app's own (v0.5.0, stack.rs): it starts and stops them.
    pub own_stack: bool,
    /// Blocks the node marked invalid while its eCash view was behind, checked again (v0.6.8, `recheck`), in words.
    pub rechecked: Option<String>,
    /// The eCash chain started again, and the old chain's data moved aside at this launch (v0.6.9, `restart`).
    pub restarted: Option<String>,
    /// The folder FreeBank last moved this data folder's contents aside into (Settings::moved_aside: setup, a reset
    /// or a restore), while it is still there. "Moved to …" passes in seconds during setup; the Node tab keeps saying
    /// where. A folder moved aside from another data folder (one tried under Advanced, say) isn't this one's.
    pub moved_aside: Option<String>,
}

/// "FreeBank app 0.1.0 · node v0.2.15 (843ccae)"
#[derive(Debug, Serialize, Clone, Default)]
pub struct Versions {
    pub app: String,
    pub node: Option<String>,
    pub commit: Option<String>,
}

/// Is the node this app started still running? That covers a node it started before it last
/// closed and has recognised again (background.rs).
pub async fn child_alive(mgr: &NodeManager) -> bool {
    background::adopt(mgr).await;
    {
        let mut guard = mgr.child.lock().await;
        if guard
            .as_mut()
            .map(|c| c.try_wait().ok().flatten().is_none())
            .unwrap_or(false)
        {
            return true;
        }
    }
    background::adopted_running(mgr)
}

/// The running node's version: the installed release's own `-version` when the app started it,
/// else the node's user agent ("/FreeBank:0.2.15/") and the commit from its debug.log.
fn node_versions(mgr: &NodeManager, managed: bool, release: Option<&str>, subver: &str, datadir: &Path) -> Versions {
    let mut v = Versions {
        app: super::APP_VERSION.to_string(),
        ..Default::default()
    };
    if managed {
        if let Some((ver, commit)) = release.and_then(|t| mgr.release_version(t)) {
            v.node = Some(ver);
            v.commit = commit;
            return v;
        }
    }
    let from_agent = subver
        .trim_matches('/')
        .split_once(':')
        .map(|(_, n)| format!("v{}", n.split('(').next().unwrap_or(n).trim()));
    let from_log = last_version_in_log(datadir);
    match (from_agent, from_log) {
        (Some(a), Some((l, c))) if a == l => {
            v.node = Some(a);
            v.commit = c;
        }
        (Some(a), _) => v.node = Some(a),
        (None, Some((l, c))) if !subver.is_empty() => {
            v.node = Some(l);
            v.commit = c;
        }
        _ => {}
    }
    v
}

/// The newest "FreeBank version v…" line in the last 2 MB of debug.log.
fn last_version_in_log(datadir: &Path) -> Option<(String, Option<String>)> {
    let mut f = std::fs::File::open(datadir.join("debug.log")).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(2 << 20))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .rev()
        .find(|l| l.contains("FreeBank version v"))
        .and_then(super::parse_version_line)
}

/// The last folder FreeBank moved aside, if it is still there (a reset's are deleted after a while, and Obliterate
/// removes them all): nothing once it has gone, never an older one in its place.
fn last_moved_aside(s: &super::Settings) -> Option<String> {
    let datadir = Path::new(&s.datadir);
    let real = datadir.canonicalize().ok();
    let from_here = |p: &Path| [Some(datadir), real.as_deref()].into_iter().flatten().any(|d| moved_from(d, p));
    s.moved_aside
        .iter()
        .rev()
        .find(|p| from_here(Path::new(p)))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .cloned()
}

/// `aside` is where FreeBank moves `datadir`'s contents: `<folder>.old-<time>` beside it (setup, a restore, a reset)
/// or `old-chain-<time>` inside it (a reset on a data folder that is a disk of its own).
fn moved_from(datadir: &Path, aside: &Path) -> bool {
    let (Some(name), Some(n)) = (datadir.file_name(), aside.file_name()) else { return false };
    let n = n.to_string_lossy();
    (aside.parent() == datadir.parent() && n.starts_with(&format!("{}.old-", name.to_string_lossy())))
        || (aside.parent() == Some(datadir) && n.starts_with("old-chain-"))
}

pub async fn status(mgr: &NodeManager) -> Result<NodeStatus, String> {
    let s = mgr.settings.lock().await.clone();
    let datadir = PathBuf::from(&s.datadir);
    let mut st = NodeStatus {
        state: detect::RpcState::Down,
        activity: None,
        message: String::new(),
        managed: false,
        installed: s
            .installed_tag
            .as_deref()
            .map(|t| mgr.freebankd(t).is_file())
            .unwrap_or(false),
        unverified: mgr.unverified(&s).is_some(),
        adopted: false,
        background_since: None,
        keep_running: s.keep_running,
        keeps_running: false,
        exited: None,
        log_line: None,
        reindexing: false,
        version: String::new(),
        blocks: 0,
        headers: 0,
        explorer_tip: None,
        tip_time: None,
        quiet_hours: None,
        l1_blocks: None,
        peers: Vec::new(),
        tag: conf_tag(&datadir),
        explorer: super::explorer().unwrap_or_default().to_string(),
        datadir: s.datadir.clone(),
        rest: s.rest.clone(),
        enforcer: s.enforcer.clone(),
        release: s.installed_tag.clone(),
        p2p_port: s.p2p_port,
        listens: std::fs::read_to_string(datadir.join("freebank.conf"))
            .map_or(true, |c| crate::security::parse_conf(&c).listen != Some(false)),
        peers_local: std::fs::read_to_string(datadir.join("freebank.conf"))
            .is_ok_and(|c| crate::security::parse_conf(&c).peers_local_only()),
        versions: Versions {
            app: super::APP_VERSION.to_string(),
            ..Default::default()
        },
        own_stack: s.stack.as_ref().is_some_and(|st| st.in_use(&s)),
        rechecked: mgr.recheck.lock().unwrap().said.clone(),
        restarted: mgr.restarted.lock().unwrap().clone(),
        moved_aside: last_moved_aside(&s),
    };
    // Mid-operation the node may not answer for a while; say what is happening instead. A start waiting for the eCash
    // node after an unclean stop says so too (v0.6.8).
    let activity = mgr.activity.lock().unwrap().clone().or_else(|| mgr.l1_wait.lock().unwrap().clone());
    if let Some(a) = activity {
        st.state = detect::RpcState::Busy;
        st.activity = Some(a);
        st.log_line = last_log_line(&datadir);
        return Ok(st);
    }
    background::adopt(mgr).await;
    let (managed, exited) = reap_or_reindex(mgr, &datadir).await;
    st.managed = managed;
    st.exited = exited;
    if managed {
        if let Some(a) = mgr.adopted.lock().unwrap().clone() {
            st.adopted = true;
            st.background_since = Some(a.left.unwrap_or(a.started));
        }
        st.keeps_running = s.keep_running && background::outlives_now(mgr);
    }
    let probe = detect::probe(&mgr.http, &s).await;
    // Our node is alive but hasn't opened its RPC port yet: it is starting, not stopped. The same
    // for a node another program runs in our folder (it holds the folder's lock).
    st.state = match probe.state {
        detect::RpcState::Down if managed => detect::RpcState::Warming,
        detect::RpcState::Down if lock::in_use(&datadir, &[]).is_some() => detect::RpcState::Warming,
        other => other,
    };
    st.message = probe.message;
    settle_reindex(mgr, &datadir, managed && probe.state == detect::RpcState::Up);
    st.reindexing = managed && mgr.reindex.load(Ordering::SeqCst) == REINDEX_RUNNING;
    // The eCash node's blocks, by its REST, whether or not FreeBank answers: a stopped FreeBank node doesn't mean the
    // eCash node isn't answering (What's running where). Read beside the explorer's tip, with the REST read's own
    // timeout: a local eCash node that is down refuses at once, and one that doesn't answer at all costs at most that
    // timeout, alongside the tip's.
    let (tip, l1) = tokio::join!(mgr.explorer_tip(), detect::l1_blocks(&mgr.http, &s.rest));
    st.explorer_tip = tip;
    st.l1_blocks = l1;
    if st.state != detect::RpcState::Up {
        st.log_line = last_log_line(&datadir);
        // Starting or stopped: the release the app runs is the one to name.
        if managed || (st.installed && st.state == detect::RpcState::Down) {
            st.versions = node_versions(mgr, true, s.installed_tag.as_deref(), "", &datadir);
        }
        return Ok(st);
    }

    let c = detect::local_client(&mgr.http, &s);
    let (net, chain, peers) = tokio::join!(
        c.call("getnetworkinfo", vec![]),
        c.call("getblockchaininfo", vec![]),
        c.call("getpeerinfo", vec![]),
    );
    let chain = chain?;
    st.peers = crate::alerts::handshaken(&peers?)
        .into_iter()
        .map(|p| Peer {
            addr: p["addr"].as_str().unwrap_or("").to_string(),
            subver: p["subver"].as_str().unwrap_or("").to_string(),
            inbound: p["inbound"].as_bool().unwrap_or(false),
            synced_blocks: p["synced_blocks"].as_i64(),
        })
        .collect();
    st.version = net
        .ok()
        .and_then(|n| n["subversion"].as_str().map(String::from))
        .unwrap_or_default();
    st.blocks = chain["blocks"].as_u64().unwrap_or(0);
    st.headers = chain["headers"].as_u64().unwrap_or(0);
    let header = match chain["bestblockhash"].as_str() {
        Some(h) => c.call("getblockheader", vec![serde_json::Value::String(h.to_string())]).await.ok(),
        None => None,
    };
    st.tip_time = crate::alerts::tip_time_of(&chain, header.as_ref());
    st.quiet_hours = crate::alerts::quiet_hours(st.blocks, st.headers, st.tip_time, crate::alerts::unix_now());
    st.versions = node_versions(mgr, managed, s.installed_tag.as_deref(), &st.version, &datadir);
    Ok(st)
}

/// Is a node the app didn't start answering on our port, or running in our data folder on another
/// port (it holds the folder's lock)?
pub(crate) async fn someone_elses_node(mgr: &NodeManager) -> bool {
    if child_alive(mgr).await {
        return false;
    }
    let s = mgr.settings.lock().await.clone();
    if lock::in_use(Path::new(&s.datadir), &[]).is_some() {
        return true;
    }
    detect::probe(&mgr.http, &s).await.state != detect::RpcState::Down
}

/// Change the name on your blocks: rewrite `coinbasetag=` and restart the node if the app runs it.
/// Returns "restarted", "external" (another program runs the node) or "saved" (not running).
pub async fn set_tag(mgr: &NodeManager, tag: &str) -> Result<&'static str, String> {
    mgr.still_here()?;
    install::validate_tag(tag)?;
    let s = mgr.settings.lock().await.clone();
    // The node claimed before the name is written: a restart refused (another operation holds the node) leaves the old
    // name on disk, so the node doesn't take the new one by itself at its next start.
    let running = child_alive(mgr).await;
    let busy = if running { Some(mgr.busy("Restarting FreeBank with the new name…")?) } else { None };
    install::write_conf(Path::new(&s.datadir), tag)?;
    if let Some(_busy) = busy {
        stop(mgr).await?;
        start(mgr).await?;
        return Ok("restarted");
    }
    if someone_elses_node(mgr).await {
        return Ok("external");
    }
    Ok("saved")
}

/// Stop the app's node, as its own step on the Node tab.
pub async fn stop_managed(mgr: &NodeManager) -> Result<(), String> {
    let _busy = mgr.busy("Stopping FreeBank…")?;
    stop(mgr).await
}

#[derive(Debug, Serialize)]
pub struct Removed {
    pub datadir: String,
    /// The wallets left in the data folder (usually one).
    pub wallets: Vec<String>,
}

/// "Remove FreeBank": stop the app's node and delete what the app downloaded (releases, grpcurl).
/// Only paths inside the app's own data folder are touched; the node's data folder and wallet stay.
pub async fn remove_programs(mgr: &NodeManager) -> Result<Removed, String> {
    remove_programs_with(mgr, |app_dir| crate::phone::login_item::set(app_dir, false)).await
}

/// `remove_programs`, with the step that turns off "Start when I log in" given, so that a test can see whether it ran.
async fn remove_programs_with(
    mgr: &NodeManager,
    login_off: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Removed, String> {
    mgr.still_here()?;
    // Claimed and stopped first: a refusal ("Please wait: …") or a node that won't stop leaves everything as it was.
    let _busy = mgr.busy("Removing FreeBank's programs…")?;
    stop(mgr).await?;
    // Nothing to start at login once the programs are gone.
    login_off(&mgr.app_dir)?;
    for name in ["releases", "tools", "tmp"] {
        super::remove_inside(&mgr.app_dir, &mgr.app_dir.join(name))?;
    }
    let mut s = mgr.settings.lock().await.clone();
    s.installed_tag = None;
    // Its card says FreeBank can be installed again whenever you like: setup waits for Install.
    s.install_waits = true;
    if s.grpcurl.as_deref().map(|g| !Path::new(g).is_file()).unwrap_or(false) {
        s.grpcurl = None;
    }
    mgr.save_settings(s.clone()).await?;
    Ok(Removed {
        wallets: super::wallet_files(Path::new(&s.datadir))
            .iter()
            .map(|w| w.to_string_lossy().into_owned())
            .collect(),
        datadir: s.datadir,
    })
}

/// "Delete chain data": stop the app's node, remove the blocks, chain state and indexes (FreeBank's
/// houses, bills and pools live under blocks/), keep the wallet and freebank.conf, then start again
/// so it re-syncs from its peers.
pub async fn delete_chain_data(mgr: &NodeManager) -> Result<(), String> {
    mgr.still_here()?;
    if someone_elses_node(mgr).await {
        return Err("This FreeBank node was started by another program. Stop it there first.".into());
    }
    let s = mgr.settings.lock().await.clone();
    let datadir = PathBuf::from(&s.datadir);
    if detect::check_datadir(&datadir).kind != "ours" {
        return Err(format!(
            "{} doesn't hold a FreeBank beta node's chain data, so nothing was deleted.",
            s.datadir
        ));
    }
    {
        let _busy = mgr.busy("Deleting chain data…")?;
        stop(mgr).await?;
        // Nothing may be using the folder now, whatever port it answers on.
        if let Some(u) = lock::in_use(&datadir, &[]) {
            return Err(format!("{} Stop it first. Nothing was deleted.", u.say()));
        }
        for name in super::CHAIN_DATA {
            super::remove_inside(&datadir, &datadir.join(name))?;
        }
    }
    let installed = s
        .installed_tag
        .as_deref()
        .map(|t| mgr.freebankd(t).is_file())
        .unwrap_or(false);
    if installed {
        start(mgr).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The warm-up line skips freebankd's per-block noise; after a stop it is the error, or nothing
    /// (not "Shutdown: done", which a protect stage used to show).
    #[test]
    fn the_log_line_skips_noise_and_shutdown() {
        let d = std::env::temp_dir().join(format!("fblogline-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let log = |lines: &[&str]| {
            let text: String = lines.iter().map(|l| format!("2026-09-29 10:48:47 {}\n", l)).collect();
            std::fs::write(d.join("debug.log"), format!("\n\n\n\n{}", text)).unwrap();
            last_log_line(&d)
        };
        let start = "FreeBank version v0.2.17.0-2afa30c (release build)";
        let tip = "UpdateTip: new best=19f4 height=402 progress=1.000000";
        let noise = "ConnectBlock: Failed to get latest withdrawal bundle from ldb: 0000!";
        let error = "Error: This datadir's undo data (blocks/rev*.dat) is record format 1, but this build reads and writes \
                     format 2. Restart with -reindex to regenerate it (-reindex-chainstate is NOT sufficient).";
        assert_eq!(log(&[start, "init message: Loading block index…"]).as_deref(), Some("Loading block index…"));
        assert_eq!(log(&[start, tip, noise]).as_deref(), Some(tip));
        let failed = [start, error, "Shutdown: In progress...", "net thread exit", "Shutdown: done"];
        assert_eq!(log(&failed).as_deref(), Some(error));
        assert_eq!(log(&[start, tip, noise, "Shutdown: In progress...", "Shutdown: done"]), None);
        // v0.2.18 on a v0.2.17 data folder (2026-10-03, the release build): an empty caption, then a line with no
        // time stamp.
        let format = ": This datadir's on-disk records (block index, blocks/rev*.dat, chainstate) are record format 2, \
                      but this build reads and writes format 3. Restart with -reindex to regenerate them \
                      (-reindex-chainstate is NOT sufficient)..";
        let refused = [start, "Opened LevelDB successfully", format, "Please restart with -reindex or -reindex-chainstate to recover.",
                       "Aborted block database rebuild. Exiting.", "Shutdown: In progress...", "Shutdown: done"];
        let why = log(&refused).unwrap();
        assert!(why.starts_with("This datadir's on-disk records"), "{why}");
        assert!(needs_reindex(&why));
        assert!(needs_reindex(error) && !needs_reindex(noise) && !needs_reindex(tip));
        // Its next block's eCash block isn't on this computer's eCash node (ux's 88, after the 12-02 power cut).
        let wait = "ConnectBlock: block 5a1e: its L1 block 0c2d (height 4793) is above the L1's tip (height 4792) or unknown \
                    to it: waiting for the L1 to catch up";
        let behind = "Failed to connect best block (bmm-unknown: the L1 has not reached block 0c2d yet (still catching up?)) (code 0)";
        let why = log(&[start, wait, behind, "Shutdown: In progress...", "Shutdown: done"]).unwrap();
        assert_eq!(why, "Its next block needs eCash block 4,793, and your eCash node has only reached 4,792. Start again once \
                         your eCash node has caught up.");
        let why = log(&[start, behind, "Shutdown: In progress...", "Shutdown: done"]).unwrap();
        assert!(why.starts_with("Its next block needs an eCash block your eCash node doesn't have yet."), "{why}");
        // Started again since: the new run's line, not the old error.
        let again = [start, error, "Shutdown: In progress...", "Shutdown: done", start, "init message: Verifying blocks…"];
        assert_eq!(log(&again).as_deref(), Some("Verifying blocks…"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A node that refuses its data folder ("Restart with -reindex", as v0.2.18 does on v0.2.17's) is started once
    /// more with -reindex by the next poll; a refusal that start doesn't cure is shown, and not tried again.
    #[tokio::test]
    async fn a_node_asking_for_reindex_is_started_once_with_it() {
        let (d, mgr) = super::super::testnode::manager("reidx", false).await;
        let datadir = d.join("node");
        let starts = || std::fs::read_to_string(datadir.join("fake-args.log")).unwrap_or_default();
        let poll = |want_up: bool| {
            let (mgr, datadir) = (&mgr, &datadir);
            async move {
                let until = std::time::Instant::now() + Duration::from_secs(20);
                loop {
                    let (running, exited) = reap_or_reindex(mgr, datadir).await;
                    let s = mgr.settings.lock().await.clone();
                    if want_up && detect::probe(&mgr.http, &s).await.state == detect::RpcState::Up {
                        return (running, exited);
                    }
                    if !want_up && !running && mgr.reindex.load(Ordering::SeqCst) == REINDEX_GAVE_UP {
                        return (running, exited);
                    }
                    assert!(std::time::Instant::now() < until, "no settled state: {:?}", exited);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };

        std::fs::write(datadir.join("fake-old-format"), b"").unwrap();
        start(&mgr).await.unwrap();
        let _guard = poll(true).await;
        let pid = managed_pids(&mgr).await[0];
        let _kill = super::super::testnode::KillOnDrop { pid, datadir: datadir.clone() };
        let args = starts();
        let lines: Vec<&str> = args.lines().collect();
        assert_eq!(lines.len(), 2, "{args}");
        let has = |l: &str| l.split_whitespace().any(|a| a == "-reindex");
        assert!(!has(lines[0]) && has(lines[1]), "{args}");
        assert_eq!(mgr.reindex.load(Ordering::SeqCst), REINDEX_RUNNING, "up, but only progress/status settle it");
        stop(&mgr).await.unwrap();

        // Refused even with -reindex: one more start, then the reason, and no further starts.
        std::fs::write(datadir.join("fake-always-refuse"), b"").unwrap();
        start(&mgr).await.unwrap();
        let (running, exited) = poll(false).await;
        assert!(!running);
        assert!(exited.as_deref().is_some_and(needs_reindex), "{exited:?}");
        for _ in 0..5 {
            reap_or_reindex(&mgr, &datadir).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(starts().lines().count(), 4, "{}", starts());
        // The user's next Start tries once more.
        start(&mgr).await.unwrap();
        poll(false).await;
        assert_eq!(starts().lines().count(), 6, "{}", starts());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A data folder chosen under Advanced since Setup checked it: another node's chain data (an eCash node's blocks
    /// and chainstate, no side DB), someone's own files, or an older FreeBank node's, is refused at Start, and
    /// freebankd never runs there. An empty one is started in, and marked FreeBank's.
    #[tokio::test]
    async fn a_folder_that_isnt_freebanks_is_never_started_in() {
        let (d, mgr) = super::super::testnode::manager("notours", false).await;
        let datadir = d.join("node");
        let mark = datadir.join(super::super::DATADIR_MARK);
        std::fs::remove_file(&mark).unwrap();
        let put = |f: &str| {
            let p = datadir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        };
        put("blocks/blk00000.dat");
        put("blocks/index/CURRENT");
        put("chainstate/CURRENT");
        let e = start(&mgr).await.unwrap_err();
        assert_eq!(e, format!("{} holds another node's chain data, so FreeBank won't start in it. Choose another data folder under Advanced.", datadir.display()));
        // A wallet beside it changes nothing.
        put("wallets/wallet.dat");
        assert!(start(&mgr).await.unwrap_err().contains("another node's chain data"));
        for x in ["blocks", "chainstate", "wallets"] {
            std::fs::remove_dir_all(datadir.join(x)).unwrap();
        }
        put("notes.txt");
        assert!(start(&mgr).await.unwrap_err().contains("holds other files, not FreeBank's, so FreeBank won't start in it."));
        std::fs::remove_file(datadir.join("notes.txt")).unwrap();
        put("bmm.dat");
        put("blocks/blk00000.dat");
        assert!(start(&mgr).await.unwrap_err().contains("an older FreeBank node that this version can't use, so FreeBank won't start in it."));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!datadir.join("fake-args.log").exists(), "freebankd ran in a folder that isn't FreeBank's");
        assert!(managed_pids(&mgr).await.is_empty());
        assert!(!mark.exists(), "a refused folder isn't marked");

        // Empty: started in, and FreeBank's from then on.
        std::fs::remove_dir_all(&datadir).unwrap();
        std::fs::create_dir_all(&datadir).unwrap();
        start(&mgr).await.unwrap();
        assert!(mark.exists(), "the empty folder FreeBank started in is marked");
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while managed_pids(&mgr).await.is_empty() || !datadir.join("fake-args.log").exists() {
            assert!(std::time::Instant::now() < until, "the node didn't start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pid = managed_pids(&mgr).await[0];
        let _kill = super::super::testnode::KillOnDrop { pid, datadir: datadir.clone() };
        let _ = stop(&mgr).await;
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A node asking for -reindex in a folder that isn't FreeBank's (its mark gone since it started) isn't started
    /// again with it: -reindex wipes the block index and chainstate it finds.
    #[tokio::test]
    async fn no_reindex_in_a_folder_that_isnt_freebanks() {
        let (d, mgr) = super::super::testnode::manager("noreidx", false).await;
        let datadir = d.join("node");
        std::fs::write(datadir.join("fake-old-format"), b"").unwrap();
        start(&mgr).await.unwrap();
        std::fs::remove_file(datadir.join(super::super::DATADIR_MARK)).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let (running, exited) = reap_or_reindex(&mgr, &datadir).await;
            if !running && exited.as_deref().is_some_and(needs_reindex) {
                break;
            }
            assert!(std::time::Instant::now() < until, "no exit asking for -reindex: {exited:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for _ in 0..5 {
            reap_or_reindex(&mgr, &datadir).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let args = std::fs::read_to_string(datadir.join("fake-args.log")).unwrap_or_default();
        assert_eq!(args.lines().count(), 1, "{args}");
        assert!(!args.split_whitespace().any(|a| a == "-reindex"), "{args}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The stop reason comes from what this run wrote: an older run's "Restart with -reindex" doesn't count, and a
    /// program the system refused to run says why in freebankd.out. A -reindex start ends at "Reindexing finished",
    /// not when the RPC first answers.
    #[test]
    fn this_runs_reason_and_the_end_of_a_rebuild() {
        use std::io::Write;
        let d = std::env::temp_dir().join(format!("fbmark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app/logs")).unwrap();
        let datadir = d.join("node");
        std::fs::create_dir_all(&datadir).unwrap();
        let old = "2026-10-03 01:40:31 FreeBank version v0.2.18.0-x (release build)\n\
                   2026-10-03 01:40:31 : This datadir's records are format 2. Restart with -reindex to regenerate them\n\
                   2026-10-03 01:40:31 Shutdown: In progress...\n2026-10-03 01:40:31 Shutdown: done\n";
        std::fs::write(datadir.join("debug.log"), old).unwrap();
        std::fs::write(d.join("app/logs/freebankd.out"), "earlier output\n").unwrap();
        let mgr = NodeManager::new(d.join("app"));
        *mgr.log_mark.lock().unwrap() = Some(LogMark { debug_log: old.len() as u64, out: 15, scanned: old.len() as u64 });
        assert_eq!(exit_reason(&mgr, &datadir), None, "nothing written since: not the old reason");
        let mut out = std::fs::OpenOptions::new().append(true).open(d.join("app/logs/freebankd.out")).unwrap();
        writeln!(out, "dyld[123]: Symbol not found: _foo\n  Referenced from: freebankd (built for macOS 15.0 which is newer than running OS)").unwrap();
        assert!(exit_reason(&mgr, &datadir).unwrap().contains("built for macOS 15.0"));
        let mut log = std::fs::OpenOptions::new().append(true).open(datadir.join("debug.log")).unwrap();
        writeln!(log, "2026-10-03 01:41:00 FreeBank version v0.2.18.0-x (release build)\n2026-10-03 01:41:01 Reindexing block file blk00000.dat...").unwrap();
        assert!(!reindex_finished(&mgr, &datadir));
        writeln!(log, "2026-10-03 01:42:13 Reindexing finished").unwrap();
        assert!(reindex_finished(&mgr, &datadir));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn failed_start_drops_the_old_exit() {
        let d = std::env::temp_dir().join(format!("fbstart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        // Settings of its own, so nothing points at a real data folder.
        let s = super::super::Settings { datadir: d.join("node").to_string_lossy().into_owned(), ..Default::default() };
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("settings.json"), serde_json::to_vec(&s).unwrap()).unwrap();
        let mgr = NodeManager::new(d.clone());
        // An earlier node stopped during warm-up; the next start fails before anything runs.
        *mgr.last_exit.lock().unwrap() = Some("FreeBank stopped (exit status: 1).".into());
        let err = start(&mgr).await.unwrap_err();
        assert!(err.contains("isn't installed"), "{}", err);
        // What the screen's poll reads as `exited`: nothing, so it keeps the new reason.
        assert_eq!(reap(&mgr, &d.join("node")).await, (false, None));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Finding 3 (the review's probe ran an unmarked release): a release an earlier app build
    /// unpacked without the signature check is never run, not even for -version.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unchecked_release_is_never_run() {
        use std::os::unix::fs::PermissionsExt;
        let (d, mgr) = super::super::testnode::manager("unchecked", false).await;
        let s = mgr.settings.lock().await.clone();
        let bin = mgr.freebankd("v0.2.16");
        let ran = d.join("ran");
        std::fs::write(&bin, format!("#!/bin/sh\ntouch '{}'\necho 'FreeBank Daemon version v0.2.16.0-x'\n", ran.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_file(mgr.release_dir("v0.2.16").join(".verified")).unwrap();

        assert!(!mgr.can_start(&s));
        assert_eq!(mgr.unverified(&s).as_deref(), Some("v0.2.16"));
        let err = start(&mgr).await.unwrap_err();
        assert!(err.contains("before the app checked release signatures"), "{}", err);
        assert_eq!(mgr.release_version("v0.2.16"), None);
        let st = status(&mgr).await.unwrap();
        assert!(st.unverified && st.installed && !st.managed, "{:?}", st);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!ran.exists(), "the unchecked freebankd ran");

        // Once checked again (the marker fetch_release writes), it may start.
        std::fs::write(mgr.release_dir("v0.2.16").join(".verified"), "b19da93f\n").unwrap();
        assert!(mgr.can_start(&s));
        assert_eq!(mgr.unverified(&s), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Finding 6: a node in the app's data folder on another port (BitWindow's FreeBank uses the same
    /// folder) is seen by its lock: it is someone else's, the Node tab says a node is starting there,
    /// and the app won't start a second one.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_node_on_another_port_is_seen_by_its_lock() {
        use super::super::testnode::{free_port, manager, FakeNode, Opts};
        let (d, mgr) = manager("otherport", false).await;
        let s = mgr.settings.lock().await.clone();
        assert!(!someone_elses_node(&mgr).await);
        let node = FakeNode::spawn(Path::new(&s.datadir), free_port(), Opts::default());
        assert!(someone_elses_node(&mgr).await);
        let err = start(&mgr).await.unwrap_err();
        assert!(err.contains(&format!("process {}", node.pid())), "{}", err);
        let st = status(&mgr).await.unwrap();
        assert!(!st.managed && st.state == detect::RpcState::Warming, "{:?}", st);
        let err = delete_chain_data(&mgr).await.unwrap_err();
        assert!(err.contains("another program"), "{}", err);
        drop(node);
        assert!(!someone_elses_node(&mgr).await);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Setup's "Moved to …" passes in seconds: the Node tab names the folder FreeBank last moved aside while it is
    /// still there, and nothing once it has gone (never an older one in its place).
    #[cfg(unix)]
    #[tokio::test]
    async fn the_node_tab_names_the_last_folder_moved_aside_while_it_is_there() {
        let (d, mgr) = super::super::testnode::manager("movedaside", false).await;
        assert_eq!(status(&mgr).await.unwrap().moved_aside, None);
        let (older, last) = (d.join("node.old-20261225-154630"), d.join("node.old-20261226-090000"));
        std::fs::create_dir_all(&older).unwrap();
        std::fs::create_dir_all(&last).unwrap();
        {
            let mut s = mgr.settings.lock().await;
            s.moved_aside = vec![older.to_string_lossy().into_owned(), last.to_string_lossy().into_owned()];
        }
        assert_eq!(status(&mgr).await.unwrap().moved_aside.as_deref(), Some(&*last.to_string_lossy()));
        // Moved aside from another data folder (one tried under Advanced, then back): not this one's (ux 126).
        let elsewhere = d.join("tried").join("easynet.old-20261226-100000");
        std::fs::create_dir_all(&elsewhere).unwrap();
        mgr.settings.lock().await.moved_aside.push(elsewhere.to_string_lossy().into_owned());
        assert_eq!(status(&mgr).await.unwrap().moved_aside.as_deref(), Some(&*last.to_string_lossy()));
        std::fs::remove_dir_all(&last).unwrap();
        assert_eq!(status(&mgr).await.unwrap().moved_aside, None);
        // A reset on a data folder that is a disk of its own moves the old chain inside it.
        let inside = d.join("node").join("old-chain-20261226-110000");
        std::fs::create_dir_all(&inside).unwrap();
        mgr.settings.lock().await.moved_aside.push(inside.to_string_lossy().into_owned());
        assert_eq!(status(&mgr).await.unwrap().moved_aside.as_deref(), Some(&*inside.to_string_lossy()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A new name while another operation holds the running node: refused with that operation's words, and the old
    /// name stays on disk, so the node doesn't take the new one by itself at its next start.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_rename_leaves_the_old_name_on_disk() {
        let (d, mgr) = super::super::testnode::manager("rename-busy", false).await;
        let datadir = PathBuf::from(&mgr.settings.lock().await.datadir);
        install::write_conf(&datadir, "first name").unwrap();
        *mgr.child.lock().await = Some(tokio::process::Command::new("sleep").arg("60").spawn().unwrap());
        let other = mgr.busy("Deleting chain data…").unwrap();
        assert_eq!(set_tag(&mgr, "second name").await, Err("Please wait: Deleting chain data…".to_string()));
        assert_eq!(super::super::conf_tag(&datadir).as_deref(), Some("first name"));
        drop(other);
        mgr.child.lock().await.as_mut().unwrap().kill().await.unwrap();
        // Not running: saved for the next start, as before.
        assert_eq!(set_tag(&mgr, "second name").await, Ok("saved"));
        assert_eq!(super::super::conf_tag(&datadir).as_deref(), Some("second name"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Remove FreeBank while another operation holds the node: refused with that operation's words before "Start when
    /// I log in" is touched, so the phone's background part still starts at login; once it goes ahead, it is turned off.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_remove_leaves_start_at_login_as_it_was() {
        let (d, mgr) = super::super::testnode::manager("remove-busy", false).await;
        let other = mgr.busy("Updating to v0.2.17…").unwrap();
        let mut turned_off = false;
        let r = remove_programs_with(&mgr, |_| {
            turned_off = true;
            Ok(())
        })
        .await;
        assert_eq!(r.err().as_deref(), Some("Please wait: Updating to v0.2.17…"));
        assert!(!turned_off, "start at login untouched");
        assert!(mgr.release_dir("v0.2.16").is_dir(), "nothing removed");
        drop(other);
        let r = remove_programs_with(&mgr, |_| {
            turned_off = true;
            Ok(())
        })
        .await;
        assert!(r.is_ok() && turned_off);
        assert!(!mgr.release_dir("v0.2.16").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
