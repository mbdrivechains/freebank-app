//! Payments that may have gone out: the node was handed a signed payment and didn't say it took it. Until such a payment
//! shows, the next payment from that wallet must spend one of its coins, so at most one of the two can confirm (re-review
//! M-B). They are kept on disk as well as in memory, so a restart doesn't forget one and let a retry pay twice:
//! `<app folder>/wallet/ecash-uncertain.json`, readable by this user only, each change written to a new file, flushed and
//! renamed over the old one.
//!
//! An entry is cleared when
//! - it shows: in its wallet, confirmed, or in the node's mempool (then its coins are spent and nothing can double);
//! - a later payment from its wallet, which had to spend one of its coins, goes through;
//! - half an hour has passed since it was recorded, by this computer's clock (a clock set back keeps it longer);
//! - the app's folder is obliterated.
//!
//! A file that can't be read holds back every payment until half an hour after it was last written, the most any entry
//! in it could have left; then it is removed.
use super::conn::Conn;
use super::wallet::SendFail;
use bitcoin::OutPoint;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long an entry holds the next payment back, at most.
pub const LIFE: Duration = Duration::from_secs(1800);

/// One payment that may have gone out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// The eCash node's name for the wallet it was from.
    pub wallet: String,
    pub txid: String,
    /// The coins it spent, as txid:vout.
    pub inputs: Vec<String>,
    /// When it was recorded, seconds since 1970 by this computer's clock.
    pub at: u64,
}

impl Entry {
    fn coins(&self) -> Result<Vec<OutPoint>, String> {
        self.inputs.iter().map(|i| OutPoint::from_str(i).map_err(|e| e.to_string())).collect()
    }

    fn expired(&self, now: u64) -> bool {
        now >= self.at.saturating_add(LIFE.as_secs())
    }
}

/// This run's entries, by app folder: what the file holds, and any the file couldn't take.
static MEMORY: LazyLock<Mutex<HashMap<PathBuf, Vec<Entry>>>> = LazyLock::new(Default::default);

/// Held over each read, change and write of the entries (never across a call to the node), so two payments ending
/// together, from any wallets, can't write over each other's entries.
static RECORD: Mutex<()> = Mutex::new(());

fn record_lock() -> std::sync::MutexGuard<'static, ()> {
    RECORD.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash-uncertain.json")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What the file holds. Err: it is there but can't be read.
fn read_file(app_dir: &Path) -> Result<Vec<Entry>, String> {
    match std::fs::read(path(app_dir)) {
        Ok(b) => serde_json::from_slice::<Vec<Entry>>(&b)
            .map_err(|e| e.to_string())
            .and_then(|v| v.iter().try_for_each(|e| e.coins().map(drop)).map(|_| v)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

fn write_file(app_dir: &Path, entries: &[Entry]) -> Result<(), String> {
    if entries.is_empty() {
        return match std::fs::remove_file(path(app_dir)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let json = serde_json::to_vec_pretty(entries).map_err(|e| e.to_string())?;
    crate::seed::write_private(&path(app_dir), &json)
}

/// Whether an unreadable file was last written long enough ago that nothing in it can still hold a payment back.
fn unreadable_and_old(app_dir: &Path, now: u64) -> bool {
    let written = std::fs::metadata(path(app_dir)).and_then(|m| m.modified()).ok();
    let written = written.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
    written.is_some_and(|w| now >= w.saturating_add(LIFE.as_secs()))
}

/// Every entry known for `app_dir`: the file's and this run's, one per txid. Err: the file can't be read and may still
/// hold one back.
fn load(app_dir: &Path) -> Result<Vec<Entry>, String> {
    let mut all = match read_file(app_dir) {
        Ok(v) => v,
        Err(e) if unreadable_and_old(app_dir, now()) => {
            crate::activity::note("ecash: an unreadable record of payments that may have gone out was old enough to remove");
            write_file(app_dir, &[]).map_err(|_| e)?;
            Vec::new()
        }
        Err(e) => return Err(e),
    };
    for e in MEMORY.lock().unwrap().get(app_dir).into_iter().flatten() {
        if !all.iter().any(|a| a.txid == e.txid && a.wallet == e.wallet) {
            all.push(e.clone());
        }
    }
    Ok(all)
}

/// Keep `entries` for `app_dir`, in memory and on disk.
fn store(app_dir: &Path, entries: Vec<Entry>) {
    if let Err(e) = write_file(app_dir, &entries) {
        crate::activity::note(&format!("ecash: couldn't record payments that may have gone out: {e}"));
    }
    MEMORY.lock().unwrap().insert(app_dir.to_path_buf(), entries);
}

/// Forget this run's entries, as a restart does.
#[cfg(test)]
pub(crate) fn forget_this_run() {
    MEMORY.lock().unwrap().clear();
}

/// The coins the next payment from `wallet_name` must spend one of, while earlier ones may have gone out and don't show
/// yet: the coins every one of them spent (none in common, or a record that can't be read: nothing will do, so it waits).
pub(crate) async fn must_spend(c: &Conn, app_dir: &Path, wallet_name: &str) -> Option<Vec<OutPoint>> {
    let loaded = {
        let _held = record_lock();
        load(app_dir)
    };
    let Ok(all) = loaded else { return Some(Vec::new()) };
    let now = now();
    let mut gone = Vec::new();
    for e in all.iter().filter(|e| e.wallet == wallet_name) {
        if e.expired(now) || shows(c, wallet_name, &e.txid).await {
            gone.push(e.txid.clone());
        }
    }
    // Read again: while the node was asked, another payment may have been recorded or cleared. Only the ones found gone
    // here go; one recorded meanwhile holds this payment back too.
    let live: Vec<Entry> = {
        let _held = record_lock();
        let Ok(all) = load(app_dir) else { return Some(Vec::new()) };
        if all.iter().any(|e| e.wallet == wallet_name && gone.contains(&e.txid)) {
            store(app_dir, all.iter().filter(|e| e.wallet != wallet_name || !gone.contains(&e.txid)).cloned().collect());
        }
        all.into_iter().filter(|e| e.wallet == wallet_name && !gone.contains(&e.txid)).collect()
    };
    let mut sets = live.iter().map(Entry::coins);
    let first = match sets.next()? {
        Ok(c) => c,
        Err(_) => return Some(Vec::new()),
    };
    let mut common = first;
    for s in sets {
        match s {
            Ok(s) => common.retain(|c| s.contains(c)),
            Err(_) => return Some(Vec::new()),
        }
    }
    Some(common)
}

/// Whether payment `txid` is settled one way or the other: in the wallet, confirmed, or in the node's mempool; or
/// conflicted (confirmations below 0: a payment spending one of its coins is in a block, so it can't go out).
async fn shows(c: &Conn, wallet_name: &str, txid: &str) -> bool {
    match c.wallet(wallet_name).call_typed("gettransaction", vec![serde_json::json!(txid)]).await {
        Ok(t) => {
            t["confirmations"].as_i64().unwrap_or(0) != 0
                || c.node().call_typed("getmempoolentry", vec![serde_json::json!(txid)]).await.is_ok()
        }
        Err(_) => false,
    }
}

/// After a payment from `wallet_name`: one that went through while earlier ones were held against it (`must`) clears
/// them, since it spent a coin each of them spent; one that may have gone out is recorded.
pub(crate) fn after_send(app_dir: &Path, wallet_name: &str, r: &Result<String, SendFail>, must: &Option<Vec<OutPoint>>) {
    let add = match r {
        Ok(_) if must.is_some() => None,
        Err(f) if f.sent => Some(Entry {
            wallet: wallet_name.to_string(),
            txid: f.txid.clone().unwrap_or_default(),
            inputs: f.inputs.iter().map(|o| o.to_string()).collect(),
            at: now(),
        }),
        _ => return,
    };
    let _held = record_lock();
    // An unreadable file stays as it is: this run's memory holds the change, and payments wait until it can be read or
    // is old enough to remove.
    let all = match load(app_dir) {
        Ok(v) => v,
        Err(_) => {
            let mut m = MEMORY.lock().unwrap();
            let v = m.entry(app_dir.to_path_buf()).or_default();
            match add {
                Some(e) => v.push(e),
                None => v.retain(|e| e.wallet != wallet_name),
            }
            return;
        }
    };
    let mut all: Vec<Entry> = match &add {
        Some(e) => all.into_iter().filter(|a| !(a.wallet == e.wallet && a.txid == e.txid)).collect(),
        None => all.into_iter().filter(|a| a.wallet != wallet_name).collect(),
    };
    all.extend(add);
    store(app_dir, all);
}
