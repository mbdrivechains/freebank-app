//! Houses this wallet runs (v0.4.6): Home's card for one that is suspended or stressed, and an opt-in "Attest
//! automatically while FreeBank is open".
//!
//! Since the node's gold rules (8ce6a886, 11-01), a missed attestation doesn't stress an open house, and an attest
//! never reopens a stressed one: stress starts only on a protested demand. An open house's stale attestation only keeps
//! it out of settle rounds and par exchanges, which the node says when asked. The one deadline left is a suspended
//! house's: it fails at `defer_silence_insolvent_height` unless it attests before then (freebankd confirmed, 12-10;
//! ux's FRICTION 109: Home threatened stress at a deadline 173 blocks gone, on an open house). That deadline counts
//! blocks, whose pace varies, so a person can't keep it by the clock.
//!
//! Attesting signs with the house's key, so the wallet must be unlocked, and the app never stores the passphrase. For
//! automatic attests it is kept in memory only, as for phone sends, until turned off or the app quits; it's checked
//! against the wallet when turned on, and dropped (with an event to say so) if the wallet stops taking it. Without it,
//! Home's card asks, and the screen's usual unlock prompt does the rest.

use crate::rpc::{FreeBankClient, RpcError};
use crate::wallet::{self, RelockState, RELOCK_MARGIN};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

/// Home's card offers Attest now from this many blocks before a suspended house's deadline. (It shows a suspended or
/// stressed house whenever it is one.)
pub const REMIND_WITHIN: u64 = 144;
/// Automatic attests start this many blocks before it.
pub const AUTO_WITHIN: u64 = 72;
/// An automatic attest not in a block after this many blocks, and gone from the mempool, may be tried again.
const RETRY_BLOCKS: u64 = 12;
const EVERY: Duration = Duration::from_secs(60);
/// A round under way this long hasn't finished as it should (rounds take seconds): the banner says so
/// (`AutoAttest::stuck_minutes`). In a suspended house's last AUTO_WITHIN blocks, a round that never finishes costs it
/// its attests.
pub const STUCK: Duration = Duration::from_secs(5 * 60);
/// Core's "the passphrase entered was incorrect".
const RPC_WALLET_PASSPHRASE_INCORRECT: i64 = -14;
const ERR_PASS_CHANGED: &str = "The wallet's passphrase changed: automatic attests are off.";
const ERR_OTHER_NODE: &str = "FreeBank is connected to another node or wallet setup: automatic attests are off.";

/// The passphrase, with the wallet and node it was checked against: a round runs on that wallet only.
struct Kept {
    pass: Zeroizing<String>,
    wallet: Option<String>,
    url: Option<String>,
    /// The app's folder, where the saved words are: a kept passphrase the wallet no longer takes may give their key.
    dir: Option<std::path::PathBuf>,
}

/// An automatic attest sent: at what height, and its txid.
#[derive(Clone)]
struct Tried {
    height: u64,
    txid: Option<String>,
}

#[derive(Default)]
pub struct AutoAttest {
    kept: std::sync::Mutex<Option<Kept>>,
    /// (wallet, house id) → the last automatic attest.
    tried: std::sync::Mutex<HashMap<(String, u64), Tried>>,
    /// (wallet, address) → whether the wallet holds it: partner keys rarely change, so each is asked once.
    mine: std::sync::Mutex<HashMap<(String, String), bool>>,
    /// When the round under way started waiting for the wallet's client; None between rounds.
    under_way: std::sync::Mutex<Option<std::time::Instant>>,
}

impl AutoAttest {
    /// Whole minutes the round under way has run, once that is STUCK or more, while automatic attests are on.
    pub fn stuck_minutes(&self, now: std::time::Instant) -> Option<u64> {
        if self.kept.lock().unwrap().is_none() {
            return None;
        }
        let since = (*self.under_way.lock().unwrap())?;
        let ran = now.saturating_duration_since(since);
        (ran >= STUCK).then(|| ran.as_secs() / 60)
    }
}

#[cfg(test)]
impl AutoAttest {
    /// Automatic attests on, with a round under way since `since`.
    pub(crate) fn under_way_since(&self, since: std::time::Instant) {
        *self.kept.lock().unwrap() = Some(Kept { pass: Zeroizing::new("pw".into()), wallet: None, url: None, dir: None });
        *self.under_way.lock().unwrap() = Some(since);
    }
}

/// A round under way, from its start until it is done or dropped.
struct UnderWay<'a>(&'a AutoAttest);

impl<'a> UnderWay<'a> {
    fn start(state: &'a AutoAttest) -> Self {
        *state.under_way.lock().unwrap() = Some(std::time::Instant::now());
        UnderWay(state)
    }
}

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        *self.0.under_way.lock().unwrap() = None;
    }
}

/// One round as the minute's loop runs it: under way (`AutoAttest::stuck_minutes`) from when it starts waiting for the
/// wallet's client until it is done.
pub async fn timed_round(client: &Mutex<FreeBankClient>, guard: &RelockState, state: &AutoAttest) -> Result<Vec<Attested>, String> {
    let _under_way = UnderWay::start(state);
    let mut c = client.lock().await;
    round(&mut c, guard, state).await
}

pub type AutoAttestState = Arc<AutoAttest>;

fn wallet_key(w: Option<&str>) -> String {
    w.unwrap_or("").to_string()
}

/// A house is this wallet's to attest when the wallet holds `threshold` of its active partner keys.
pub fn runs(house: &Value, ismine: impl Fn(&str) -> bool) -> bool {
    let need = house["threshold"].as_u64().unwrap_or(1).max(1);
    let held = house["partners"]
        .as_array()
        .map(|v| v.as_slice())
        .unwrap_or(&[])
        .iter()
        .filter(|p| p["status"].as_str().map_or(true, |s| s == "active"))
        .filter_map(|p| p["pubkey"].as_str().and_then(|x| hex::decode(x).ok()))
        .filter(|pk| ismine(&crate::seed::p2pkh_address(pk)))
        .count() as u64;
    held >= need
}

/// What Home shows for one house. `deadline`: a suspended house's, the first block at which it has failed unless it
/// attested before (0 for any other house); `left`: the blocks still to come before it, in which an attestation can
/// land.
pub fn view(house: &Value, height: u64) -> Value {
    let status = house["effective_status"].as_str().unwrap_or("");
    let deadline = if status == "deferred" { house["defer_silence_insolvent_height"].as_u64().unwrap_or(0) } else { 0 };
    json!({
        "id": house["id"],
        "name": house["classid"],
        "status": status,
        "deadline": deadline,
        "left": deadline.saturating_sub(height + 1),
        "last": house["lastattestheight"],
    })
}

/// On Home's card (`within` REMIND_WITHIN): every suspended or stressed house. For an automatic attest (AUTO_WITHIN):
/// a suspended house near its deadline, never a stressed one (an attest won't help it: no fee loop), nor an open one.
pub fn due(v: &Value, within: u64) -> bool {
    match v["status"].as_str().unwrap_or("") {
        "stressed" => within == REMIND_WITHIN,
        "deferred" if within == REMIND_WITHIN => true,
        "deferred" => v["deadline"].as_u64().unwrap_or(0) > 0 && v["left"].as_u64().unwrap_or(u64::MAX) <= within,
        _ => false,
    }
}

/// Whether to send an automatic attest now, given the last one: never twice while one waits, and once one is in a
/// block, again only when the deadline it moved comes near (due() says when).
fn try_now(height: u64, last: u64, last_try: Option<&Tried>, pending: bool) -> bool {
    let Some(t) = last_try else { return true };
    if last >= t.height {
        return true;
    }
    !pending && height >= t.height + RETRY_BLOCKS
}

/// The chain's height and the houses the client's wallet runs. A house whose keys can't be checked is left out, not
/// the round.
async fn houses_run(c: &mut FreeBankClient, state: &AutoAttest) -> Result<(u64, Vec<Value>), String> {
    let height = c.call_ui("getblockcount", vec![]).await?.as_u64().unwrap_or(0);
    let list = c.call_ui("listhouses", vec![]).await?;
    let w = wallet_key(c.wallet());
    let mut out = Vec::new();
    for h in list.as_array().map(|v| v.as_slice()).unwrap_or(&[]) {
        if !matches!(h["effective_status"].as_str(), Some("open" | "deferred" | "stressed")) {
            continue;
        }
        let mut known = HashMap::new();
        let mut unknown = false;
        for p in h["partners"].as_array().map(|v| v.as_slice()).unwrap_or(&[]) {
            let Some(pk) = p["pubkey"].as_str().and_then(|x| hex::decode(x).ok()) else { continue };
            let a = crate::seed::p2pkh_address(&pk);
            let cached = state.mine.lock().unwrap().get(&(w.clone(), a.clone())).copied();
            let yes = match cached {
                Some(y) => y,
                None => match c.call_ui("getaddressinfo", vec![json!(a)]).await {
                    Ok(i) => {
                        let y = i["ismine"] == true;
                        state.mine.lock().unwrap().insert((w.clone(), a.clone()), y);
                        y
                    }
                    Err(_) => {
                        unknown = true;
                        false
                    }
                },
            };
            known.insert(a, yes);
        }
        if unknown || !runs(h, |a| known.get(a).copied().unwrap_or(false)) {
            continue;
        }
        out.push(view(h, height));
    }
    Ok((height, out))
}

/// Home's card: the houses the screens' wallet runs that are due, and whether automatic attests are on for it.
#[tauri::command]
pub async fn houses_due(
    client: State<'_, Arc<Mutex<FreeBankClient>>>,
    state: State<'_, AutoAttestState>,
) -> Result<Value, String> {
    let mut c = client.lock().await;
    let (height, houses) = houses_run(&mut c, &state).await?;
    let due: Vec<Value> = houses.into_iter().filter(|v| due(v, REMIND_WITHIN)).collect();
    let here = state.kept.lock().unwrap().as_ref().is_some_and(|k| k.wallet.as_deref() == c.wallet() && k.url.as_deref() == c.url());
    Ok(json!({ "height": height, "houses": due, "auto_within": AUTO_WITHIN, "auto_here": here }))
}

/// Turn automatic attests on for the screens' wallet: `passphrase` is checked against it, then kept in memory with
/// the wallet's name and the node's address.
#[tauri::command]
pub async fn auto_attest_on(
    client: State<'_, Arc<Mutex<FreeBankClient>>>,
    guard: State<'_, RelockState>,
    state: State<'_, AutoAttestState>,
    mgr: State<'_, Arc<crate::node::NodeManager>>,
    passphrase: String,
) -> Result<bool, String> {
    let pass = Zeroizing::new(passphrase);
    if pass.is_empty() {
        return Err("Enter the wallet's passphrase.".into());
    }
    let mut c = client.lock().await;
    // Checked by unlocking: a locked wallet for a second, then locked again; an unlocked one until the same time,
    // after letting an unlock about to run out relock first (wallet::RelockGuard: freebankd deadlocks otherwise).
    let mut waited = false;
    let (secs, relock) = loop {
        let st = wallet::status(&mut c).await?;
        if !st.encrypted {
            return Err("This wallet has no passphrase: protect it first (Settings › Wallet).".into());
        }
        if st.unlocked_until == 0 {
            break (1, true);
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let left = st.unlocked_until.saturating_sub(now);
        if !waited && Duration::from_secs(left) <= RELOCK_MARGIN {
            waited = true;
            tokio::time::sleep(Duration::from_secs(left) + RELOCK_MARGIN).await;
            continue;
        }
        break (left.max(1) as i64, false);
    };
    // What opened it is kept: the words' key for a wallet the saved words made (wallet_pass), else the passphrase.
    let pass = wallet::opened_with(&mut c, &guard, Some(&mgr.app_dir), pass.to_string(), secs).await?;
    if relock {
        let _ = wallet::lock(&mut c).await;
    }
    *state.kept.lock().unwrap() =
        Some(Kept { pass, wallet: c.wallet().map(String::from), url: c.url().map(String::from), dir: Some(mgr.app_dir.clone()) });
    crate::activity::note("automatic house attests on");
    Ok(true)
}

#[tauri::command]
pub fn auto_attest_off(state: State<'_, AutoAttestState>) -> bool {
    state.kept.lock().unwrap().take();
    crate::activity::note("automatic house attests off");
    false
}

/// What one automatic round did for one house.
#[derive(Debug)]
pub struct Attested {
    pub id: u64,
    pub name: Value,
    pub result: Result<Value, String>,
}

/// One automatic round, on the wallet and node the passphrase was checked against (the screens' choice is put back
/// after): each house that wallet runs that is due attests (try_now). The wallet is unlocked for it and locked again;
/// left as it was if someone had it unlocked. Err when the passphrase no longer opens it, or FreeBank now talks to
/// another node: it is dropped.
pub async fn round(c: &mut FreeBankClient, guard: &RelockState, state: &AutoAttest) -> Result<Vec<Attested>, String> {
    let (pass, wallet, url, dir) = {
        let k = state.kept.lock().unwrap();
        let Some(k) = k.as_ref() else { return Ok(vec![]) };
        (k.pass.clone(), k.wallet.clone(), k.url.clone(), k.dir.clone())
    };
    if c.url() != url.as_deref() {
        state.kept.lock().unwrap().take();
        return Err(ERR_OTHER_NODE.into());
    }
    let screens = c.wallet().map(String::from);
    c.set_wallet(wallet.clone());
    let w = wallet_key(wallet.as_deref());
    let mut r = round_on(c, guard, state, &pass, &w).await;
    if r.as_ref().is_err_and(|e| e == ERR_PASS_CHANGED) {
        // The kept passphrase may be the words' one from before the wallet moved to their key (the next screen unlock
        // after the words are confirmed moves it): the key it gives is tried once, and kept from then on.
        if let Some(key) = moved_key(c, dir.as_deref(), &pass).await {
            r = round_on(c, guard, state, &key, &w).await;
            if r.is_ok() {
                if let Some(k) = state.kept.lock().unwrap().as_mut().filter(|k| k.wallet == wallet && *k.pass == *pass) {
                    k.pass = key;
                }
            }
        }
    }
    c.set_wallet(screens);
    if r.as_ref().is_err_and(|e| e == ERR_PASS_CHANGED) {
        state.kept.lock().unwrap().take();
    }
    r
}

/// The words' key a kept passphrase gives for the client's wallet, when that's not the passphrase itself.
async fn moved_key(c: &mut FreeBankClient, dir: Option<&std::path::Path>, pass: &str) -> Option<Zeroizing<String>> {
    let dir = dir?;
    let info = c.call_ui("getwalletinfo", vec![]).await.ok()?;
    match crate::wallet_pass::for_wallet(dir, pass, &info).await {
        crate::wallet_pass::Saved::Key { key, .. } if *key != *pass => Some(key),
        _ => None,
    }
}

async fn round_on(c: &mut FreeBankClient, guard: &RelockState, state: &AutoAttest, pass: &str, w: &str) -> Result<Vec<Attested>, String> {
    let (height, houses) = houses_run(c, state).await?;
    let mut out = Vec::new();
    // One op per house per block: an attestation sent while the wallet's own last op is still pooled is refused by the
    // mempool (house-op-in-mempool; the walk, 11-08). While the wallet holds an unconfirmed coin this round waits; the
    // next minute's tries again.
    let fresh = c
        .call_ui("listunspent", vec![json!(0), json!(0)])
        .await
        .ok()
        .and_then(|v| v.as_array().map(|a| !a.is_empty()))
        .unwrap_or(false);
    if fresh {
        return Ok(out);
    }
    for h in houses.iter().filter(|v| due(v, AUTO_WITHIN)) {
        let id = h["id"].as_u64().unwrap_or(0);
        let last_try = state.tried.lock().unwrap().get(&(w.to_string(), id)).cloned();
        let pending = match last_try.as_ref().and_then(|t| t.txid.clone()) {
            Some(txid) => c.call_ui("getmempoolentry", vec![json!(txid)]).await.is_ok(),
            None => false,
        };
        if !try_now(height, h["last"].as_u64().unwrap_or(0), last_try.as_ref(), pending) {
            continue;
        }
        let locked = wallet::status(c).await.map(|s| s.encrypted && s.unlocked_until == 0).unwrap_or(true);
        if locked {
            let r = guard
                .run(15, || c.call_fresh_typed("walletpassphrase", vec![json!(pass), json!(15)]), |e: &RpcError| {
                    !matches!(e, RpcError::Rpc { .. })
                })
                .await;
            match r {
                Ok(_) => {}
                Err(RpcError::Rpc { code: RPC_WALLET_PASSPHRASE_INCORRECT, .. }) => return Err(ERR_PASS_CHANGED.into()),
                Err(_) => break, // the FreeBank node is busy: the next round tries again
            }
        }
        let r = c.call_ui("attesthouse", vec![json!(id)]).await;
        if locked {
            let _ = wallet::lock(c).await;
        }
        let r = r.map(|v| v.get("txid").cloned().unwrap_or(v));
        let txid = r.as_ref().ok().and_then(|t| t.as_str()).map(String::from);
        state.tried.lock().unwrap().insert((w.to_string(), id), Tried { height, txid });
        out.push(Attested { id, name: h["name"].clone(), result: r });
    }
    Ok(out)
}

/// Every minute while automatic attests are on, a round. Events: "house-attested" {id, name, txid} or {id, name,
/// error}; "auto-attest-off" {why} when the passphrase is dropped.
pub fn spawn(app: AppHandle, client: Arc<Mutex<FreeBankClient>>, guard: RelockState, state: AutoAttestState) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(EVERY).await;
            if state.kept.lock().unwrap().is_none() {
                continue;
            }
            let r = timed_round(&client, &guard, &state).await;
            match r {
                Ok(done) => {
                    for a in done {
                        match a.result {
                            Ok(txid) => {
                                crate::activity::note(&format!("house #{} attested automatically", a.id));
                                let _ = app.emit("house-attested", json!({ "id": a.id, "name": a.name, "txid": txid }));
                            }
                            Err(e) => {
                                crate::activity::note(&format!("house #{}: automatic attest failed", a.id));
                                let _ = app.emit("house-attested", json!({ "id": a.id, "name": a.name, "error": e }));
                            }
                        }
                    }
                }
                Err(why) if why == ERR_PASS_CHANGED || why == ERR_OTHER_NODE => {
                    crate::activity::note("automatic house attests off");
                    let _ = app.emit("auto-attest-off", json!({ "why": why }));
                }
                Err(_) => {} // the FreeBank node is busy or restarting: the next minute tries again
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn house(threshold: u64, partners: &[(&str, &str)]) -> Value {
        json!({"threshold": threshold, "partners": partners.iter().map(|(pk, st)| json!({"pubkey": pk, "status": st})).collect::<Vec<_>>()})
    }

    #[test]
    fn a_house_is_ours_with_enough_of_its_active_keys() {
        let (a, b) = ("02".to_string() + &"11".repeat(32), "03".to_string() + &"22".repeat(32));
        let mine_a = crate::seed::p2pkh_address(&hex::decode(&a).unwrap());
        let ours = |x: &str| x == mine_a;
        assert!(runs(&house(1, &[(&a, "active")]), ours));
        assert!(!runs(&house(1, &[(&b, "active")]), ours));
        assert!(!runs(&house(2, &[(&a, "active"), (&b, "active")]), ours), "one key of a 2-of-2 house isn't enough");
        assert!(!runs(&house(1, &[(&a, "retired")]), ours), "a retired partner key doesn't count");
    }

    fn v(status: &str, deadline: u64, last: u64) -> Value {
        let mut h = json!({"id": 1, "classid": "mick1", "effective_status": status, "lastattestheight": last,
                           "attest_deadline": last + 288});
        if status == "deferred" {
            h["defer_silence_insolvent_height"] = json!(deadline);
        }
        view(&h, 1424)
    }

    #[test]
    fn an_open_house_is_never_due_whatever_its_last_attest() {
        // ux's v0.7.17 walk: open, last attest 24, attest_deadline 312, the chain at 485. Nothing happens to an open
        // house at that deadline any more, so Home says nothing and nothing attests by itself.
        let open = v("open", 0, 24);
        assert_eq!((open["deadline"].as_u64(), open["left"].as_u64()), (Some(0), Some(0)));
        assert!(!due(&open, REMIND_WITHIN) && !due(&open, AUTO_WITHIN));
        assert!(!due(&v("open", 0, 1400), REMIND_WITHIN));
    }

    #[test]
    fn a_suspended_house_shows_with_its_deadline_and_attests_near_it() {
        let far = v("deferred", 5000, 1300);
        assert_eq!((far["deadline"].as_u64(), far["left"].as_u64()), (Some(5000), Some(3575)));
        assert!(due(&far, REMIND_WITHIN), "a suspended house is always on the card");
        assert!(!due(&far, AUTO_WITHIN), "but attests by itself only near its deadline");
        let near = v("deferred", 1490, 1300);
        assert_eq!(near["left"], 65, "the blocks before the deadline, the next one included");
        assert!(due(&near, AUTO_WITHIN));
        assert!(!due(&v("deferred", 0, 1300), AUTO_WITHIN), "no deadline from the node: nothing by itself");
    }

    #[test]
    fn a_stressed_house_is_on_the_card_but_never_attests_by_itself() {
        // Stress starts only on a protested demand now: an attest won't lift it (security review of v0.4.6, M1).
        let s = v("stressed", 0, 865);
        assert!(due(&s, REMIND_WITHIN) && !due(&s, AUTO_WITHIN));
        assert!(!due(&v("insolvent", 0, 865), REMIND_WITHIN) && !due(&v("wounddown", 0, 865), REMIND_WITHIN));
    }

    #[test]
    fn no_attest_loops() {
        assert!(try_now(1424, 1300, None, false));
        let sent = Tried { height: 1424, txid: Some("t".into()) };
        assert!(!try_now(1430, 1300, Some(&sent), true), "not while the last one waits in the mempool");
        assert!(!try_now(1430, 1300, Some(&sent), false), "nor before RETRY_BLOCKS");
        assert!(try_now(1436, 1300, Some(&sent), false), "gone from the mempool and still not in a block: again");
        // In a block: its deadline moved on, and due() keeps it off until the new one comes near.
        assert!(try_now(1440, 1425, Some(&sent), false));
        assert!(!due(&v("deferred", 5400, 1425), AUTO_WITHIN));
    }

    /// Automatic attests kept the words' passphrase, and the wallet has since moved to the words' key: the round tries
    /// the key that passphrase gives, attests, and keeps the key, rather than turning automatic attests off.
    #[tokio::test]
    async fn a_wallet_moved_to_the_words_key_keeps_attesting() {
        let dir = crate::node::testnode::temp("attest-moved");
        let e = crate::seed::new_entropy();
        let hd = crate::seed::freebank_hd_seed(&e).unwrap();
        let id = crate::seed::key_id(&hd).unwrap();
        let sealed = crate::seed::seal(&e, &id, "pw", crate::seed::Kdf { m_kib: 64, t: 1, p: 1 }).unwrap();
        let path = crate::seed::seed_path(&dir);
        crate::seed::private_dir(path.parent().unwrap()).unwrap();
        crate::seed::write_private(&path, &sealed).unwrap();
        let key = crate::wallet_pass::key(&e, 0);
        let (k, hdid) = (key.to_string(), crate::seed::key_id_hex(&id));
        let pk = format!("02{}", "11".repeat(32));
        let (c, calls) = crate::rpc::stub::serve(move |m, p| match m {
            "getblockcount" => Ok(json!(100)),
            "listhouses" => Ok(json!([{"id": 7, "classid": "x", "effective_status": "deferred", "lastattestheight": 90,
                "attest_deadline": 378, "defer_silence_insolvent_height": 105, "partners": [{"pubkey": pk}]}])),
            "getaddressinfo" => Ok(json!({"ismine": true})),
            "listunspent" => Ok(json!([])),
            "getwalletinfo" => Ok(json!({"unlocked_until": 0, "hdmasterkeyid": hdid})),
            "walletpassphrase" if p[0] == json!(k) => Ok(Value::Null),
            "walletpassphrase" => Err((-14, "Error: The wallet passphrase entered was incorrect.".into())),
            "walletlock" => Ok(Value::Null),
            "attesthouse" => Ok(json!({"txid": "t1"})),
            _ => Err((-32601, "Method not found".into())),
        });
        let url = c.url().map(String::from);
        let mut c = c;
        let guard = RelockState::default();
        let state = AutoAttest::default();
        *state.kept.lock().unwrap() = Some(Kept { pass: Zeroizing::new("pw".into()), wallet: None, url, dir: Some(dir.clone()) });
        let done = round(&mut c, &guard, &state).await.unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].result, Ok(json!("t1")));
        assert_eq!(state.kept.lock().unwrap().as_ref().map(|k| k.pass.to_string()), Some(key.to_string()), "the key is kept");
        assert!(calls.lock().unwrap().iter().any(|(m, _)| m == "attesthouse"));
        // Neither the key nor the passphrase opens it: automatic attests go off, as before.
        *state.kept.lock().unwrap() = Some(Kept { pass: Zeroizing::new("other".into()), wallet: None, url: c.url().map(String::from), dir: Some(dir.clone()) });
        state.tried.lock().unwrap().clear();
        assert_eq!(round(&mut c, &guard, &state).await.unwrap_err(), ERR_PASS_CHANGED);
        assert!(state.kept.lock().unwrap().is_none());
    }

    /// A round that hasn't finished after STUCK is noticed, counted from when it started waiting for the wallet's
    /// client (held here, as a long screen action or a stuck call would); once it's done, or with automatic attests
    /// off, nothing is said.
    #[tokio::test]
    async fn a_round_that_doesnt_finish_is_noticed() {
        use std::time::Instant;
        let (c, calls) = crate::rpc::stub::serve(|m, _| match m {
            "getblockcount" => Ok(json!(100)),
            "listhouses" => Ok(json!([])),
            "listunspent" => Ok(json!([])),
            _ => Err((-32601, "Method not found".into())),
        });
        let url = c.url().map(String::from);
        let client = Arc::new(Mutex::new(c));
        let guard = RelockState::default();
        let state = Arc::new(AutoAttest::default());
        *state.kept.lock().unwrap() = Some(Kept { pass: Zeroizing::new("pw".into()), wallet: None, url, dir: None });
        let later = |m: u64| Instant::now() + Duration::from_secs(m * 60);
        assert_eq!(state.stuck_minutes(later(6)), None, "no round under way");
        let held = client.clone().lock_owned().await;
        let (cl, st) = (client.clone(), state.clone());
        let r = tokio::spawn(async move { timed_round(&cl, &guard, &st).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(state.stuck_minutes(Instant::now()), None, "not yet");
        assert_eq!(state.stuck_minutes(later(4)), None, "4 minutes is short of STUCK");
        assert_eq!(state.stuck_minutes(later(6)), Some(6));
        let a = crate::alerts::attest_stuck(&state, later(6)).expect("the banner's alert");
        assert_eq!((a.node, a.kind, a.minutes), ("freebank", "attest-stuck", Some(6)));
        let kept = state.kept.lock().unwrap().take();
        assert_eq!(state.stuck_minutes(later(6)), None, "automatic attests off");
        *state.kept.lock().unwrap() = kept;
        drop(held);
        assert!(tokio::time::timeout(Duration::from_secs(5), r).await.unwrap().unwrap().unwrap().is_empty());
        assert_eq!(calls.lock().unwrap()[0].0, "getblockcount", "the round ran once the client was free");
        assert_eq!(state.stuck_minutes(later(6)), None, "done");
    }

    /// Against a regtest node, by hand: a wallet with a passphrase that runs a suspended house near its deadline.
    /// FB_TEST_RPC=http://127.0.0.1:<port> FB_TEST_WALLET=<wallet> FB_TEST_PASS=<passphrase> FB_TEST_HOUSE=<id> \
    ///   cargo test --lib house_watch -- --ignored
    #[tokio::test]
    #[ignore]
    async fn a_round_attests_a_suspended_house_near_its_deadline() {
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k}"));
        let mut c = FreeBankClient::default();
        c.configure(&env("FB_TEST_RPC"), "t", "t");
        let wallet = env("FB_TEST_WALLET");
        let house: u64 = env("FB_TEST_HOUSE").parse().unwrap();
        let guard = RelockState::default();
        let state = AutoAttest::default();
        let keep = |pass: &str| Kept { pass: Zeroizing::new(pass.into()), wallet: Some(wallet.clone()), url: Some(env("FB_TEST_RPC")), dir: None };
        // The screens look at the node's default wallet: the round still runs on the kept one, and puts theirs back.
        c.set_wallet(None);
        assert!(round(&mut c, &guard, &state).await.unwrap().is_empty(), "nothing without the passphrase");
        *state.kept.lock().unwrap() = Some(keep("wrong"));
        assert_eq!(round(&mut c, &guard, &state).await.unwrap_err(), ERR_PASS_CHANGED);
        assert!(state.kept.lock().unwrap().is_none(), "a refused passphrase is dropped");
        *state.kept.lock().unwrap() = Some(keep(&env("FB_TEST_PASS")));
        let done = round(&mut c, &guard, &state).await.unwrap();
        assert_eq!(c.wallet(), None, "the screens' wallet is put back");
        assert_eq!(done.len(), 1, "one house due");
        assert_eq!(done[0].id, house);
        assert!(done[0].result.is_ok(), "{:?}", done[0].result);
        assert!(round(&mut c, &guard, &state).await.unwrap().is_empty(), "not again while it waits");
        c.set_wallet(Some(wallet.clone()));
        assert_eq!(wallet::status(&mut c).await.unwrap().unlocked_until, 0, "the wallet is locked again");
        // Another node: dropped.
        *state.kept.lock().unwrap() = Some(Kept { pass: Zeroizing::new("x".into()), wallet: Some(wallet), url: Some("http://elsewhere".into()), dir: None });
        assert_eq!(round(&mut c, &guard, &state).await.unwrap_err(), ERR_OTHER_NODE);
    }
}
