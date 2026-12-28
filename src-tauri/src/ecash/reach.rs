//! How far along its branches a wallet's new addresses may go (keys::MAX_INDEX's bound, made this wallet's own). A restore
//! from the words looks a set number of addresses past the last one used (the eCash node 1,000, Sparrow and Electrum
//! 20), so an eCash node naming an address far past the ones handed out so far would put coins where a restore may never
//! look. FreeBank keeps, for each account and branch, the furthest place it has taken a new receive or change address at
//! (`<app folder>/wallet/ecash-reach.json`), and takes a new one only up to STEP past it. The first one it sees on a
//! branch sets it (keys::MAX_INDEX bounds that one). A coin at any place may still be spent.

use super::keys::AccountPub;
use super::sign::Checked;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How far past the furthest place taken a new address may be: a few are skipped (a payment funded and never sent takes
/// a change address), and a restore by the eCash node looks 1,000 past the last one used.
pub const STEP: u32 = 100;

/// When the node's address is past that.
pub const FAR: &str = "The eCash node chose an address far past the ones this wallet has used, where a restore from your \
     recovery words might not look. Nothing was done.";

/// Held over each read and write of the file.
static FILE: Mutex<()> = Mutex::new(());

pub fn path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash-reach.json")
}

/// The account (its root's fingerprint and path) and branch.
fn key(acct: &AccountPub, branch: u32) -> String {
    format!("{}{}/{}", acct.fingerprint, acct.path().trim_start_matches('m'), branch)
}

/// Take a new address of `acct` at `place` (branch, index): Ok when it is no more than STEP past the furthest place
/// taken on its branch, or the first seen there; the furthest place then moves on to it.
pub fn take(app_dir: &Path, acct: &AccountPub, place: (u32, u32)) -> Result<(), String> {
    let _g = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let p = path(app_dir);
    // Written whole each time (a new file renamed over it), so only something outside the app spoils it; then it
    // starts again, and the next address seen on each branch sets its reach.
    let mut m: BTreeMap<String, u32> = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let k = key(acct, place.0);
    match m.get(&k) {
        Some(&far) if place.1 <= far => return Ok(()),
        Some(&far) if place.1 > far.saturating_add(STEP) => return Err(FAR.into()),
        _ => {}
    }
    m.insert(k, place.1);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    super::wallet::write_private(&p, &serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?)
}

/// Take a checked payment's change addresses, when the app's folder is known (`app_dir`).
pub fn take_change(app_dir: Option<&Path>, acct: &AccountPub, checked: &Checked) -> Result<(), String> {
    let Some(d) = app_dir else { return Ok(()) };
    for place in &checked.change {
        take(d, acct, *place)?;
    }
    Ok(())
}
