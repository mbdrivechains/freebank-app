//! The desktop side against the shared interop vectors (testdata/phone/kk-v1.json, a copy of
//! freebank-phone's relay/testvectors/kk-v1.json, written by the phone page's generator), and
//! pairing, revoke, the limit ledger, held sends (expiry, held.json, restarts) and phone sends from
//! an encrypted wallet, with a mocked node. `page_host` serves the real phone page over Nostr (ignored; it needs
//! FB_NOSTR_RELAY). The frames go on channels below `carrier::CH_BASE` here, straight into `handle_frame`, with no
//! Nostr key to bind: the link over Nostr itself is `tests/nostr_link.rs`.

use super::crypto::{self, Direction};
use super::*;
use p256::{PublicKey, SecretKey};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const VECTORS: &str = include_str!("../../testdata/phone/kk-v1.json");
const TO: &str = "XkPvjfFq8Hj9wy9Wq3pRr1sBdXJxZ5nT2m";
/// Another address the mock node calls valid (v0.2.8: a second destination).
const TO2: &str = "XqTBMbUvWWb6zKj2yuLV1m8nZr3Cu6uE7R";
/// The mock wallet's passphrase when it is encrypted.
const PASS: &str = "correct horse battery staple";
const LOCKED_MSG: &str = "Error: Please enter the wallet passphrase with walletpassphrase first.";
const WRONG_MSG: &str = "Error: The wallet passphrase entered was incorrect.";
const NOT_ENOUGH: &str = "Not enough sECX in your desktop wallet for this payment and its fee.";

// ----- mocks ---------------------------------------------------------------------------------

/// The node: a wallet with 1.5 sECX, three transactions, and optionally a passphrase. Its unlock
/// runs out by the harness clock, like Core's. Like freebankd (Core 0.16), an unlock that lands
/// on the moment the previous unlock's relock timer fires deadlocks it; the mock only notes it.
struct MockRpc {
    calls: Mutex<Vec<(String, Vec<Value>)>>,
    fail_send: AtomicBool,
    /// sendtoaddress sends, then no answer comes back (a dropped line).
    drop_send: AtomicBool,
    /// The next getwalletinfo answers as usual, then the unlock ends (it ran out in between).
    lock_after_look: AtomicBool,
    /// A gram-notes node (v0.7.1): getblockchaininfo says note_unit "mg".
    grams: AtomicBool,
    /// A node from v0.2.19: listmynotes answers with the wallet locked.
    notes_locked_ok: AtomicBool,
    /// The house rate gethousecapital gives (bid, ask and 30-day highest ask), sats per gram (0: none posted; Gold B).
    rate: AtomicU64,
    now: Arc<AtomicU64>,
    wallet: Mutex<MockWallet>,
    /// Hosted wallets (v0.2.8, tests/hosted.rs): a members-only house 5 run by this wallet, the wallets made for
    /// others, and the house's members (address, active).
    hosting: AtomicBool,
    hosted: Mutex<HashMap<String, MockWallet>>,
    members: Mutex<Vec<(String, bool)>>,
    /// Each hosted wallet's notes at house 5 (units) and sECX, as payments and moving home spend them.
    hosted_notes: Mutex<HashMap<String, u64>>,
    hosted_ecx: Mutex<HashMap<String, f64>>,
}

#[derive(Default)]
struct MockWallet {
    /// Some: encrypted with this passphrase.
    pass: Option<String>,
    /// getwalletinfo's txcount (3, like listtransactions) and hdmasterkeyid.
    txcount: u64,
    hd: Option<String>,
    unlocked_until: u64,
    /// When the relock timer of the last walletpassphrase fires (real time; walletlock leaves it).
    relock_due: Option<std::time::Instant>,
    deadlocked: bool,
}

impl MockRpc {
    fn new(now: Arc<AtomicU64>) -> Self {
        Self {
            calls: Mutex::default(),
            fail_send: AtomicBool::new(false),
            drop_send: AtomicBool::new(false),
            lock_after_look: AtomicBool::new(false),
            grams: AtomicBool::new(false),
            notes_locked_ok: AtomicBool::new(false),
            rate: AtomicU64::new(0),
            now,
            wallet: Mutex::new(MockWallet { txcount: 3, ..Default::default() }),
            hosting: AtomicBool::new(false),
            hosted: Mutex::default(),
            members: Mutex::default(),
            hosted_notes: Mutex::default(),
            hosted_ecx: Mutex::default(),
        }
    }

    /// Encrypt the wallet (or change its passphrase). It is locked after.
    fn encrypt(&self, pass: &str) {
        let mut w = self.wallet.lock().unwrap();
        w.pass = Some(pass.into());
        w.unlocked_until = 0;
    }

    fn unlock_until(&self, t: u64) {
        self.wallet.lock().unwrap().unlocked_until = t;
    }

    /// Can it pay right now?
    fn unlocked(&self) -> bool {
        let w = self.wallet.lock().unwrap();
        w.pass.is_none() || w.unlocked_until > self.now.load(Ordering::SeqCst)
    }

    fn sends(&self) -> Vec<Vec<Value>> {
        self.calls.lock().unwrap().iter().filter(|(m, _)| m == "sendtoaddress").map(|(_, p)| p.clone()).collect()
    }

    fn methods(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
    }

    fn params_of(&self, method: &str) -> Vec<Vec<Value>> {
        self.calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
    }

    fn forget_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    fn deadlocked(&self) -> bool {
        self.wallet.lock().unwrap().deadlocked
    }
}

impl Rpc for MockRpc {
    fn call<'a>(&'a self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, RpcFail>> {
        Box::pin(async move {
            let n = {
                let mut c = self.calls.lock().unwrap();
                c.push((method.to_string(), params.clone()));
                c.len()
            };
            let now = self.now.load(Ordering::SeqCst);
            let unencrypted = |m: &str| RpcFail::rpc(-15, format!("Error: running with an unencrypted wallet, but {m} was called."));
            match method {
                "getbalance" => Ok(json!(1.5)),
                "getunconfirmedbalance" => Ok(json!(0.0)),
                "getnewaddress" => Ok(json!(TO)),
                // TO, and the hosted wallets' own first addresses (v0.2.8).
                "validateaddress" => {
                    let hosted_first = self.hosted.lock().unwrap().values().any(|w| {
                        w.hd.as_deref().and_then(|h| hex::decode(h).ok()).and_then(|b| <[u8; 32]>::try_from(b).ok())
                            .is_some_and(|hd| params[0] == json!(crate::seed::address(&hd, false, 0).unwrap()))
                    });
                    let partner = crate::seed::p2pkh_address(&hex::decode(hosted::tests_partner_pubkey()).unwrap());
                    Ok(json!({"isvalid": params[0] == TO || params[0] == TO2 || hosted_first || params[0] == json!(partner)}))
                }
                "listtokenpools" => Ok(json!({"pools": []})),
                "gethousecapital" => {
                    let p = self.rate.load(Ordering::SeqCst);
                    let r = if p > 0 { json!(p) } else { Value::Null };
                    Ok(json!({"bid": r, "ask": r, "ask_30d_high": r, "rate_fresh": p > 0}))
                }
                "getblockchaininfo" => {
                    let mut i = json!({"blocks": 120, "headers": 120, "initialblockdownload": false});
                    if self.grams.load(Ordering::SeqCst) {
                        i["note_unit"] = json!("mg");
                    }
                    Ok(i)
                }
                // Oldest first, as Core lists them.
                "listtransactions" => Ok(json!([
                    {"txid": "aa", "category": "receive", "amount": 1.0, "confirmations": 3, "time": 5,
                     "address": "Xabc", "vout": 0, "walletconflicts": []},
                    {"txid": "bb", "category": "send", "amount": -0.2, "confirmations": 2, "time": 6,
                     "address": "Xdef", "vout": 1, "walletconflicts": []},
                    {"txid": "cc", "category": "receive", "amount": 0.7, "confirmations": 0, "time": 7,
                     "address": "Xghi", "vout": 0, "walletconflicts": []}
                ])),
                "getwalletinfo" => {
                    let mut w = self.wallet.lock().unwrap();
                    let mut info = json!({"walletname": "wallet.dat", "balance": 1.5, "keypoolsize": 1000, "txcount": w.txcount});
                    if let Some(hd) = &w.hd {
                        info["hdmasterkeyid"] = json!(hd);
                    }
                    if w.pass.is_some() {
                        info["unlocked_until"] = json!(if w.unlocked_until > now { w.unlocked_until } else { 0 });
                    }
                    if self.lock_after_look.swap(false, Ordering::SeqCst) {
                        w.unlocked_until = 0;
                    }
                    Ok(info)
                }
                "walletpassphrase" => {
                    let mut w = self.wallet.lock().unwrap();
                    match w.pass.clone() {
                        None => Err(unencrypted("walletpassphrase")),
                        Some(p) if params[0] != json!(p) => Err(RpcFail::rpc(-14, WRONG_MSG)),
                        Some(_) => {
                            let secs = params[1].as_u64().unwrap();
                            let at = std::time::Instant::now();
                            let near = Duration::from_millis(500);
                            if w.relock_due.is_some_and(|due| at + near >= due && at <= due + near) {
                                w.deadlocked = true;
                            }
                            w.relock_due = Some(at + Duration::from_secs(secs));
                            w.unlocked_until = now + secs;
                            Ok(Value::Null)
                        }
                    }
                }
                "walletlock" => {
                    let mut w = self.wallet.lock().unwrap();
                    if w.pass.is_none() {
                        return Err(unencrypted("walletlock"));
                    }
                    w.unlocked_until = 0;
                    Ok(Value::Null)
                }
                "sendtoaddress" => {
                    let locked = {
                        let w = self.wallet.lock().unwrap();
                        w.pass.is_some() && w.unlocked_until <= now
                    };
                    if locked {
                        Err(RpcFail::rpc(-13, LOCKED_MSG))
                    } else if self.fail_send.load(Ordering::SeqCst) {
                        Err(RpcFail::rpc(-6, "Insufficient funds"))
                    } else if self.drop_send.load(Ordering::SeqCst) {
                        Err(RpcFail::other("connection closed before message completed"))
                    } else {
                        Ok(json!(format!("txid-{n}")))
                    }
                }
                // House notes (v0.2.5): house 3 is open, house 4 suspended (10% a year on demands).
                "listmynotes" => {
                    let w = self.wallet.lock().unwrap();
                    if w.pass.is_some() && w.unlocked_until <= now && !self.notes_locked_ok.load(Ordering::SeqCst) {
                        return Err(RpcFail::rpc(-13, LOCKED_MSG));
                    }
                    Ok(json!([
                        {"house_id": 3, "units": 5_000_000, "demanded_units": 0, "coins": 2, "house_status": "o",
                         "redeemable": true, "redeemable_units": 5_000_000, "demandable": true},
                        {"house_id": 4, "units": 2_000_000, "demanded_units": 500_000, "coins": 1, "house_status": "d",
                         "redeemable": true, "redeemable_units": 500_000, "demandable": true}
                    ]))
                }
                "listhouses" => {
                    let mut l = json!([
                        {"id": 3, "classid": "Bank of Leith", "tier": 1, "effective_status": "open", "mintedunits": 90_000_000,
                         "attestedratiobps": 12_500, "lastattestreserves": 1.2, "lastattestheight": 110, "defer_interest_bps": 1000},
                        {"id": 4, "classid": "Ayr Bank", "tier": 1, "effective_status": "deferred", "mintedunits": 40_000_000,
                         "attestedratiobps": 6_000, "lastattestreserves": 0.24, "lastattestheight": 100, "defer_interest_bps": 1000}
                    ]);
                    if self.hosting.load(Ordering::SeqCst) {
                        l.as_array_mut().unwrap().push(json!(
                            {"id": 5, "classid": "Bank of the Stall", "tier": 1, "effective_status": "open", "type": "members",
                             "mintedunits": 10_000_000, "attestedratiobps": 12_000, "lastattestreserves": 0.1,
                             "lastattestheight": 115, "defer_interest_bps": 1000, "member_records": 1}));
                        l.as_array_mut().unwrap().push(json!(
                            {"id": 6, "classid": "Someone Else's", "tier": 1, "effective_status": "open", "type": "members",
                             "mintedunits": 1, "attestedratiobps": 12_000, "lastattestreserves": 0.1,
                             "lastattestheight": 115, "defer_interest_bps": 1000, "member_records": 0}));
                    }
                    Ok(l)
                }
                // House 5's partner key is this wallet's; house 6's isn't.
                "gethouse" => Ok(json!({"id": params[0], "partners": [
                    {"index": 0, "pubkey": if params[0] == json!(5) { hosted::tests_partner_pubkey() } else { "02".to_string() + &"11".repeat(32) },
                     "status": "active"}]})),
                "getaddressinfo" => Ok(json!({"address": params[0],
                    "ismine": params[0] == json!(crate::seed::p2pkh_address(&hex::decode(hosted::tests_partner_pubkey()).unwrap()))})),
                // In key order (here: by address), from `start` (inclusive), at most `count`.
                "listhousemembers" => {
                    let start = params.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let count = params.get(2).and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
                    let mut l: Vec<(String, bool)> = self.members.lock().unwrap().clone();
                    l.sort();
                    Ok(Value::Array(l.into_iter().filter(|(a, _)| *a >= start).take(count).map(|(a, on)| json!({"address": a, "active": on})).collect()))
                }
                "removehousemembers" => {
                    let gone: Vec<String> = params[1].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
                    self.members.lock().unwrap().iter_mut().filter(|m| gone.contains(&m.0)).for_each(|m| m.1 = false);
                    Ok(json!({"txid": format!("txid-{n}")}))
                }
                "addhousemembers" => {
                    let w = self.wallet.lock().unwrap();
                    if w.pass.is_some() && w.unlocked_until <= now {
                        return Err(RpcFail::rpc(-13, LOCKED_MSG));
                    }
                    drop(w);
                    for a in params[1].as_array().unwrap() {
                        self.members.lock().unwrap().push((a.as_str().unwrap().to_string(), false));
                    }
                    Ok(json!({"txid": format!("txid-{n}")}))
                }
                "transfernote" | "redeemnote" | "demandnote" => {
                    let locked = {
                        let w = self.wallet.lock().unwrap();
                        w.pass.is_some() && w.unlocked_until <= now
                    };
                    if locked {
                        Err(RpcFail::rpc(-13, LOCKED_MSG))
                    } else if self.fail_send.load(Ordering::SeqCst) {
                        Err(RpcFail::rpc(-4, "no single holder's coins sum exactly to the amount"))
                    } else {
                        Ok(json!({"txid": format!("txid-{n}")}))
                    }
                }
                _ => Err(RpcFail::rpc(-32601, "Method not found")),
            }
        })
    }

    /// Hosted wallets (v0.2.8): each its own encryption, unlock time and HD seed (from `sethdseed`'s WIF).
    fn call_in<'a>(&'a self, wallet: &'a str, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, RpcFail>> {
        Box::pin(async move {
            let n = {
                let mut c = self.calls.lock().unwrap();
                c.push((format!("{wallet}/{method}"), params.clone()));
                c.len()
            };
            let now = self.now.load(Ordering::SeqCst);
            let mut all = self.hosted.lock().unwrap();
            let w = all.get_mut(wallet).ok_or_else(|| RpcFail::rpc(-18, "Requested wallet does not exist or is not loaded"))?;
            let locked = w.pass.is_some() && w.unlocked_until <= now;
            let hd = || -> Option<[u8; 32]> { w.hd.as_deref().and_then(|h| hex::decode(h).ok()).and_then(|b| b.try_into().ok()) };
            match method {
                "getwalletinfo" => {
                    let mut info = json!({"walletname": wallet, "txcount": 0});
                    if let Some(hd) = hd() {
                        info["hdmasterkeyid"] = json!(crate::seed::key_id_hex(&crate::seed::key_id(&hd).unwrap()));
                    }
                    if w.pass.is_some() {
                        info["unlocked_until"] = json!(if locked { 0 } else { w.unlocked_until });
                    }
                    Ok(info)
                }
                "walletpassphrase" => match w.pass.clone() {
                    Some(p) if params[0] == json!(p) => {
                        w.unlocked_until = now + params[1].as_u64().unwrap();
                        Ok(Value::Null)
                    }
                    Some(_) => Err(RpcFail::rpc(-14, WRONG_MSG)),
                    None => Err(RpcFail::rpc(-15, "unencrypted")),
                },
                "walletlock" => {
                    w.unlocked_until = 0;
                    Ok(Value::Null)
                }
                "sethdseed" if locked => Err(RpcFail::rpc(-13, LOCKED_MSG)),
                "sethdseed" => {
                    let raw = bitcoin::base58::decode_check(params[1].as_str().unwrap()).unwrap();
                    w.hd = Some(hex::encode(&raw[1..33]));
                    Ok(Value::Null)
                }
                "getnewaddress" => Ok(json!(crate::seed::address(&hd().ok_or_else(|| RpcFail::rpc(-4, "no seed"))?, false, 0).unwrap())),
                "getaddressinfo" => {
                    let first = hd().map(|h| crate::seed::address(&h, false, 0).unwrap());
                    Ok(json!({"address": params[0], "ismine": first.is_some_and(|f| params[0] == json!(f))}))
                }
                "getbalance" => Ok(json!(*self.hosted_ecx.lock().unwrap().entry(wallet.to_string()).or_insert(0.25))),
                "getunconfirmedbalance" => Ok(json!(0.0)),
                "gettransaction" => Ok(json!({"txid": params[0], "confirmations": 1})),
                "listtransactions" => Ok(json!([])),
                "listmynotes" => {
                    let units = *self.hosted_notes.lock().unwrap().entry(wallet.to_string()).or_insert(7_000_000);
                    if units == 0 {
                        return Ok(json!([]));
                    }
                    Ok(json!([{"house_id": 5, "units": units, "demanded_units": 0, "house_status": "o",
                        "redeemable": true, "redeemable_units": units, "demandable": true}]))
                }
                "transfernote" | "redeemnote" | "sendtoaddress" if locked => Err(RpcFail::rpc(-13, LOCKED_MSG)),
                "transfernote" | "redeemnote" => {
                    let mut notes = self.hosted_notes.lock().unwrap();
                    let left = notes.entry(wallet.to_string()).or_insert(7_000_000);
                    *left = left.saturating_sub(params[1].as_u64().unwrap_or(0));
                    Ok(json!({"txid": format!("txid-{n}")}))
                }
                "sendtoaddress" => {
                    let mut ecx = self.hosted_ecx.lock().unwrap();
                    let left = ecx.entry(wallet.to_string()).or_insert(0.25);
                    // subtractfeefromamount (the move home's sweep) takes it all.
                    *left = if params.get(4) == Some(&json!(true)) { 0.0 } else { (*left - params[1].as_f64().unwrap_or(0.0)).max(0.0) };
                    Ok(json!(format!("txid-{n}")))
                }
                _ => Err(RpcFail::rpc(-32601, "Method not found")),
            }
        })
    }
}

#[derive(Default)]
struct MockEvents(Mutex<Vec<(String, Value)>>);

impl Events for MockEvents {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

impl MockEvents {
    fn named(&self, name: &str) -> Vec<Value> {
        self.0.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect()
    }
}

struct H {
    phone: Arc<Phone>,
    rx: mpsc::UnboundedReceiver<Value>,
    rpc: Arc<MockRpc>,
    ev: Arc<MockEvents>,
    now: Arc<AtomicU64>,
    dir: std::path::PathBuf,
}

impl Drop for H {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static N: AtomicU64 = AtomicU64::new(0);

fn temp_dir(what: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fb-phone-{what}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("phone")).unwrap();
    dir
}

#[tokio::test]
async fn a_send_the_node_took_without_answering_keeps_its_place_in_the_limit() {
    // v0.2.7: no answer of the node's own after the send was handed over: it may have gone out, so the phone's
    // allowance isn't given back, the phone hears so, and the desktop's list says so.
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.drop_send.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.04})).await;
    assert_eq!(r["err"], ERR_MAY_HAVE_GONE, "{r}");
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.06).abs() < 1e-12, "the allowance stays used");
    assert_eq!(h.phone.store.recent_sends(1)[0]["result"], "unknown");
    // A refusal of the node's own still gives it back.
    h.rpc.drop_send.store(false, Ordering::SeqCst);
    h.rpc.fail_send.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.04})).await;
    assert_eq!(r["err"], NOT_ENOUGH);
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.06).abs() < 1e-12);
}

fn harness(d: Option<&SecretKey>) -> H {
    let dir = temp_dir("test");
    if let Some(d) = d {
        std::fs::write(dir.join("phone/desktop.key"), hex::encode(d.to_bytes())).unwrap();
    }
    let now = Arc::new(AtomicU64::new(1_790_000_000));
    let rpc = Arc::new(MockRpc::new(now.clone()));
    let ev = Arc::new(MockEvents::default());
    let n2 = now.clone();
    let (phone, rx) = Phone::new(&dir, rpc.clone(), ev.clone(), Arc::new(move || n2.load(Ordering::SeqCst))).unwrap();
    H { phone, rx, rpc, ev, now, dir }
}

impl H {
    async fn next(&mut self) -> Value {
        // Long enough for an unlock that waits for the node's relock (RELOCK_MARGIN and more).
        tokio::time::timeout(Duration::from_secs(10), self.rx.recv()).await.expect("a frame").unwrap()
    }
    /// Feed a phone frame on `ch`.
    fn feed(&self, ch: u64, d: Value) {
        self.phone.handle_frame(json!({"ch": ch, "d": d}));
    }
    fn d_pub(&self) -> PublicKey {
        crypto::parse_pub(&self.phone.d_pub).unwrap()
    }
    fn at(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn later(&self, secs: u64) {
        self.now.fetch_add(secs, Ordering::SeqCst);
    }
    /// Quit and start the app again on the same folder, node and clock.
    fn restart(&mut self) {
        let n2 = self.now.clone();
        let (phone, rx) =
            Phone::new(&self.dir, self.rpc.clone(), self.ev.clone(), Arc::new(move || n2.load(Ordering::SeqCst))).unwrap();
        self.phone = phone;
        self.rx = rx;
    }
    /// Nothing more was sent to any phone.
    fn quiet(&mut self) -> bool {
        self.rx.try_recv().is_err()
    }
}

/// The phone, played in Rust.
struct Sim {
    p: SecretKey,
    ep: SecretKey,
    tx: Option<Direction>,
    rx: Option<Direction>,
}

impl Sim {
    fn new() -> Self {
        Self { p: crypto::random_secret(), ep: crypto::random_secret(), tx: None, rx: None }
    }
    /// The same phone (same device key), for a second session.
    fn twin(&self) -> Self {
        Self { p: self.p.clone(), ep: crypto::random_secret(), tx: None, rx: None }
    }
    fn p_pub(&self) -> String {
        crypto::pub_b64u(&self.p.public_key())
    }
    fn pair_frame(&self, d_pub: &PublicKey, c: &[u8], name: &str) -> Value {
        self.pair_frame_and_code(d_pub, c, name).0
    }
    /// The pair request, and the comparison code this phone shows for it.
    fn pair_frame_and_code(&self, d_pub: &PublicKey, c: &[u8], name: &str) -> (Value, String) {
        let e = crypto::random_secret();
        let k = crypto::pair_key(&e, d_pub, c);
        let n = [3u8; 12];
        let pt = json!({"p": self.p_pub(), "name": name}).to_string();
        let frame = json!({"t": "pair", "e": crypto::pub_b64u(&e.public_key()), "n": crypto::b64u(&n),
               "ct": crypto::b64u(&crypto::seal(&k, &n, pt.as_bytes()))});
        (frame, crypto::pair_code(d_pub, &self.p.public_key(), &e.public_key(), c))
    }
    fn hello(&mut self) -> Value {
        self.ep = crypto::random_secret();
        json!({"t": "hello", "p": self.p_pub(), "e": crypto::pub_b64u(&self.ep.public_key())})
    }
    /// `f` is the phone frame `{"t":"hello-ok",…}`.
    fn hello_ok(&mut self, d_pub: &PublicKey, f: &Value) {
        assert_eq!(f["t"], "hello-ok", "{f}");
        let ed = crypto::parse_pub(f["e"].as_str().unwrap()).unwrap();
        let (k_pd, k_dp) = crypto::phone_session_keys(&self.p, &self.ep, d_pub, &ed);
        self.tx = Some(Direction::new(k_pd));
        self.rx = Some(Direction::new(k_dp));
    }
    fn req(&mut self, id: u64, m: &str, a: Value) -> Value {
        let pt = json!({"id": id, "m": m, "a": a}).to_string();
        json!({"t": "m", "ct": crypto::b64u(&self.tx.as_mut().unwrap().seal(pt.as_bytes()))})
    }
    /// `f` is the phone frame `{"t":"m",…}`.
    fn open(&mut self, f: &Value) -> Value {
        assert_eq!(f["t"], "m", "{f}");
        let ct = crypto::unb64u(f["ct"].as_str().unwrap()).unwrap();
        serde_json::from_slice(&self.rx.as_mut().unwrap().open(&ct).unwrap()).unwrap()
    }
}

fn code_of(url: &str) -> Vec<u8> {
    let frag = url.split("#pair=").nth(1).unwrap();
    let link: Value = serde_json::from_slice(&crypto::unb64u(frag).unwrap()).unwrap();
    crypto::unb64u(link["c"].as_str().unwrap()).unwrap()
}

/// A session for an already paired `sim` on channel `ch`.
async fn session(h: &mut H, sim: &mut Sim, ch: u64) {
    let hello = sim.hello();
    h.feed(ch, hello);
    let ok = h.next().await;
    assert_eq!(ok["ch"], ch);
    sim.hello_ok(&h.d_pub(), &ok["d"]);
}

/// Pair `sim` on channel `ch` (allowing it) and open a session on it.
/// The one pair request waiting, allowed.
fn allow_the_one(h: &H) {
    let asks = h.phone.pair_pending();
    assert_eq!(asks.len(), 1, "one pair request waiting");
    h.phone.pair_answer(&asks[0].id, true).unwrap();
}

async fn paired(h: &mut H, sim: &mut Sim, ch: u64) {
    let (url, _) = h.phone.pair_start().unwrap();
    h.feed(ch, sim.pair_frame(&h.d_pub(), &code_of(&url), "Test phone"));
    allow_the_one(h);
    assert_eq!(h.next().await["d"]["t"], "paired");
    session(h, sim, ch).await;
}

/// Send a request on `ch` and open the reply.
async fn ask(h: &mut H, sim: &mut Sim, ch: u64, id: u64, m: &str, a: Value) -> Value {
    let f = sim.req(id, m, a);
    h.feed(ch, f);
    let r = h.next().await;
    assert_eq!(r["ch"], ch);
    sim.open(&r["d"])
}

async fn limit_left(h: &mut H, sim: &mut Sim, ch: u64) -> f64 {
    ask(h, sim, ch, 999, "status", json!({})).await["ok"]["limit_left"].as_f64().unwrap()
}

fn pass(s: &str) -> Option<Zeroizing<String>> {
    Some(Zeroizing::new(s.to_string()))
}

// ----- the shared vectors --------------------------------------------------------------------

fn vkey(v: &Value, name: &str) -> SecretKey {
    let label = v["keys"][name]["scalar_label"].as_str().unwrap();
    let k = SecretKey::from_slice(&crypto::sha256(label.as_bytes())).unwrap();
    assert_eq!(crypto::pub_b64u(&k.public_key()), v["keys"][name]["pub"], "pub of {name}");
    k
}

fn b(v: &Value) -> Vec<u8> {
    crypto::unb64u(v.as_str().unwrap()).unwrap()
}

fn k32(v: &Value) -> [u8; 32] {
    b(v).try_into().unwrap()
}

/// The pairing vector's comparison code (`pair.sas`), which also matches the value computed for
/// these keys with Python's hashlib, separately from this code, before the vectors carried it:
/// SHA-256("fb-pair-sas-v1" || D || P || E || C) = 821a4951…, 0x821a4951 mod 10^6 = 760785.
fn vector_code(v: &Value) -> String {
    let sas = &v["pair"]["sas"];
    assert_eq!(sas["display"], "760 785");
    assert_eq!(sas["code"].as_str().unwrap(), sas["display"].as_str().unwrap().replace(' ', ""));
    sas["display"].as_str().unwrap().to_string()
}

#[test]
fn vectors_crypto() {
    let v: Value = serde_json::from_str(VECTORS).unwrap();
    let (d, p, e, ep, ed) = (vkey(&v, "D"), vkey(&v, "P"), vkey(&v, "E"), vkey(&v, "eP"), vkey(&v, "eD"));

    // Pairing: the desktop's key, and the phone's ciphertext opens to its plaintext.
    let c = b(&v["pair"]["c"]);
    assert_eq!(crypto::b64u(&crypto::ecdh(&d, &e.public_key())), v["pair"]["ecdh"]);
    let k = crypto::pair_key(&d, &e.public_key(), &c);
    assert_eq!(crypto::b64u(&k), v["pair"]["k"]);
    let n: [u8; 12] = b(&v["pair"]["nonce"]).try_into().unwrap();
    let pt = crypto::open(&k, &n, &b(&v["pair"]["ct"])).unwrap();
    assert_eq!(String::from_utf8(pt.clone()).unwrap(), v["pair"]["plaintext"]);
    assert_eq!(crypto::b64u(&crypto::seal(&k, &n, &pt)), v["pair"]["ct"]);
    // The comparison code (P1) from D_pub, P_pub, E_pub and C.
    assert_eq!(crypto::pair_code(&d.public_key(), &p.public_key(), &e.public_key(), &c), vector_code(&v));

    // Session: dh terms, th, keys.
    let s = &v["session"];
    assert_eq!(crypto::b64u(&crypto::ecdh(&ed, &ep.public_key())), s["dh1"]);
    assert_eq!(crypto::b64u(&crypto::ecdh(&d, &ep.public_key())), s["dh2"]);
    assert_eq!(crypto::b64u(&crypto::ecdh(&ed, &p.public_key())), s["dh3"]);
    let th = crypto::transcript_hash(&p.public_key(), &d.public_key(), &ep.public_key(), &ed.public_key());
    assert_eq!(crypto::b64u(&th), s["th"]);
    let (k_pd, k_dp) = crypto::desktop_session_keys(&d, &ed, &p.public_key(), &ep.public_key());
    assert_eq!(crypto::b64u(&k_pd), s["k_pd"]);
    assert_eq!(crypto::b64u(&k_dp), s["k_dp"]);

    // Framing, both directions, counters from 0.
    let mut rx = Direction::new(k32(&s["k_pd"]));
    for m in s["phone_to_desktop"].as_array().unwrap() {
        assert_eq!(crypto::b64u(&crypto::counter_nonce(m["counter"].as_u64().unwrap())), m["nonce"]);
        let pt = rx.open(&b(&m["ct"])).unwrap();
        assert_eq!(String::from_utf8(pt).unwrap(), m["plaintext"]);
    }
    let mut tx = Direction::new(k_dp);
    for m in s["desktop_to_phone"].as_array().unwrap() {
        let ct = tx.seal(m["plaintext"].as_str().unwrap().as_bytes());
        assert_eq!(crypto::b64u(&ct), m["ct"]);
    }
}

/// The same vectors through the desktop's own frame handling: pair frame, hello, first requests.
#[tokio::test]
async fn vectors_through_the_desktop() {
    let v: Value = serde_json::from_str(VECTORS).unwrap();
    let (d, ed) = (vkey(&v, "D"), vkey(&v, "eD"));
    let mut h = harness(Some(&d));
    assert_eq!(h.phone.d_pub, v["room"]["d_pub"]);

    h.phone.test_code(b(&v["pair"]["c"]).try_into().unwrap());
    h.feed(4, v["pair"]["frame"].clone());
    let asks = h.ev.named(EV_PAIR);
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0]["name"], "iPhone");
    assert_eq!(asks[0]["code"], vector_code(&v), "the comparison code the phone shows");
    allow_the_one(&h);
    assert_eq!(h.next().await, json!({"ch": 4, "d": {"t": "paired"}}));

    let s = &v["session"];
    let p = crypto::parse_pub(s["hello"]["p"].as_str().unwrap()).unwrap();
    let ep = crypto::parse_pub(s["hello"]["e"].as_str().unwrap()).unwrap();
    let dev = store::Device::id_for(&p);
    h.phone.accept_hello(4, &dev, &p, &ep, &ed);
    assert_eq!(h.next().await, json!({"ch": 4, "d": s["hello_ok"]}));

    // The vector's first request is `balance`; the mock node has 1.5 confirmed, 0 pending.
    h.feed(4, s["phone_to_desktop"][0]["frame"].clone());
    let f = h.next().await;
    let mut rx = Direction::new(k32(&s["k_dp"]));
    let got: Value = serde_json::from_slice(&rx.open(&b(&f["d"]["ct"])).unwrap()).unwrap();
    let want: Value = serde_json::from_str(s["desktop_to_phone"][0]["plaintext"].as_str().unwrap()).unwrap();
    assert_eq!(got["id"], want["id"]);
    assert_eq!(got["ok"]["confirmed"].as_f64(), want["ok"]["confirmed"].as_f64());
    assert_eq!(got["ok"]["pending"].as_f64(), want["ok"]["pending"].as_f64());

    // The second is a send to a made-up address: refused, under counter 1.
    h.feed(4, s["phone_to_desktop"][1]["frame"].clone());
    let f = h.next().await;
    let got: Value = serde_json::from_slice(&rx.open(&b(&f["d"]["ct"])).unwrap()).unwrap();
    assert_eq!(got["id"], 2);
    assert!(got["err"].is_string());
    assert!(h.rpc.sends().is_empty());
}

// ----- pairing -------------------------------------------------------------------------------

fn link_of(url: &str) -> Value {
    serde_json::from_slice(&crypto::unb64u(url.split("#pair=").nth(1).unwrap()).unwrap()).unwrap()
}

#[tokio::test]
async fn pairing_url_shape() {
    let h = harness(None);
    // On the phone page at app.ecxfreebank.com, naming the Nostr relays and this desktop's Nostr key (v2; v1 named the
    // old relay and its room, until v0.6.8).
    let (url, exp) = h.phone.pair_start().unwrap();
    assert!(url.starts_with("https://app.ecxfreebank.com/#pair="), "{url}");
    assert_eq!(exp, h.at() + PAIR_TTL_SECS);
    let link = link_of(&url);
    assert_eq!(link["v"], 2);
    assert_eq!(link["r"], json!(store::DEFAULT_NOSTR_RELAYS));
    assert_eq!(link["n"], h.phone.nkey.pubkey());
    assert_eq!(link["d"], h.phone.d_pub.as_str());
    assert_eq!(link["x"], exp);
    assert!(link.get("relay").is_none() && link.get("room").is_none(), "{link}");
    assert_eq!(code_of(&url).len(), 16);
    assert!(h.phone.nostr_wanted(), "an open pairing wants the link");
    // A config written before v0.6.8 still loads: its relay URL is no longer read.
    std::fs::write(h.dir.join("phone/config.json"), r#"{"relay_url":"wss://relay.example.org/ws","page_url":"https://p.example"}"#).unwrap();
    assert_eq!(h.phone.store.load_config().page_url, "https://p.example");
}

#[tokio::test]
async fn pairing_expires() {
    let mut h = harness(None);
    let sim = Sim::new();
    let (url, _) = h.phone.pair_start().unwrap();
    h.later(PAIR_TTL_SECS);
    assert!(!h.phone.nostr_wanted(), "an expired pairing doesn't keep the link up");
    h.feed(1, sim.pair_frame(&h.d_pub(), &code_of(&url), "late"));
    assert_eq!(h.next().await, json!({"ch": 1, "d": {"t": "pair-refused"}}));
    assert!(h.ev.named(EV_PAIR).is_empty());
    assert!(h.phone.pair_pending().is_empty());
    assert!(h.phone.pair_answer("nope", true).is_err());
}

/// P1: whoever saw the QR code can ask too. Each request waits with its own comparison code; the
/// owner allows the one their phone shows, and that refuses the rest and spends the code.
#[tokio::test]
async fn pairing_shows_each_request_with_its_own_code() {
    let mut h = harness(None);
    let (intruder, owner) = (Sim::new(), Sim::new());
    let (url, _) = h.phone.pair_start().unwrap();
    let c = code_of(&url);
    let (f1, intruder_code) = intruder.pair_frame_and_code(&h.d_pub(), &c, "Owner's iPhone");
    let (f2, owner_code) = owner.pair_frame_and_code(&h.d_pub(), &c, "Owner's iPhone");
    h.feed(1, f1);
    h.feed(2, f2);
    assert!(h.quiet(), "both wait for the desktop");
    let asks = h.phone.pair_pending();
    assert_eq!(asks.len(), 2);
    assert_eq!(asks.iter().map(|a| a.code.clone()).collect::<Vec<_>>(), [intruder_code.clone(), owner_code.clone()]);
    assert_ne!(asks[0].id, asks[1].id);
    assert_eq!(h.ev.named(EV_PAIR).len(), 2);
    assert_eq!(h.ev.named(EV_PAIR)[1]["code"], owner_code.as_str());
    // The names can't tell them apart; the codes can.
    let mine = asks.iter().find(|a| a.code == owner_code).unwrap();
    h.phone.pair_answer(&mine.id, true).unwrap();
    let mut got = HashMap::new();
    for _ in 0..2 {
        let f = h.next().await;
        got.insert(f["ch"].as_u64().unwrap(), f["d"].clone());
    }
    assert_eq!(got[&2], json!({"t": "paired"}));
    assert_eq!(got[&1], json!({"t": "pair-refused"}), "the rest are refused");
    assert!(h.phone.pair_pending().is_empty());
    let devs = h.phone.devices();
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].p_pub, owner.p_pub());
    assert_eq!(devs[0].limit_sats, store::DEFAULT_LIMIT_SATS);
    assert_eq!(h.phone.store.load_devices().devices.len(), 1, "stored on disk");
    // The code is spent.
    h.feed(3, intruder.pair_frame(&h.d_pub(), &c, "again"));
    assert_eq!(h.next().await, json!({"ch": 3, "d": {"t": "pair-refused"}}));
    assert!(h.phone.pair_pending().is_empty());
    assert!(intruder_code != owner_code || intruder.p_pub() != owner.p_pub());
}

#[tokio::test]
async fn pair_requests_are_bounded_and_one_per_channel() {
    let mut h = harness(None);
    let (url, _) = h.phone.pair_start().unwrap();
    let c = code_of(&url);
    let sim = Sim::new();
    // A second request on the same channel replaces the first.
    h.feed(1, sim.pair_frame(&h.d_pub(), &c, "first"));
    h.feed(1, sim.pair_frame(&h.d_pub(), &c, "second"));
    let asks = h.phone.pair_pending();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].name, "second");
    for ch in 2..(MAX_ASKS as u64 + 1) {
        h.feed(ch, Sim::new().pair_frame(&h.d_pub(), &c, "more"));
    }
    assert_eq!(h.phone.pair_pending().len(), MAX_ASKS);
    assert!(h.quiet());
    h.feed(99, Sim::new().pair_frame(&h.d_pub(), &c, "one too many"));
    assert_eq!(h.next().await, json!({"ch": 99, "d": {"t": "pair-refused"}}));
    assert_eq!(h.phone.pair_pending().len(), MAX_ASKS);
}

#[tokio::test]
async fn pair_requests_end_with_their_code() {
    let mut h = harness(None);
    let (url, _) = h.phone.pair_start().unwrap();
    h.feed(1, Sim::new().pair_frame(&h.d_pub(), &code_of(&url), "slow"));
    assert!(h.phone.nostr_wanted());
    // A new code: requests for the old one are refused.
    let (url2, _) = h.phone.pair_start().unwrap();
    assert_eq!(h.next().await, json!({"ch": 1, "d": {"t": "pair-refused"}}));
    assert!(h.phone.pair_pending().is_empty());
    h.feed(2, Sim::new().pair_frame(&h.d_pub(), &code_of(&url), "old code"));
    assert_eq!(h.next().await, json!({"ch": 2, "d": {"t": "pair-refused"}}));
    // The code's 5 minutes run out: the request waiting on it is refused.
    h.feed(3, Sim::new().pair_frame(&h.d_pub(), &code_of(&url2), "late"));
    let id = h.phone.pair_pending()[0].id.clone();
    h.later(PAIR_TTL_SECS - 1);
    h.phone.expire();
    assert_eq!(h.phone.pair_pending().len(), 1, "not yet");
    // (Meanwhile the refused phones' channels sat idle, and are closed.)
    let mut closed = vec![h.next().await, h.next().await];
    closed.sort_by_key(|f| f["ch"].as_u64());
    assert_eq!(closed, [json!({"t": "close", "ch": 1}), json!({"t": "close", "ch": 2})]);
    h.later(1);
    // Answering after the time is up refuses it too.
    assert!(h.phone.pair_answer(&id, true).is_err());
    assert_eq!(h.next().await, json!({"ch": 3, "d": {"t": "pair-refused"}}));
    assert!(h.phone.devices().is_empty());
    h.feed(4, Sim::new().pair_frame(&h.d_pub(), &code_of(&url2), "later still"));
    assert_eq!(h.next().await, json!({"ch": 4, "d": {"t": "pair-refused"}}));
    h.feed(5, Sim::new().pair_frame(&h.d_pub(), &code_of(&url2), "expired"));
    h.phone.expire();
    assert!(h.phone.pair_pending().is_empty());
}

#[tokio::test]
async fn pairing_wrong_code_and_deny() {
    let mut h = harness(None);
    let sim = Sim::new();
    let (url, _) = h.phone.pair_start().unwrap();
    // Wrong code: refused, and the right code still works.
    h.feed(1, sim.pair_frame(&h.d_pub(), &[0u8; 16], "x"));
    assert_eq!(h.next().await["d"]["t"], "pair-refused");
    h.feed(2, sim.pair_frame(&h.d_pub(), &code_of(&url), "Mallory\u{7}'s phone with a very long name indeed, far too long"));
    let ask = h.phone.pair_pending().pop().unwrap();
    assert!(!ask.name.contains('\u{7}') && ask.name.chars().count() <= NAME_MAX);
    h.phone.pair_answer(&ask.id, false).unwrap();
    assert_eq!(h.next().await, json!({"ch": 2, "d": {"t": "pair-refused"}}));
    assert!(h.phone.devices().is_empty());
    // Denying one request leaves the code for the phone the owner is holding.
    let owner = Sim::new();
    h.feed(3, owner.pair_frame(&h.d_pub(), &code_of(&url), "mine"));
    assert!(h.quiet());
    allow_the_one(&h);
    assert_eq!(h.next().await, json!({"ch": 3, "d": {"t": "paired"}}));
    assert_eq!(h.phone.devices()[0].name, "mine");
}

#[tokio::test]
async fn pairing_phone_leaves_before_the_answer() {
    let mut h = harness(None);
    let sim = Sim::new();
    let (url, _) = h.phone.pair_start().unwrap();
    h.feed(5, sim.pair_frame(&h.d_pub(), &code_of(&url), "gone"));
    let id = h.phone.pair_pending()[0].id.clone();
    h.phone.handle_frame(json!({"t": "closed", "ch": 5}));
    assert!(h.phone.pair_pending().is_empty());
    assert!(h.phone.pair_answer(&id, true).is_err());
    assert!(h.phone.devices().is_empty());
    assert!(h.quiet());
    // The code still works for a phone that is still there.
    h.feed(6, sim.pair_frame(&h.d_pub(), &code_of(&url), "back"));
    allow_the_one(&h);
    assert_eq!(h.next().await, json!({"ch": 6, "d": {"t": "paired"}}));
}

/// P5: a channel that hasn't completed hello or a pair request within 30 seconds of its first
/// frame is closed, so a stranger with the room id can't hold the room's phone slots.
#[tokio::test]
async fn idle_channels_are_closed_after_30_seconds() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    // A stranger's hello (an unknown key) is denied; garbage gets nothing.
    let mut stranger = Sim::new();
    let hello = stranger.hello();
    h.feed(9, hello);
    assert_eq!(h.next().await, json!({"ch": 9, "d": {"t": "denied"}}));
    h.feed(10, json!({"t": "nonsense"}));
    // More frames don't restart the clock.
    h.later(20);
    let hello = stranger.hello();
    h.feed(9, hello);
    assert_eq!(h.next().await["d"]["t"], "denied");
    h.later(IDLE_CHANNEL_SECS - 21);
    h.phone.expire();
    assert!(h.quiet(), "not yet");
    h.later(1);
    h.phone.expire();
    let mut closed = vec![h.next().await, h.next().await];
    closed.sort_by_key(|f| f["ch"].as_u64());
    assert_eq!(closed, [json!({"t": "close", "ch": 9}), json!({"t": "close", "ch": 10})]);
    h.phone.expire();
    assert!(h.quiet(), "once");
    assert!(h.phone.online(&h.phone.devices()[0].id), "the paired phone's session stays");

    // A waiting pair request keeps its channel while it waits; once answered, 30 s to go.
    let (url, _) = h.phone.pair_start().unwrap();
    h.feed(11, Sim::new().pair_frame(&h.d_pub(), &code_of(&url), "waiting"));
    h.later(60);
    h.phone.expire();
    assert!(h.quiet());
    let id = h.phone.pair_pending()[0].id.clone();
    h.phone.pair_answer(&id, false).unwrap();
    assert_eq!(h.next().await, json!({"ch": 11, "d": {"t": "pair-refused"}}));
    h.later(IDLE_CHANNEL_SECS);
    h.phone.expire();
    assert_eq!(h.next().await, json!({"t": "close", "ch": 11}));

    // A session that ends (a bad frame) gives its channel 30 s to say hello again.
    h.feed(1, json!({"t": "m", "ct": "AAAA"}));
    assert_eq!(h.next().await, json!({"ch": 1, "d": {"t": "closed"}}));
    h.later(IDLE_CHANNEL_SECS - 1);
    session(&mut h, &mut sim, 1).await;
    h.later(5);
    h.phone.expire();
    assert!(h.quiet(), "a hello in time keeps it");
    // A channel the relay says is gone is forgotten.
    h.feed(12, json!({"t": "nonsense"}));
    h.phone.handle_frame(json!({"t": "closed", "ch": 12}));
    h.later(IDLE_CHANNEL_SECS);
    h.phone.expire();
    assert!(h.quiet());
}

/// P6: names are shown and stored without control, bidirectional or zero-width characters, and
/// at most 40 characters long.
#[test]
fn device_names_are_cleaned() {
    assert_eq!(clean_name("  Mum's iPhone  "), "Mum's iPhone");
    // A right-to-left override can make a name read as another; zero-width ones hide in it.
    assert_eq!(clean_name("Evil\u{202E}enohPi"), "EvilenohPi");
    assert_eq!(clean_name("i\u{200B}Ph\u{200D}one\u{FEFF}\u{2066}x\u{2069}\u{200E}\u{061C}"), "iPhonex");
    assert_eq!(clean_name("line\nbreak\u{7}\u{0}\u{85}"), "linebreak");
    assert_eq!(clean_name("a\u{2028}b\u{E0041}c\u{00AD}d\u{2060}"), "abcd");
    assert_eq!(clean_name(&"x".repeat(50)).chars().count(), NAME_MAX);
    // Counted in characters, not bytes, and trimmed after the cut.
    assert_eq!(clean_name(&"ü".repeat(45)), "ü".repeat(40));
    assert_eq!(clean_name(&format!("{} y", "x".repeat(39))), "x".repeat(39));
    assert_eq!(clean_name("\u{202E}\u{200B} \n"), "Phone");
    // Accents and emoji stay.
    assert_eq!(clean_name("Zoë's 📱"), "Zoë's 📱");
}

#[tokio::test]
async fn names_are_cleaned_before_they_are_shown_or_stored() {
    let mut h = harness(None);
    let (url, _) = h.phone.pair_start().unwrap();
    let dirty = format!("Bank\u{202E}lagel\u{200B} {}", "y".repeat(60));
    h.feed(1, Sim::new().pair_frame(&h.d_pub(), &code_of(&url), &dirty));
    let ask = h.phone.pair_pending().pop().unwrap();
    assert_eq!(ask.name, clean_name(&dirty));
    assert!(!ask.name.contains('\u{202E}') && ask.name.chars().count() <= NAME_MAX);
    assert_eq!(h.ev.named(EV_PAIR)[0]["name"], ask.name.as_str());
    allow_the_one(&h);
    assert_eq!(h.phone.store.load_devices().devices[0].name, clean_name(&dirty));
    // A name stored before this cleaning is cleaned when it is loaded.
    let mut devs = h.phone.store.load_devices();
    devs.devices[0].name = "Old\u{202E}name".into();
    h.phone.store.save_devices(&devs).unwrap();
    h.restart();
    assert_eq!(h.phone.devices()[0].name, "Oldname");
}

// ----- sessions and revoke -------------------------------------------------------------------

#[tokio::test]
async fn receive_waits_until_a_new_wallet_is_protected() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 7).await;
    // A new wallet (no transactions yet) without its passphrase and recovery words: no address,
    // and none is made.
    h.rpc.wallet.lock().unwrap().txcount = 0;
    let r = ask(&mut h, &mut sim, 7, 1, "receive", json!({})).await;
    assert_eq!(r, json!({"id": 1, "err": crate::recovery::WALLET_NOT_SET_UP}));
    assert!(!h.rpc.methods().contains(&"getnewaddress".to_string()));
    // A passphrase alone isn't enough: FreeBank's words must give its seed.
    h.rpc.encrypt(PASS);
    let r = ask(&mut h, &mut sim, 7, 2, "receive", json!({})).await;
    assert_eq!(r["err"], json!(crate::recovery::WALLET_NOT_SET_UP));
    // Protected: the words saved in the app's folder give the seed the wallet has.
    let e = crate::seed::new_entropy();
    let id = crate::seed::key_id(&crate::seed::freebank_hd_seed(&e).unwrap()).unwrap();
    let quick = crate::seed::Kdf { m_kib: 64, t: 1, p: 1 };
    crate::seed::write_private(&crate::seed::seed_path(&h.dir), &crate::seed::seal(&e, &id, PASS, quick).unwrap()).unwrap();
    h.rpc.wallet.lock().unwrap().hd = Some(crate::seed::key_id_hex(&id));
    let r = ask(&mut h, &mut sim, 7, 3, "receive", json!({})).await;
    assert_eq!(r, json!({"id": 3, "ok": {"address": TO, "members": []}}));
    // An older wallet without protection (it has transactions) still gives addresses.
    let mut h2 = harness(None);
    let mut sim2 = Sim::new();
    paired(&mut h2, &mut sim2, 7).await;
    let r = ask(&mut h2, &mut sim2, 7, 1, "receive", json!({})).await;
    assert_eq!(r, json!({"id": 1, "ok": {"address": TO, "members": []}}));
}

#[tokio::test]
async fn unknown_phone_is_denied() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let hello = sim.hello();
    h.feed(1, hello);
    assert_eq!(h.next().await, json!({"ch": 1, "d": {"t": "denied"}}));
    // A message with no session: closed.
    h.feed(1, json!({"t": "m", "ct": "AAAA"}));
    assert_eq!(h.next().await, json!({"ch": 1, "d": {"t": "closed"}}));
}

#[tokio::test]
async fn door_methods_and_replay() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 7).await;
    let id = h.phone.devices()[0].id.clone();
    assert!(h.phone.online(&id));

    let r = ask(&mut h, &mut sim, 7, 1, "receive", json!({})).await;
    assert_eq!(r, json!({"id": 1, "ok": {"address": TO, "members": []}}));

    let r = ask(&mut h, &mut sim, 7, 2, "history", json!({"count": 500})).await;
    assert_eq!(r["ok"][0]["txid"], "cc");
    assert!(r["ok"][0].get("vout").is_none(), "only the listed fields");
    let lt = h.rpc.params_of("listtransactions")[0].clone();
    assert_eq!(lt, vec![json!("*"), json!(50)], "count capped at 50");

    let r = ask(&mut h, &mut sim, 7, 3, "status", json!({})).await;
    assert_eq!(
        r["ok"],
        json!({"blocks": 120, "synced": true, "limit_left": 0.1, "face_id": false, "face_id_sends": false, "credit": true, "add_asks": false,
               "block_wait": crate::network::current().block_wait, "note_unit": "sat"})
    );

    let r = ask(&mut h, &mut sim, 7, 4, "dumpprivkey", json!({})).await;
    assert_eq!(r, json!({"id": 4, "err": "unknown method"}));

    // A replayed frame (an old counter) ends the session.
    let f = sim.req(5, "balance", json!({}));
    h.feed(7, f.clone());
    sim.open(&h.next().await["d"]);
    h.feed(7, f);
    assert_eq!(h.next().await, json!({"ch": 7, "d": {"t": "closed"}}));
    assert!(!h.phone.online(&id));
    // A fresh hello works again.
    session(&mut h, &mut sim, 7).await;
    assert_eq!(ask(&mut h, &mut sim, 7, 6, "balance", json!({})).await["id"], 6);
    assert!(h.phone.devices()[0].last_seen.is_some());
}

#[tokio::test]
async fn history_is_newest_first() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 1, "history", json!({"count": 10})).await;
    let list = r["ok"].as_array().unwrap();
    let txids: Vec<&str> = list.iter().map(|t| t["txid"].as_str().unwrap()).collect();
    assert_eq!(txids, ["cc", "bb", "aa"], "the FreeBank node lists oldest first; the phone gets newest first");
    let times: Vec<u64> = list.iter().map(|t| t["time"].as_u64().unwrap()).collect();
    assert!(times.windows(2).all(|w| w[0] >= w[1]));
    assert_eq!(list[1], json!({"txid": "bb", "category": "send", "amount": -0.2, "confirmations": 2, "time": 6, "address": "Xdef", "kind": null}));
}

#[test]
fn coinbase_lines_say_what_they_are() {
    // v0.7.12 (ux's FRICTION 57): as the desktop's History tells them apart, by the address's label.
    let line = |c: &str, amount: f64, label: &str| coinbase_kind(&json!({"category": c, "amount": amount, "label": label}));
    assert_eq!(line("immature", 0.5, "sidechain"), json!("deposit"));
    assert_eq!(line("generate", 0.5, "sidechain"), json!("deposit"));
    assert_eq!(line("generate", 0.1, "withdrawal refund"), json!("refund"));
    assert_eq!(line("generate", 0.0, ""), json!("won"));
    assert_eq!(line("orphan", 0.0, "sidechain"), json!("won"));
    assert_eq!(line("receive", 0.5, "sidechain"), Value::Null);
    assert_eq!(line("send", -0.5, ""), Value::Null);
}

#[test]
fn a_note_receipt_keeps_its_name_after_its_coin_is_passed_on() {
    // ux, 12-03: "Received uxtest's notes +10 g" became "+0.00001" once 5 g of it was paid on.
    let dir = std::env::temp_dir().join(format!("fb-phone-receipts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = store::Store::new(&dir);
    let held = json!([{"house_id": 4, "txid": "aa", "vout": 1, "units": 6000}, {"house_id": 4, "txid": "aa", "vout": 2, "units": 4000}]);
    let c = super::remember_receipts(&store, "", &held);
    assert_eq!(c, json!([{"txid": "aa", "house_id": 4, "units": 10_000}]));
    // Paid on: aa's coins are gone, the change sits in the send "bb".
    let c = super::remember_receipts(&store, "", &json!([{"house_id": 4, "txid": "bb", "vout": 0, "units": 5000}]));
    let mut l = json!([{"txid": "aa", "category": "receive", "amount": 0.00001}]);
    with_notes(&mut l, &c, &[], &json!([{"id": 4, "classid": "uxtest"}]), true);
    assert_eq!(l[0]["notes"], json!({"house": 4, "name": "uxtest", "units": 10_000, "unit": "mg"}));
    // Kept per wallet: a hosted wallet's list is its own.
    assert_eq!(super::remember_receipts(&store, "h1", &Value::Null), json!([]));
    assert_eq!(store.load_note_receipts().wallets[""].len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn note_payments_say_so_in_the_history() {
    // ux, 12-02: a note rides on 0.00001 sECX, which was all the phone's Recent showed. A note coin still held names
    // the receipt; a phone's logged note send names the send; anything else stays as the node lists it.
    let list = || json!([
        {"txid": "aa", "category": "receive", "amount": 0.00001},
        {"txid": "bb", "category": "send", "amount": -0.00001},
        {"txid": "cc", "category": "send", "amount": -0.00001},
        {"txid": "dd", "category": "receive", "amount": 0.5},
    ]);
    let coins = json!([{"house_id": 4, "txid": "aa", "vout": 1, "units": 6000}, {"house_id": 4, "txid": "aa", "vout": 2, "units": 4000},
                       {"house_id": 4, "txid": "zz", "vout": 0, "units": 1}]);
    let houses = json!([{"id": 4, "classid": "uxtest"}]);
    let sent = vec![
        json!({"result": "sent", "kind": "note-send", "house": 4, "grams": 2.5, "amount": 0.0025, "detail": "bb"}),
        json!({"result": "failed", "kind": "note-send", "house": 4, "grams": 1.0, "detail": "nope"}),
        json!({"result": "sent", "address": "X", "amount": 0.1, "detail": "cc"}),
    ];
    let mut l = list();
    with_notes(&mut l, &coins, &sent, &houses, true);
    assert_eq!(l[0]["notes"], json!({"house": 4, "name": "uxtest", "units": 10_000, "unit": "mg"}));
    assert_eq!(l[1]["notes"], json!({"house": 4, "name": "uxtest", "units": 2_500, "unit": "mg"}));
    assert!(l[2].get("notes").is_none(), "a plain send");
    assert!(l[3].get("notes").is_none(), "a plain receipt");
    // On a chain whose notes count sats, the units are sats; a house the list doesn't have, no name.
    let mut l = list();
    let sent = vec![json!({"result": "sent", "kind": "note-send", "house": 9, "amount": 0.003, "detail": "bb"})];
    with_notes(&mut l, &coins, &sent, &Value::Null, false);
    assert_eq!(l[0]["notes"], json!({"house": 4, "name": null, "units": 10_000, "unit": "sat"}));
    assert_eq!(l[1]["notes"], json!({"house": 9, "name": null, "units": 300_000, "unit": "sat"}));
}

#[test]
fn synced_needs_the_blocks_not_just_the_flag() {
    use crate::phone::node_synced;
    assert!(node_synced(&json!({"blocks": 120, "headers": 120, "initialblockdownload": false})));
    assert!(node_synced(&json!({"blocks": 119, "headers": 120, "initialblockdownload": false})), "a header just ahead");
    assert!(!node_synced(&json!({"blocks": 100, "headers": 5000, "initialblockdownload": false})), "far behind");
    assert!(!node_synced(&json!({"blocks": 120, "headers": 120, "initialblockdownload": true})));
    assert!(node_synced(&json!({"blocks": 120, "headers": 120})), "an older node without the flag");
    assert!(!node_synced(&Value::Null));
}

#[test]
fn a_hosted_wallets_fee_float_says_so() {
    let mut l = json!([{"txid": "ff", "category": "receive", "amount": 0.01, "kind": null},
                       {"txid": "ff", "category": "send", "amount": -0.01, "kind": null},
                       {"txid": "aa", "category": "receive", "amount": 0.5, "kind": null}]);
    crate::phone::hosted::mark_float(&mut l, Some("ff"));
    assert_eq!((l[0]["kind"].clone(), l[1]["kind"].clone(), l[2]["kind"].clone()), (json!("float"), Value::Null, Value::Null));
    crate::phone::hosted::mark_float(&mut l, None);
}

#[tokio::test]
async fn revoke_cuts_the_phone_off() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 2).await;
    let id = h.phone.devices()[0].id.clone();
    h.phone.revoke(&id).unwrap();
    assert_eq!(h.next().await, json!({"ch": 2, "d": {"t": "denied"}}));
    assert_eq!(h.next().await, json!({"t": "close", "ch": 2}));
    let f = sim.req(1, "balance", json!({}));
    h.feed(2, f);
    assert_eq!(h.next().await["d"]["t"], "closed");
    let hello = sim.hello();
    h.feed(3, hello);
    assert_eq!(h.next().await, json!({"ch": 3, "d": {"t": "denied"}}));
    assert!(h.phone.store.load_devices().devices.is_empty());
    assert!(!h.phone.nostr_wanted());
    assert!(h.phone.revoke(&id).is_err());
}

// ----- sends ---------------------------------------------------------------------------------

#[tokio::test]
async fn sends_within_the_limit_go_out() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.04})).await;
    assert!(r["ok"]["txid"].as_str().unwrap().starts_with("txid-"), "{r}");
    assert_eq!(h.rpc.sends(), vec![vec![json!(TO), json!(0.04)]]);
    let left = limit_left(&mut h, &mut sim, 1).await;
    assert!((left - 0.06).abs() < 1e-12);

    // A failed send says why in plain words and gives the allowance back.
    h.rpc.fail_send.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.05})).await;
    assert_eq!(r["err"], NOT_ENOUGH);
    assert_eq!(h.phone.devices()[0].left_on(store::day_of(h.at())), 6_000_000);

    // Bad input never reaches the node.
    for a in [
        json!({"address": "1abc", "amount": 0.01}),
        json!({"address": TO, "amount": -1}),
        json!({"address": TO, "amount": 0}),
        json!({"address": TO, "amount": "0.01"}),
        json!({"address": TO, "amount": 0.000000001}),
        json!({"address": "XkPvjfFq8Hj9wy9Wq3pRr1sBdXJxZ5nT2n", "amount": 0.01}),
    ] {
        assert!(ask(&mut h, &mut sim, 1, 9, "send", a).await["err"].is_string());
    }
    assert_eq!(h.rpc.sends().len(), 2);
    let log = h.phone.store.recent_sends(10);
    assert_eq!(log.len(), 2);
    assert_eq!(log[0]["result"], "failed");
    assert_eq!(log[1]["result"], "sent");
    assert_eq!(h.ev.named(EV_SEND).len(), 2);
    // An unencrypted wallet is never unlocked or locked.
    assert!(!h.rpc.methods().iter().any(|m| m == "walletpassphrase" || m == "walletlock"));
}

#[tokio::test]
async fn held_send_confirmed_on_the_desktop() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let id = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&id, 0.05).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 11, "send", json!({"address": TO, "amount": 0.06})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    assert_eq!(r, json!({"id": 11, "ok": {"pending": confirm, "why": "limit"}}));
    assert!(h.rpc.sends().is_empty());
    let held = h.phone.held();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].name, "Test phone");
    assert_eq!(held[0].amount, 0.06);
    assert_eq!(held[0].why, "limit");
    assert_eq!(held[0].expires, h.at() + HELD_TTL_SECS);
    let ev = &h.ev.named(EV_HELD)[0];
    assert_eq!(ev["confirm"], confirm.as_str());
    assert_eq!(ev["why"], "limit");

    let c = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    let txid = c.txid.clone().unwrap();
    assert!(!c.need_passphrase);
    let r = sim.open(&h.next().await["d"]);
    assert_eq!(r, json!({"id": 11, "pending": confirm, "ok": {"txid": txid}}), "the final reply repeats the confirm id");
    assert_eq!(h.rpc.sends(), vec![vec![json!(TO), json!(0.06)]]);
    assert!(h.phone.held().is_empty());
    assert!(h.phone.confirm_send(&confirm, true, None).await.is_err(), "answered once");
    // A confirmed send leaves the phone's own allowance alone.
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.05);
}

/// With the app closed (the background part), nobody can confirm: a send the app would hold is
/// refused at once, and nothing is held or sent. Within the limit, sends still go out.
#[tokio::test]
async fn with_the_app_closed_over_the_limit_is_refused() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.phone.set_background(true);
    let id = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&id, 0.05).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 11, "send", json!({"address": TO, "amount": 0.06})).await;
    assert_eq!(r, json!({"id": 11, "err": ERR_CLOSED_LIMIT}));
    assert!(h.phone.held().is_empty() && h.rpc.sends().is_empty());
    assert!(h.ev.named(EV_HELD).is_empty());
    let r = ask(&mut h, &mut sim, 1, 12, "send", json!({"address": TO, "amount": 0.04})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert_eq!(h.rpc.sends(), vec![vec![json!(TO), json!(0.04)]]);
}

#[tokio::test]
async fn held_send_declined_zero_limit_and_revoke() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let id = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&id, 0.0).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 21, "send", json!({"address": TO, "amount": 0.00000001})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    assert_eq!(
        h.phone.confirm_send(&confirm, false, None).await.unwrap(),
        Confirmed { txid: None, need_passphrase: false }
    );
    assert_eq!(sim.open(&h.next().await["d"]), json!({"id": 21, "pending": confirm, "err": "declined on the desktop"}));
    assert!(h.rpc.sends().is_empty());
    // One line per send, with its latest state.
    let log = h.phone.store.recent_sends(10);
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!((log[0]["result"].as_str(), log[0]["held"].as_str()), (Some("declined"), Some(confirm.as_str())));

    // A held send is dropped when the phone is revoked.
    ask(&mut h, &mut sim, 1, 22, "send", json!({"address": TO, "amount": 1.0})).await;
    assert_eq!(h.phone.held().len(), 1);
    h.phone.revoke(&id).unwrap();
    assert!(h.phone.held().is_empty());
    assert!(h.phone.store.load_held().held.is_empty());
    assert_eq!(h.phone.store.recent_sends(1)[0]["result"], "declined");
}

#[tokio::test]
async fn limit_ledger_rolls_over_the_day() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.1})).await;
    assert!(r["ok"]["txid"].is_string());
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.01})).await;
    assert!(r["ok"]["pending"].is_string());
    h.later(86_400);
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.01})).await;
    assert!(r["ok"]["txid"].is_string());
}

// ----- held sends: expiry, held.json, restarts -----------------------------------------------

#[test]
fn expiry_wording() {
    assert_eq!(expired_text(HELD_TTL_SECS), "not confirmed on the desktop within 10 minutes");
    assert_eq!(expired_text(60), "not confirmed on the desktop within 1 minute");
    assert_eq!(expired_text(20), "not confirmed on the desktop within 20 seconds");
}

#[tokio::test]
async fn held_send_expires_after_ten_minutes() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    // A second live session of the same phone hears the final reply too.
    let mut sim2 = sim.twin();
    session(&mut h, &mut sim2, 2).await;
    let r = ask(&mut h, &mut sim, 1, 31, "send", json!({"address": TO, "amount": 0.5})).await;
    assert_eq!(r["ok"]["why"], "limit");
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();

    h.later(HELD_TTL_SECS - 1);
    h.phone.expire();
    assert_eq!(h.phone.held().len(), 1, "not yet");
    assert!(h.quiet());

    let changed = h.ev.named(EV_CHANGED).len();
    h.later(1);
    h.phone.expire();
    assert!(h.phone.held().is_empty());
    let want = json!({"id": 31, "pending": confirm, "err": "not confirmed on the desktop within 10 minutes"});
    let mut got = HashMap::new();
    for _ in 0..2 {
        let f = h.next().await;
        got.insert(f["ch"].as_u64().unwrap(), f["d"].clone());
    }
    assert_eq!(sim.open(&got[&1]), want);
    assert_eq!(sim2.open(&got[&2]), want);
    assert!(h.quiet(), "once");
    assert!(h.ev.named(EV_CHANGED).len() > changed, "the desktop's alert for it goes away");
    assert_eq!(h.phone.store.recent_sends(1)[0]["result"], "expired");
    assert!(h.phone.store.load_held().held.is_empty(), "gone from held.json");
    assert!(h.phone.confirm_send(&confirm, true, None).await.is_err(), "too late to confirm");
    assert!(h.rpc.sends().is_empty());
}

#[tokio::test]
async fn held_send_expiry_can_be_shortened_for_tests() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.phone.set_held_ttl(20);
    let r = ask(&mut h, &mut sim, 1, 5, "send", json!({"address": TO, "amount": 0.5})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    assert_eq!(h.phone.held()[0].expires, h.at() + 20);
    h.later(20);
    // The screens expire it too when they look.
    assert!(h.phone.held().is_empty());
    assert_eq!(
        sim.open(&h.next().await["d"]),
        json!({"id": 5, "pending": confirm, "err": "not confirmed on the desktop within 20 seconds"})
    );
    h.phone.set_held_ttl(10_000);
    let r = ask(&mut h, &mut sim, 1, 6, "send", json!({"address": TO, "amount": 0.5})).await;
    assert!(r["ok"]["pending"].is_string());
    assert_eq!(h.phone.held()[0].expires, h.at() + HELD_TTL_SECS, "never longer than 10 minutes");
}

#[tokio::test]
async fn held_sends_are_saved_privately() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 41, "send", json!({"address": TO, "amount": 0.2})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    let saved = h.phone.store.load_held();
    assert_eq!(saved.held.len(), 1);
    let s = &saved.held[0];
    assert_eq!((s.confirm.as_str(), s.sats, s.why.as_str(), s.at), (confirm.as_str(), 20_000_000, "limit", h.at()));
    assert_eq!(s.req_id, 41);
    assert_eq!(s.address, TO);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(h.dir.join("phone/held.json")).unwrap().permissions().mode();
        assert_eq!(m & 0o777, 0o600);
    }
    assert!(!h.dir.join("phone/.held.json.tmp").exists(), "written by rename");
    h.phone.confirm_send(&confirm, true, None).await.unwrap();
    assert!(h.phone.store.load_held().held.is_empty());
}

#[tokio::test]
async fn restart_cancels_held_sends_and_tells_each_new_session() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 41, "send", json!({"address": TO, "amount": 0.2})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    // A second held send, from later: its notice outlives the first one's.
    h.later(120);
    let r = ask(&mut h, &mut sim, 1, 42, "send", json!({"address": TO, "amount": 0.3})).await;
    let confirm2 = r["ok"]["pending"].as_str().unwrap().to_string();

    h.later(60);
    h.restart();
    assert!(h.phone.held().is_empty(), "cancelled, not held");
    assert!(h.phone.confirm_send(&confirm, true, None).await.is_err(), "and never paid");
    assert!(h.rpc.sends().is_empty());
    let log = h.phone.store.recent_sends(2);
    assert!(log.iter().all(|l| l["result"] == "cancelled" && l["detail"] == ERR_RESTARTED), "{log:?}");
    assert_eq!(h.phone.store.load_held().cancelled.len(), 2);

    // Every new session of that phone hears both, until each one's 10 minutes are up.
    let want = |id: u64, c: &str| json!({"id": id, "pending": c, "err": "the desktop app restarted; nothing was sent"});
    for ch in [5, 6] {
        session(&mut h, &mut sim, ch).await;
        assert_eq!(sim.open(&h.next().await["d"]), want(41, &confirm));
        assert_eq!(sim.open(&h.next().await["d"]), want(42, &confirm2));
        assert!(h.quiet());
    }
    // The session works as usual after them.
    assert_eq!(ask(&mut h, &mut sim, 6, 7, "balance", json!({})).await["ok"]["confirmed"], 1.5);

    // Another phone isn't told.
    let mut other = Sim::new();
    paired(&mut h, &mut other, 7).await;
    assert!(h.quiet());

    // Restarting again within the 10 minutes still owes the notices; they aren't logged twice.
    h.restart();
    let raw = std::fs::read_to_string(h.phone.store.dir.join("sends.log")).unwrap();
    assert_eq!(raw.lines().filter(|l| l.contains(r#""result":"cancelled""#)).count(), 2, "{raw}");
    session(&mut h, &mut sim, 8).await;
    assert_eq!(sim.open(&h.next().await["d"]), want(41, &confirm));
    assert_eq!(sim.open(&h.next().await["d"]), want(42, &confirm2));

    // The first one's time runs out (held at t0, now t0 + 10 min): only the second is told.
    h.later(HELD_TTL_SECS - 180);
    h.phone.expire();
    session(&mut h, &mut sim, 9).await;
    assert_eq!(sim.open(&h.next().await["d"]), want(42, &confirm2));
    assert!(h.quiet());
    assert_eq!(h.phone.store.load_held().cancelled.len(), 1);

    // Then neither.
    h.later(120);
    h.phone.expire();
    session(&mut h, &mut sim, 10).await;
    assert!(h.quiet());
    assert!(h.phone.store.load_held().cancelled.is_empty());
    assert!(h.rpc.sends().is_empty(), "a held send is never paid after a restart");
}

#[tokio::test]
async fn revoke_drops_restart_notices() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.5})).await;
    h.restart();
    assert_eq!(h.phone.store.load_held().cancelled.len(), 1);
    let id = h.phone.devices()[0].id.clone();
    h.phone.revoke(&id).unwrap();
    assert!(h.phone.store.load_held().cancelled.is_empty());
}

// ----- encrypted wallets ---------------------------------------------------------------------

#[tokio::test]
async fn unencrypted_wallet_needs_no_passphrase() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    assert_eq!(h.phone.wallet_view().await, WalletView { encrypted: Some(false), locked: false, phone_send: false });
    assert_eq!(h.phone.phone_send_on(Zeroizing::new(PASS.into())).await, Err(ERR_NOT_ENCRYPTED.to_string()));
    assert!(!h.phone.phone_send_is_on());
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.01})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert!(!h.rpc.methods().iter().any(|m| m == "walletpassphrase" || m == "walletlock"));
}

#[tokio::test]
async fn locked_wallet_holds_phone_sends_until_they_are_turned_on() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    assert_eq!(h.phone.wallet_view().await, WalletView { encrypted: Some(true), locked: true, phone_send: false });
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.01})).await;
    let confirm = r["ok"]["pending"].as_str().expect("held").to_string();
    assert_eq!(r, json!({"id": 3, "ok": {"pending": confirm, "why": "locked"}}));
    assert_eq!(h.phone.held()[0].why, "locked");
    assert!(h.rpc.sends().is_empty());
    assert!(h.rpc.params_of("walletpassphrase").is_empty(), "no passphrase, no unlock");
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.1, "a held send takes nothing from the limit");
    assert_eq!(h.phone.store.recent_sends(1)[0]["detail"]["why"], "locked");
}

#[tokio::test]
async fn turning_phone_sends_on_checks_the_passphrase() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    assert_eq!(h.phone.phone_send_on(Zeroizing::new("wrong".into())).await, Err(ERR_WRONG_PASSPHRASE.to_string()));
    assert!(h.phone.phone_send_on(Zeroizing::new(String::new())).await.is_err());
    assert!(!h.phone.phone_send_is_on());
    assert!(!h.rpc.unlocked());

    h.rpc.forget_calls();
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    assert!(h.phone.phone_send_is_on());
    // Checked by unlocking for one second, then locked again.
    assert_eq!(h.rpc.methods(), ["getwalletinfo", "walletpassphrase", "walletlock"]);
    assert_eq!(h.rpc.params_of("walletpassphrase")[0], vec![json!(PASS), json!(1)]);
    assert!(!h.rpc.unlocked());
    assert_eq!(h.phone.wallet_view().await, WalletView { encrypted: Some(true), locked: true, phone_send: true });
}

/// A wallet on the saved words' key (crate::wallet_pass, v0.7.20): turning phone sends on with the passphrase keeps the
/// key, and sends open the wallet with it. One still on the passphrase that moves to the key later (the desktop's
/// unlock moves it) keeps phone sends on.
#[tokio::test]
async fn phone_sends_and_the_words_key() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let e = crate::seed::new_entropy();
    let id = crate::seed::key_id(&crate::seed::freebank_hd_seed(&e).unwrap()).unwrap();
    let quick = crate::seed::Kdf { m_kib: 64, t: 1, p: 1 };
    crate::seed::write_private(&crate::seed::seed_path(&h.dir), &crate::seed::seal(&e, &id, PASS, quick).unwrap()).unwrap();
    h.rpc.wallet.lock().unwrap().hd = Some(crate::seed::key_id_hex(&id));
    let key = crate::wallet_pass::key(&e, 0);

    // On the key already.
    h.rpc.encrypt(&key);
    assert_eq!(h.phone.phone_send_on(Zeroizing::new("wrong".into())).await, Err(ERR_WRONG_PASSPHRASE.to_string()));
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    assert_eq!(h.phone.passphrase_for_handover().as_deref().map(|p| p.as_str()), Some(key.as_str()), "the key is kept");
    assert!(!h.rpc.unlocked());
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert_eq!(h.rpc.params_of("walletpassphrase")[0], vec![json!(key.as_str()), json!(SEND_UNLOCK_SECS)]);
    assert!(!h.rpc.unlocked());
    // A passphrase typed for one held send reaches the key too.
    h.phone.forget_passphrase();
    let dev = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&dev, 0.0).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.01})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    h.rpc.forget_calls();
    let txid = h.phone.confirm_send(&confirm, true, pass(PASS)).await.unwrap().txid.unwrap();
    assert_eq!(sim.open(&h.next().await["d"]), json!({"id": 2, "pending": confirm, "ok": {"txid": txid}}));
    assert!(h.rpc.params_of("walletpassphrase").iter().any(|p| p[0] == json!(key.as_str())));
    assert!(!h.rpc.unlocked());
    h.phone.set_limit(&dev, 1.0).await.unwrap();

    // Still on the passphrase: kept as typed; after the wallet moves to the key, the next send finds the key.
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    assert_eq!(h.phone.passphrase_for_handover().as_deref().map(|p| p.as_str()), Some(PASS));
    h.rpc.encrypt(&key);
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.01})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    let tried: Vec<Value> = h.rpc.params_of("walletpassphrase").iter().map(|p| p[0].clone()).collect();
    assert_eq!(tried, vec![json!(PASS), json!(key.as_str())], "the kept passphrase, then the key");
    assert!(h.phone.phone_send_is_on(), "still on");
    assert!(!h.rpc.unlocked());
    assert_eq!(h.phone.passphrase_for_handover().as_deref().map(|p| p.as_str()), Some(key.as_str()));
}

#[tokio::test]
async fn phone_send_unlocks_for_the_send_and_locks_after() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert_eq!(h.rpc.methods(), ["validateaddress", "getwalletinfo", "walletpassphrase", "sendtoaddress", "walletlock"]);
    assert_eq!(h.rpc.params_of("walletpassphrase")[0], vec![json!(PASS), json!(SEND_UNLOCK_SECS)]);
    assert!(!h.rpc.unlocked(), "locked again");
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.08).abs() < 1e-12);
}

#[tokio::test]
async fn an_unlocked_wallet_is_left_unlocked() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    let until = h.at() + 300;
    h.rpc.unlock_until(until);
    assert_eq!(h.phone.wallet_view().await.locked, false);

    // Turning phone sends on checks the passphrase by unlocking again until the same time.
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    assert_eq!(h.rpc.params_of("walletpassphrase")[0], vec![json!(PASS), json!(300)]);
    assert!(h.rpc.params_of("walletlock").is_empty());
    assert!(h.rpc.unlocked());

    // A send neither unlocks nor locks it.
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string());
    assert_eq!(h.rpc.methods(), ["validateaddress", "getwalletinfo", "sendtoaddress"]);
    assert!(h.rpc.unlocked(), "still unlocked, until {until}");

    // Nor does one with phone sends off.
    h.phone.forget_passphrase();
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string());
    assert!(h.rpc.unlocked());

    // Once its time is up, the wallet is locked again, and a phone send is held.
    h.later(300);
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.02})).await;
    assert_eq!(r["ok"]["why"], "locked");
}

#[tokio::test]
async fn a_wallet_that_locks_itself_before_the_send_is_looked_at_again() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    // Unlocked when the desktop looks, locked by the time it sends: it looks again and unlocks.
    h.rpc.unlock_until(h.at() + 300);
    h.rpc.lock_after_look.store(true, Ordering::SeqCst);
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert_eq!(
        h.rpc.methods(),
        ["validateaddress", "getwalletinfo", "sendtoaddress", "getwalletinfo", "walletpassphrase", "sendtoaddress", "walletlock"]
    );
    assert!(!h.rpc.unlocked());

    // With phone sends off it can't unlock: the send is held.
    h.phone.forget_passphrase();
    h.rpc.unlock_until(h.at() + 300);
    h.rpc.lock_after_look.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.02})).await;
    assert_eq!(r["ok"]["why"], "locked", "{r}");
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.08).abs() < 1e-12, "only the first counts");
}

/// The mock deadlocks where freebankd does: an unlock right as the last unlock's relock fires.
#[tokio::test]
async fn the_mock_node_deadlocks_like_freebankd() {
    let rpc = MockRpc::new(Arc::new(AtomicU64::new(1_790_000_000)));
    rpc.encrypt(PASS);
    rpc.call("walletpassphrase", vec![json!(PASS), json!(1)]).await.unwrap();
    rpc.call("walletlock", vec![]).await.unwrap();
    rpc.call("walletpassphrase", vec![json!(PASS), json!(10)]).await.unwrap();
    assert!(!rpc.deadlocked(), "replacing a timer long before it fires is safe");
    let rpc2 = MockRpc::new(Arc::new(AtomicU64::new(1_790_000_000)));
    rpc2.encrypt(PASS);
    rpc2.call("walletpassphrase", vec![json!(PASS), json!(1)]).await.unwrap();
    rpc2.call("walletlock", vec![]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    rpc2.call("walletpassphrase", vec![json!(PASS), json!(10)]).await.unwrap();
    assert!(rpc2.deadlocked(), "an unlock as the relock fires");
}

/// Turning phone sends on unlocks for a second; a send just before that second is up waits for
/// the node's relock instead of deadlocking it (this hung the real node once, 2026-09-29).
#[tokio::test]
async fn unlocks_keep_clear_of_the_nodes_relock() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    let t0 = std::time::Instant::now();
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert!(!h.rpc.deadlocked(), "the unlock ran into the relock");
    assert!(t0.elapsed() >= Duration::from_millis(1500), "it waited for the relock: {:?}", t0.elapsed());
    // The next relock is 10 s away: an unlock now replaces it long before it fires, at once.
    let t1 = std::time::Instant::now();
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert!(t1.elapsed() < Duration::from_millis(1500), "no wait for a far relock: {:?}", t1.elapsed());
    assert!(!h.rpc.deadlocked());
    // A confirm on the desktop as that relock comes due waits too.
    let id = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&id, 0.0).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.02})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_secs(SEND_UNLOCK_SECS) - t1.elapsed() - Duration::from_millis(100)).await;
    assert!(h.phone.confirm_send(&confirm, true, None).await.unwrap().txid.is_some());
    assert!(!h.rpc.deadlocked(), "the confirm's unlock ran into the relock");
    assert!(!h.rpc.unlocked());
}

#[tokio::test]
async fn turning_phone_sends_off_forgets_the_passphrase() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    let changed = h.ev.named(EV_CHANGED).len();
    h.phone.forget_passphrase();
    assert!(!h.phone.phone_send_is_on());
    assert!(h.ev.named(EV_CHANGED).len() > changed);
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.01})).await;
    assert_eq!(r["ok"]["why"], "locked");
    assert!(h.rpc.params_of("walletpassphrase").is_empty());
}

/// Seen end to end on beta (2026-09-29): with the only phone revoked, Settings hid the switch, but the
/// passphrase stayed in memory and the next phone paired could send at once without it.
#[tokio::test]
async fn revoking_the_last_phone_turns_phone_sends_off() {
    let mut h = harness(None);
    let (mut first, mut second) = (Sim::new(), Sim::new());
    paired(&mut h, &mut first, 1).await;
    paired(&mut h, &mut second, 2).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    let ids: Vec<String> = h.phone.devices().iter().map(|d| d.id.clone()).collect();
    assert_eq!(ids.len(), 2);
    for (i, id) in ids.iter().enumerate() {
        h.phone.revoke(id).unwrap();
        assert_eq!(h.next().await["d"]["t"], "denied");
        assert_eq!(h.next().await["t"], "close");
        if i == 0 {
            assert!(h.phone.phone_send_is_on(), "another phone is still paired");
        }
    }
    assert!(!h.phone.phone_send_is_on());
    assert_eq!(h.phone.wallet_view().await, WalletView { encrypted: Some(true), locked: true, phone_send: false });

    // A phone paired afterwards waits for the desktop until phone sends are turned on again.
    let mut third = Sim::new();
    paired(&mut h, &mut third, 3).await;
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut third, 3, 1, "send", json!({"address": TO, "amount": 0.01})).await;
    assert_eq!(r["ok"]["why"], "locked");
    assert!(h.rpc.params_of("walletpassphrase").is_empty());
}

#[tokio::test]
async fn a_changed_passphrase_turns_phone_sends_off() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    h.rpc.encrypt("a new passphrase");
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.01})).await;
    assert_eq!(r["ok"]["why"], "locked", "{r}");
    assert!(!h.phone.phone_send_is_on());
    assert!(h.rpc.sends().is_empty());
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.1);
}

#[tokio::test]
async fn an_empty_wallet_fails_clearly_and_is_locked_again() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    h.rpc.fail_send.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.01})).await;
    assert_eq!(r, json!({"id": 1, "err": NOT_ENOUGH}));
    assert!(!h.rpc.unlocked());
    assert_eq!(h.rpc.methods().last().unwrap(), "walletlock");
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.1, "the allowance comes back");
    assert_eq!(h.phone.store.recent_sends(1)[0]["result"], "failed");
}

#[tokio::test]
async fn confirming_on_a_locked_wallet_asks_for_the_passphrase_for_that_send() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    let r = ask(&mut h, &mut sim, 1, 8, "send", json!({"address": TO, "amount": 0.03})).await;
    assert_eq!(r["ok"]["why"], "locked");
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();

    // Without a passphrase: nothing happens, and the desktop is asked for one.
    let c = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    assert_eq!(c, Confirmed { txid: None, need_passphrase: true });
    let c = h.phone.confirm_send(&confirm, true, pass("")).await.unwrap();
    assert!(c.need_passphrase, "an empty one counts as none");
    // A wrong one: a clear message, and the send keeps waiting.
    let e = h.phone.confirm_send(&confirm, true, pass("wrong")).await.unwrap_err();
    assert_eq!(e, "That isn't the wallet's passphrase. The payment is still waiting.");
    assert_eq!(h.phone.held().len(), 1);
    assert_eq!(h.phone.store.load_held().held.len(), 1, "still saved");
    assert!(h.rpc.sends().is_empty());
    assert!(h.quiet(), "the phone hears nothing yet");

    // The right one: unlocked for this send, sent, locked.
    h.rpc.forget_calls();
    let c = h.phone.confirm_send(&confirm, true, pass(PASS)).await.unwrap();
    let txid = c.txid.clone().unwrap();
    // The balance first (enough), then the one-off unlock.
    assert_eq!(h.rpc.methods(), ["getbalance", "getwalletinfo", "walletpassphrase", "sendtoaddress", "walletlock"]);
    assert!(!h.rpc.unlocked());
    assert_eq!(sim.open(&h.next().await["d"]), json!({"id": 8, "pending": confirm, "ok": {"txid": txid}}));
    assert!(h.phone.held().is_empty());
    assert!(!h.phone.phone_send_is_on(), "a passphrase for one send isn't kept");
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.1, "a confirmed send doesn't count against the limit");
}

#[tokio::test]
async fn confirming_uses_the_phone_send_passphrase_when_it_is_on() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let id = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&id, 0.0).await.unwrap();
    h.rpc.encrypt(PASS);
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 0.5})).await;
    assert_eq!(r["ok"]["why"], "limit");
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    let c = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    assert!(c.txid.is_some());
    assert!(!h.rpc.unlocked());
    assert_eq!(sim.open(&h.next().await["d"])["pending"], confirm.as_str());
}

#[tokio::test]
async fn an_empty_wallet_on_confirm_tells_the_phone() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.rpc.fail_send.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 4, "send", json!({"address": TO, "amount": 0.03})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    let e = h.phone.confirm_send(&confirm, true, pass(PASS)).await.unwrap_err();
    assert_eq!(e, NOT_ENOUGH);
    assert!(!h.rpc.unlocked());
    assert!(h.phone.held().is_empty(), "the FreeBank node refused it: it is answered");
    assert_eq!(sim.open(&h.next().await["d"]), json!({"id": 4, "pending": confirm, "err": NOT_ENOUGH}));
}

/// The passphrase never reaches a file, the send log, the screen's events or the phone.
#[tokio::test]
async fn the_passphrase_stays_in_memory() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    let mut replies = vec![];
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    replies.push(ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 0.01})).await);
    // Over the phone's limit, so held; within the stand-in wallet's 1.5 sECX, so it can be paid.
    replies.push(ask(&mut h, &mut sim, 1, 2, "send", json!({"address": TO, "amount": 1})).await);
    let confirm = replies[1]["ok"]["pending"].as_str().unwrap().to_string();
    h.phone.forget_passphrase();
    replies.push(ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.01})).await);
    let _ = h.phone.confirm_send(&confirm, true, pass("wrong")).await;
    h.phone.confirm_send(&confirm, true, pass(PASS)).await.unwrap();
    replies.push(sim.open(&h.next().await["d"]));
    h.restart();

    for e in std::fs::read_dir(h.dir.join("phone")).unwrap() {
        let p = e.unwrap().path();
        let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).to_string();
        assert!(!text.contains(PASS), "{} holds the passphrase", p.display());
    }
    for (name, payload) in h.ev.0.lock().unwrap().iter() {
        assert!(!payload.to_string().contains(PASS), "event {name}");
    }
    for r in &replies {
        assert!(!r.to_string().contains(PASS));
    }
    assert!(!h.phone.phone_send_is_on(), "and a restart starts with phone sends off");
}

// ----- a host for the real phone page --------------------------------------------------------

/// The wallet passphrase from FB_PASS_FILE (a 0600 file). Never printed.
fn pass_from_file(path: Option<&str>) -> Option<Zeroizing<String>> {
    use zeroize::Zeroize;
    let mut s = std::fs::read_to_string(path?).ok()?;
    let p = Zeroizing::new(s.trim_end_matches(['\r', '\n']).to_string());
    s.zeroize();
    Some(p)
}

/// Write `text` to `dir/name` whole (temp file, then rename), so a reader never sees half of it.
fn put(dir: &Path, name: &str, text: &str) {
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(&tmp, dir.join(name)).unwrap();
}

/// One control command for `page_host`: `<seq> <verb> [args]`. Returns the ack and whether to stop.
/// page_host's node (FB_NODE_URL, FB_NODE_COOKIE), on its main wallet.
fn node_client() -> Result<crate::rpc::FreeBankClient, String> {
    let url = std::env::var("FB_NODE_URL").map_err(|_| "no FB_NODE_URL")?;
    let cookie = std::env::var("FB_NODE_COOKIE").map_err(|_| "no FB_NODE_COOKIE")?;
    let mut c = crate::rpc::FreeBankClient::default();
    c.configure_local(&url, Path::new(&cookie).parent().ok_or("no cookie folder")?.to_path_buf());
    Ok(c)
}

async fn host_command(phone: &Arc<Phone>, line: &str, pass_file: Option<&str>) -> (Value, bool) {
    let mut w = line.split_whitespace();
    let seq = w.next().unwrap_or("0").to_string();
    let verb = w.next().unwrap_or("").to_string();
    let args: Vec<String> = w.map(String::from).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let r: Result<Value, String> = async {
        match verb.as_str() {
            "pair" => {
                let (url, expires) = phone.pair_start()?;
                Ok(json!({"url": url, "expires": expires}))
            }
            "send-on" => {
                let p = pass_from_file(pass_file).ok_or("no FB_PASS_FILE")?;
                phone.phone_send_on(p).await?;
                Ok(json!({}))
            }
            "send-off" => {
                phone.forget_passphrase();
                Ok(json!({}))
            }
            "allow" | "deny" => {
                phone.pair_answer(&arg(0), verb == "allow")?;
                Ok(json!({}))
            }
            "wallet" => Ok(serde_json::to_value(phone.wallet_view().await).unwrap()),
            "confirm" => {
                let p = match arg(1).as_str() {
                    "pass" => Some(pass_from_file(pass_file).ok_or("no FB_PASS_FILE")?),
                    "wrong" => Some(Zeroizing::new("not the wallet passphrase".to_string())),
                    _ => None,
                };
                let c = phone.confirm_send(&arg(0), true, p).await?;
                Ok(serde_json::to_value(c).unwrap())
            }
            "decline" => Ok(serde_json::to_value(phone.confirm_send(&arg(0), false, None).await?).unwrap()),
            "limit" => {
                let ecx: f64 = arg(0).parse().map_err(|_| "limit <ecx>")?;
                for d in phone.devices() {
                    phone.set_limit(&d.id, ecx).await?;
                }
                Ok(json!({}))
            }
            "revoke" => {
                for d in phone.devices() {
                    phone.revoke(&d.id)?;
                }
                Ok(json!({}))
            }
            // Hosted wallets (v0.2.8, scripts/hosted-real-node.sh): delete a hosted copy; sweep the deleted copies
            // (as the node's start does) for a node data folder; set this desktop's node up as a new wallet, as Setup
            // leaves it (fresh words, the passphrase from FB_PASS_FILE, the node restarted by FB_RESTART_CMD, the
            // words sealed in the app folder); this wallet's member addresses (the desktop's `member_addresses`).
            "hosted-remove" => {
                // As the desktop's Delete does: an emptied copy is looked at again first.
                phone.hosted_empty_now(&arg(0)).await?;
                phone.hosted_remove(&arg(0))?;
                Ok(json!({}))
            }
            "sweep" => {
                let app_dir = phone.store.dir.parent().ok_or("no app folder")?.to_path_buf();
                super::hosted::sweep_removed(&app_dir, Path::new(&arg(0)));
                Ok(json!({}))
            }
            "setup-new" => {
                let pass = pass_from_file(pass_file).ok_or("no FB_PASS_FILE")?;
                let restart = std::env::var("FB_RESTART_CMD").map_err(|_| "no FB_RESTART_CMD")?;
                let mut c = node_client()?;
                let e = crate::seed::new_entropy();
                let hd = crate::seed::freebank_hd_seed(&e)?;
                let _ = c.call_fresh_typed("encryptwallet", vec![json!(pass.as_str())]).await;
                for _ in 0..120 {
                    if c.call_root("getblockcount", vec![]).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                let ok = tokio::process::Command::new("bash").arg("-c").arg(&restart).status().await.map_err(|e| e.to_string())?;
                if !ok.success() {
                    return Err("the FreeBank node didn't start again".into());
                }
                let chain = crate::seed::Chain::from_name(c.call_fresh_typed("getblockchaininfo", vec![]).await.map_err(|e| e.to_string())?["chain"].as_str().unwrap_or("main"))?;
                let wif = crate::seed::wif(&hd, chain);
                c.call_fresh_typed("walletpassphrase", vec![json!(pass.as_str()), json!(60)]).await.map_err(|e| e.to_string())?;
                let r = c.call_fresh_typed("sethdseed", vec![json!(true), json!(wif.as_str())]).await;
                let _ = c.call_fresh_typed("walletlock", vec![]).await;
                r.map_err(|e| e.to_string())?;
                let id = crate::seed::key_id(&hd)?;
                let app_dir = phone.store.dir.parent().ok_or("no app folder")?.to_path_buf();
                crate::seed::write_private(&crate::seed::seed_path(&app_dir), &crate::seed::seal(&e, &id, pass.as_str(), crate::seed::KDF)?)?;
                Ok(json!({"hd": crate::seed::key_id_hex(&id)}))
            }
            "members" => {
                let c = Arc::new(tokio::sync::Mutex::new(node_client()?));
                let list = super::hosted::member_addresses(move |m, p| {
                    let c = c.clone();
                    async move { c.lock().await.call_ui(m, p).await }
                })
                .await;
                Ok(Value::Array(list))
            }
            "quit" => Ok(json!({})),
            _ => Err(format!("unknown command {verb:?}")),
        }
    }
    .await;
    // The pairing URL carries a live pairing code: it goes to the script, not to the log.
    let shown = match &r {
        Ok(v) if verb == "pair" => format!("pairing open until {}", v["expires"]),
        Ok(v) => v.to_string(),
        Err(e) => format!("error: {e}"),
    };
    eprintln!("ctl {seq} {verb}: {shown}");
    let ack = match r {
        Ok(v) => json!({"seq": seq, "ok": v}),
        Err(e) => json!({"seq": seq, "err": e}),
    };
    (ack, verb == "quit")
}

/// Makes hosted wallets in an outside node (page_host): createwallet, encryptwallet (the node stops), then
/// FB_RESTART_CMD starts it again; the main wallet is named from then on, as `wallets::HostedMaker` does.
struct ExternalMaker {
    client: tokio::sync::Mutex<crate::rpc::FreeBankClient>,
    restart: String,
}

impl super::hosted::Maker for ExternalMaker {
    fn create_encrypted<'a>(&'a self, name: &'a str, pass: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut c = self.client.lock().await;
            let main = c.call_root("listwallets", vec![]).await.ok().and_then(|v| v[0].as_str().map(String::from));
            crate::rpc::set_main_wallet(Some(main.unwrap_or_else(|| "wallet.dat".into())));
            match c.call_root("createwallet", vec![json!(name)]).await {
                Ok(_) => {}
                Err(crate::rpc::RpcError::Rpc { code: -4, message }) if message.contains("already exists") => {
                    let _ = c.call_root("loadwallet", vec![json!(name)]).await;
                }
                Err(e) => return Err(e.to_string()),
            }
            let info = c.call_fresh_typed_in(name, "getwalletinfo", vec![]).await.map_err(|e| e.to_string())?;
            if info.get("unlocked_until").is_none() {
                let _ = c.call_fresh_typed_in(name, "encryptwallet", vec![json!(pass)]).await;
                for _ in 0..120 {
                    if c.call_root("getblockcount", vec![]).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                let ok = tokio::process::Command::new("bash").arg("-c").arg(&self.restart).status().await.map_err(|e| e.to_string())?;
                if !ok.success() {
                    return Err("the FreeBank node didn't start again".into());
                }
                eprintln!("hosted maker: {name} encrypted; the node restarted");
            }
            Ok(())
        })
    }
}

/// The desktop side as a host for driving the real phone page, by hand or from a browser script
/// (scripts/phone-real-node.sh ran it against a real FreeBank node over the old relay; see there). It connects to the
/// Nostr relay and opens a pairing. Env:
/// - FB_NOSTR_RELAY (required): a Nostr relay, e.g. ws://127.0.0.1:7447 (`phone/e2e/test-relay.mjs`).
/// - FB_PAGE_URL: the phone page the pairing link opens (default https://app.ecxfreebank.com).
/// - FB_NODE_URL and FB_NODE_COOKIE: a real freebankd's RPC URL and its `.cookie` file (read
///   again if the node restarts). Without them the node is the mock.
/// - FREEBANK_APP_DIR: the app folder the phone folder goes in (default: a fresh temp folder).
/// - FB_PAIR_FILE: where to write the first pairing URL.
/// - FB_CTL_DIR: a control folder. The host keeps `state.json` there current (link, phones, held
///   sends, phone sends on or off) and writes the first pairing URL to `pair-url`. A script puts
///   one command in `cmd` (a temp file, then rename), as `<seq> <verb> [args]`; the host runs it,
///   deletes `cmd` and answers `{"seq","ok"|"err"}` in `ack`. Verbs: `pair`, `allow <id>`,
///   `deny <id>` (a waiting pair request; `state.json` lists them with their comparison codes),
///   `send-on` (the passphrase from FB_PASS_FILE), `send-off`, `wallet`,
///   `confirm <id> pass|wrong|none`, `decline <id>`, `limit <ecx>`, `revoke`, `quit`.
/// - FB_PASS_FILE: the wallet passphrase, for `send-on` and `confirm <id> pass`. Never printed.
/// - FB_HELD_SECS: held sends expire after this many seconds (default 600, the most allowed).
/// - FB_AUTO_ALLOW: 1 (the default) allows every pair request as it comes; 0 leaves them to
///   `allow` and `deny`, after comparing codes.
/// - FB_AUTO_CONFIRM: 1 confirms every held send after a second (the default with the mock);
///   0 leaves them to `confirm`, `decline` or expiry (the default with a real node).
/// - FB_REVOKE_FILE: revoke every phone once this file exists.
/// - FB_HOST_SECS: stop after this long (default 120).
#[tokio::test]
#[ignore]
async fn page_host() {
    use std::path::PathBuf;
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let relay = env("FB_NOSTR_RELAY").expect("FB_NOSTR_RELAY");
    let secs: u64 = env("FB_HOST_SECS").and_then(|s| s.parse().ok()).unwrap_or(120);
    let real = env("FB_NODE_URL").zip(env("FB_NODE_COOKIE"));
    let auto_confirm = env("FB_AUTO_CONFIRM").map(|v| v == "1").unwrap_or(real.is_none());
    let auto_allow = env("FB_AUTO_ALLOW").map(|v| v == "1").unwrap_or(true);
    let pass_file = env("FB_PASS_FILE");
    let (dir, temp) = match env("FREEBANK_APP_DIR") {
        Some(d) => (PathBuf::from(d), false),
        None => (temp_dir("host"), true),
    };
    std::fs::create_dir_all(dir.join("phone")).unwrap();
    // The phone page to pair on (FB_PAGE_URL, e.g. a local build at http://localhost:5173), if not the public one.
    if let Some(page) = env("FB_PAGE_URL") {
        std::fs::write(dir.join("phone/config.json"), json!({"page_url": page}).to_string()).unwrap();
    }
    let mock_now = Arc::new(AtomicU64::new(unix_now()));
    let rpc: Arc<dyn Rpc> = match &real {
        Some((node, cookie)) => {
            let datadir = Path::new(cookie).parent().expect("the cookie's folder").to_path_buf();
            let mut c = crate::rpc::FreeBankClient::default();
            assert!(c.configure_local(node, datadir), "can't read the cookie at {cookie}");
            Arc::new(commands::NodeRpc(Arc::new(tokio::sync::Mutex::new(c))))
        }
        None => Arc::new(MockRpc::new(mock_now.clone())),
    };
    let events = Arc::new(MockEvents::default());
    let (phone, rx) = Phone::new(&dir, rpc, events.clone(), Arc::new(unix_now)).unwrap();
    if let Some(s) = env("FB_HELD_SECS").and_then(|s| s.parse().ok()) {
        phone.set_held_ttl(s);
    }
    // Hosted wallets on an outside node (v0.2.8): FB_RESTART_CMD starts it again after encryptwallet stops it.
    if let (Some((node, cookie)), Some(restart)) = (&real, env("FB_RESTART_CMD")) {
        let mut c = crate::rpc::FreeBankClient::default();
        c.configure_local(node, Path::new(cookie).parent().unwrap().to_path_buf());
        // A node with other wallets open already: name the main one, as the app does from its settings.
        if let Ok(l) = c.call_root("listwallets", vec![]).await {
            if l.as_array().is_some_and(|a| a.len() > 1) {
                crate::rpc::set_main_wallet(l[0].as_str().map(String::from));
            }
        }
        phone.set_maker(Arc::new(ExternalMaker { client: tokio::sync::Mutex::new(c), restart }));
        tokio::spawn(phone.clone().resume_hosted());
    }
    phone.set_nostr_relays(&[relay]).unwrap();
    tokio::spawn(carrier::run(phone.clone(), rx));
    tokio::spawn(phone.clone().expire_forever());
    let (pair_url, _) = phone.pair_start().unwrap();
    for _ in 0..500 {
        if phone.nostr_status().state == "online" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(phone.nostr_status().state, "online", "{}", phone.nostr_status().detail);
    if let Some(f) = env("FB_PAIR_FILE") {
        std::fs::write(&f, &pair_url).unwrap();
    }
    let ctl = env("FB_CTL_DIR").map(PathBuf::from);
    if let Some(c) = &ctl {
        std::fs::create_dir_all(c).unwrap();
        let _ = std::fs::remove_file(c.join("cmd"));
        let _ = std::fs::remove_file(c.join("ack"));
        put(c, "pair-url", &pair_url);
    }
    eprintln!(
        "host online over Nostr: node {}, app folder {}, held sends expire after {} s{}",
        if real.is_some() { "real" } else { "mock" },
        dir.display(),
        phone.held_ttl(),
        if auto_confirm { ", confirmed automatically" } else { "" }
    );
    let revoke_file = env("FB_REVOKE_FILE");
    let t0 = std::time::Instant::now();
    let mut revoked = false;
    let mut last_state = String::new();
    while t0.elapsed() < Duration::from_secs(secs) {
        mock_now.store(unix_now(), Ordering::SeqCst);
        if auto_allow {
            for a in phone.pair_pending() {
                eprintln!("allowing {:?}, code {}", a.name, a.code);
                let _ = phone.pair_answer(&a.id, true);
            }
        }
        if auto_confirm {
            for held in phone.held() {
                if unix_now() >= held.at + 1 {
                    let r = phone.confirm_send(&held.confirm, true, None).await;
                    eprintln!("confirmed held send {} sECX: {r:?}", held.amount);
                }
            }
        }
        if !revoked && revoke_file.as_deref().is_some_and(|f| Path::new(f).exists()) {
            for d in phone.devices() {
                eprintln!("revoking {}", d.name);
                phone.revoke(&d.id).unwrap();
            }
            revoked = true;
        }
        if let Some(c) = &ctl {
            let write_state = |last: &mut String| {
                let devices: Vec<Value> = phone
                    .devices()
                    .iter()
                    .map(|d| json!({"id": d.id, "name": d.name, "online": phone.online(&d.id), "limit": to_ecx(d.limit_sats)}))
                    .collect();
                let state = json!({
                    "link": phone.nostr_status().state, "devices": devices, "held": phone.held(),
                    "phone_send": phone.phone_send_is_on(), "asks": phone.pair_pending(),
                    "hosted": phone.hosted_list(), "hosted_asks": phone.hosted_pending(),
                    "moved_events": events.named(EV_HOSTED_MOVED).len(),
                })
                .to_string();
                if state != *last {
                    put(c, "state.json", &state);
                    *last = state;
                }
            };
            write_state(&mut last_state);
            if let Ok(line) = std::fs::read_to_string(c.join("cmd")) {
                let _ = std::fs::remove_file(c.join("cmd"));
                let (ack, quit) = host_command(&phone, line.trim(), pass_file.as_deref()).await;
                // The state a command left is on disk before its answer.
                write_state(&mut last_state);
                put(c, "ack", &ack.to_string());
                if quit {
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    phone.forget_passphrase();
    for s in phone.store.recent_sends(30).iter().rev() {
        eprintln!("send log: {s}");
    }
    if temp {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ----- Face ID: passkeys (PROTOCOL.md, "Face ID: passkeys") -----------------------------------

/// A phone's platform authenticator: signs WebAuthn assertions for the page's origin.
struct Authenticator(p256::ecdsa::SigningKey);

impl Authenticator {
    fn new(seed: u8) -> Self {
        Authenticator(p256::ecdsa::SigningKey::from_bytes(&[seed; 32].into()).unwrap())
    }
    fn pk(&self) -> String {
        crypto::b64u(self.0.verifying_key().to_encoded_point(false).as_bytes())
    }
    fn assert_for(&self, challenge: &Value, origin: &str) -> Value {
        use p256::ecdsa::signature::Signer;
        use sha2::{Digest, Sha256};
        let mut ad = Sha256::digest(b"app.ecxfreebank.com").to_vec();
        ad.extend_from_slice(&[0x05, 0, 0, 0, 0]);
        let cdj = json!({"type": "webauthn.get", "challenge": challenge, "origin": origin}).to_string();
        let mut msg = ad.clone();
        msg.extend_from_slice(&Sha256::digest(cdj.as_bytes()));
        let sig: p256::ecdsa::Signature = self.0.sign(&msg);
        json!({"ad": crypto::b64u(&ad), "cdj": crypto::b64u(cdj.as_bytes()), "sig": crypto::b64u(sig.to_der().as_bytes())})
    }
    fn assert(&self, challenge: &Value) -> Value {
        self.assert_for(challenge, "https://app.ecxfreebank.com")
    }
}

/// Add `fid`'s passkey on the session on `ch` (ids `id` and `id + 1`).
async fn add_passkey(h: &mut H, sim: &mut Sim, ch: u64, id: u64, fid: &Authenticator, sends: bool) -> Value {
    let c = ask(h, sim, ch, id, "auth-start", json!({"for": "add"})).await;
    let mut add = fid.assert(&c["ok"]["challenge"]);
    add["pk"] = json!(fid.pk());
    add["cred"] = json!("Y3JlZC1pZA");
    add["sends"] = json!(sends);
    ask(h, sim, ch, id + 1, "passkey-add", add).await
}

#[tokio::test]
async fn face_id_gates_each_session() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let fid = Authenticator::new(7);
    assert_eq!(add_passkey(&mut h, &mut sim, 1, 1, &fid, false).await, json!({"id": 2, "ok": {}}));
    assert!(h.phone.devices()[0].passkey.is_some());
    // The session that added it goes on; a new one proves it first.
    assert!(ask(&mut h, &mut sim, 1, 3, "balance", json!({})).await["ok"].is_object());
    session(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 4, "balance", json!({})).await;
    assert_eq!(r, json!({"id": 4, "err": ERR_AUTH_NEEDED, "auth": "open"}));
    // Another origin's assertion fails, and uses the challenge up.
    let c = ask(&mut h, &mut sim, 1, 5, "auth-start", json!({"for": "open"})).await;
    assert_eq!(c["ok"]["cred"], "Y3JlZC1pZA");
    let evil = fid.assert_for(&c["ok"]["challenge"], "https://evil.example");
    assert_eq!(ask(&mut h, &mut sim, 1, 6, "auth", evil).await["err"], ERR_AUTH_FAILED);
    let right = fid.assert(&c["ok"]["challenge"]);
    assert_eq!(ask(&mut h, &mut sim, 1, 7, "auth", right).await["err"], ERR_AUTH_FAILED, "the challenge was used up");
    // Another key fails; a fresh challenge and the phone's own key open the session.
    let c = ask(&mut h, &mut sim, 1, 8, "auth-start", json!({"for": "open"})).await;
    let other = Authenticator::new(9).assert(&c["ok"]["challenge"]);
    assert_eq!(ask(&mut h, &mut sim, 1, 9, "auth", other).await["err"], ERR_AUTH_FAILED);
    let c = ask(&mut h, &mut sim, 1, 10, "auth-start", json!({"for": "open"})).await;
    assert_eq!(ask(&mut h, &mut sim, 1, 11, "auth", fid.assert(&c["ok"]["challenge"])).await, json!({"id": 11, "ok": {}}));
    assert!(ask(&mut h, &mut sim, 1, 12, "balance", json!({})).await["ok"].is_object());
    // A new session can't swap the passkey without proving the old one.
    session(&mut h, &mut sim, 1).await;
    let r = add_passkey(&mut h, &mut sim, 1, 13, &Authenticator::new(9), false).await;
    assert_eq!(r["err"], ERR_AUTH_NEEDED);
    assert_eq!(h.phone.devices()[0].passkey.as_ref().unwrap().pk, fid.pk());
    // An expired challenge fails.
    let c = ask(&mut h, &mut sim, 1, 15, "auth-start", json!({"for": "open"})).await;
    h.later(CHALLENGE_SECS + 1);
    assert_eq!(ask(&mut h, &mut sim, 1, 16, "auth", fid.assert(&c["ok"]["challenge"])).await["err"], ERR_AUTH_FAILED);
    // The desktop's "Remove Face ID": the phone opens without it again.
    let id = h.phone.devices()[0].id.clone();
    h.phone.remove_passkey(&id).unwrap();
    assert!(ask(&mut h, &mut sim, 1, 17, "balance", json!({})).await["ok"].is_object());
    // A passkey that doesn't work is never kept.
    let c = ask(&mut h, &mut sim, 1, 18, "auth-start", json!({"for": "add"})).await;
    let mut add = Authenticator::new(9).assert(&c["ok"]["challenge"]);
    add["pk"] = json!(fid.pk());
    add["cred"] = json!("Y3JlZC1pZA");
    assert_eq!(ask(&mut h, &mut sim, 1, 19, "passkey-add", add).await["err"], ERR_AUTH_FAILED);
    assert!(h.phone.devices()[0].passkey.is_none());
}

#[tokio::test]
async fn face_id_before_each_send_when_chosen() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let fid = Authenticator::new(7);
    assert!(add_passkey(&mut h, &mut sim, 1, 1, &fid, true).await["ok"].is_object());
    // Without an assertion over a send challenge, nothing is reserved or sent.
    let r = ask(&mut h, &mut sim, 1, 3, "send", json!({"address": TO, "amount": 0.01})).await;
    assert_eq!(r["err"], ERR_AUTH_FAILED);
    assert!(h.rpc.sends().is_empty());
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.1);
    let c = ask(&mut h, &mut sim, 1, 5, "auth-start", json!({"for": "send"})).await;
    let r = ask(&mut h, &mut sim, 1, 6, "send", json!({"address": TO, "amount": 0.01, "auth": fid.assert(&c["ok"]["challenge"])})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    // Turning it off takes Face ID too (security review M1), then sends go without it.
    assert_eq!(ask(&mut h, &mut sim, 1, 7, "passkey-set", json!({"sends": false})).await["err"], ERR_AUTH_FAILED);
    let c = ask(&mut h, &mut sim, 1, 8, "auth-start", json!({"for": "change"})).await;
    let r = ask(&mut h, &mut sim, 1, 9, "passkey-set", json!({"sends": false, "auth": fid.assert(&c["ok"]["challenge"])})).await;
    assert_eq!(r, json!({"id": 9, "ok": {}}));
    let r = ask(&mut h, &mut sim, 1, 10, "send", json!({"address": TO, "amount": 0.01})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert_eq!(h.rpc.sends().len(), 2);
}

/// Security review M1: a phone left unlocked with FreeBank open. Removing or replacing the passkey
/// takes Face ID again, and a proved session lapses after 5 minutes idle or 30 in all.
#[tokio::test]
async fn face_id_changes_take_face_id_and_proofs_lapse() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let fid = Authenticator::new(7);
    assert!(add_passkey(&mut h, &mut sim, 1, 1, &fid, false).await["ok"].is_object());
    // Removing it on a proved session, without Face ID: refused.
    assert_eq!(ask(&mut h, &mut sim, 1, 3, "passkey-remove", json!({})).await["err"], ERR_AUTH_FAILED);
    assert!(h.phone.devices()[0].passkey.is_some());
    // Replacing it with another key: refused without the old one's assertion...
    let other = Authenticator::new(9);
    assert_eq!(add_passkey(&mut h, &mut sim, 1, 4, &other, false).await["err"], ERR_AUTH_FAILED);
    assert_eq!(h.phone.devices()[0].passkey.as_ref().unwrap().pk, fid.pk());
    // ...and kept with it.
    let change = ask(&mut h, &mut sim, 1, 6, "auth-start", json!({"for": "change"})).await;
    let add = ask(&mut h, &mut sim, 1, 7, "auth-start", json!({"for": "add"})).await;
    let mut x = other.assert(&add["ok"]["challenge"]);
    x["pk"] = json!(other.pk());
    x["cred"] = json!("b3RoZXI");
    x["auth"] = fid.assert(&change["ok"]["challenge"]);
    assert_eq!(ask(&mut h, &mut sim, 1, 8, "passkey-add", x).await, json!({"id": 8, "ok": {}}));
    assert_eq!(h.phone.devices()[0].passkey.as_ref().unwrap().pk, other.pk());
    // Idle for 5 minutes: asked again.
    h.later(VERIFIED_IDLE_SECS + 1);
    assert_eq!(ask(&mut h, &mut sim, 1, 9, "balance", json!({})).await["auth"], "open");
    let c = ask(&mut h, &mut sim, 1, 10, "auth-start", json!({"for": "open"})).await;
    assert!(ask(&mut h, &mut sim, 1, 11, "auth", other.assert(&c["ok"]["challenge"])).await["ok"].is_object());
    // Busy, but 30 minutes after the proof: asked again.
    for i in 0..8 {
        h.later(VERIFIED_IDLE_SECS - 60);
        let r = ask(&mut h, &mut sim, 1, 12 + i, "balance", json!({})).await;
        let lapsed = (i + 1) * (VERIFIED_IDLE_SECS - 60) > VERIFIED_MAX_SECS;
        assert_eq!(r["auth"] == "open", lapsed, "after {} s: {r}", (i + 1) * (VERIFIED_IDLE_SECS - 60));
        assert_eq!(lapsed, i == 7);
    }
    // Removing it with Face ID works.
    let c = ask(&mut h, &mut sim, 1, 30, "auth-start", json!({"for": "open"})).await;
    assert!(ask(&mut h, &mut sim, 1, 31, "auth", other.assert(&c["ok"]["challenge"])).await["ok"].is_object());
    let c = ask(&mut h, &mut sim, 1, 32, "auth-start", json!({"for": "change"})).await;
    let r = ask(&mut h, &mut sim, 1, 33, "passkey-remove", json!({"auth": other.assert(&c["ok"]["challenge"])})).await;
    assert_eq!(r, json!({"id": 33, "ok": {}}));
    assert!(h.phone.devices()[0].passkey.is_none());
}

/// Security review L2: a request that was on its way when the phone was removed is refused, and a
/// phone that had Face ID doesn't fall back to "no passkey, nothing to prove" once its record is gone.
#[tokio::test]
async fn a_removed_phone_gets_nothing() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let fid = Authenticator::new(7);
    assert!(add_passkey(&mut h, &mut sim, 1, 1, &fid, false).await["ok"].is_object());
    // The record goes while the session stays (as when revoke races a request).
    h.phone.devices.lock().unwrap().devices.clear();
    let r = ask(&mut h, &mut sim, 1, 3, "balance", json!({})).await;
    assert_eq!(r, json!({"id": 3, "err": "This phone was removed on the desktop."}));
    let r = ask(&mut h, &mut sim, 1, 4, "receive", json!({})).await;
    assert_eq!(r["err"], "This phone was removed on the desktop.");
}

/// Code review N1: a held send confirmed after the phone's Face ID proof lapsed still reaches the
/// session that asked, and a session that reconnected hears it once it proves Face ID.
#[tokio::test]
async fn a_held_outcome_survives_the_proofs_lapse() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let fid = Authenticator::new(7);
    assert!(add_passkey(&mut h, &mut sim, 1, 1, &fid, false).await["ok"].is_object());
    let id = h.phone.devices()[0].id.clone();
    h.phone.set_limit(&id, 0.05).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 11, "send", json!({"address": TO, "amount": 0.06})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    // The walk to the desktop takes over 5 minutes: the proof lapses meanwhile.
    h.later(VERIFIED_IDLE_SECS + 60);
    let txid = h.phone.confirm_send(&confirm, true, None).await.unwrap().txid.unwrap();
    let final_reply = json!({"id": 11, "pending": confirm, "ok": {"txid": txid}});
    assert_eq!(sim.open(&h.next().await["d"]), final_reply);
    // The phone reconnects: once it proves Face ID, it hears the outcome again.
    session(&mut h, &mut sim, 1).await;
    let c = ask(&mut h, &mut sim, 1, 12, "auth-start", json!({"for": "open"})).await;
    let f = sim.req(13, "auth", fid.assert(&c["ok"]["challenge"]));
    h.feed(1, f);
    assert_eq!(sim.open(&h.next().await["d"]), final_reply);
    assert_eq!(sim.open(&h.next().await["d"]), json!({"id": 13, "ok": {}}));
}

/// Daemon mode (v0.2.4, `background.rs` light): a paired phone's request wakes the node; while it starts, requests
/// that need it hear `ERR_STARTING` with `"starting": true`; a removed phone wakes nothing.
#[tokio::test]
async fn daemon_mode_wakes_on_a_paired_phones_request() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let woken = Arc::new(AtomicU64::new(0));
    let w = woken.clone();
    h.phone.set_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    h.phone.set_starting(true);
    let r = ask(&mut h, &mut sim, 1, 5, "balance", json!({})).await;
    assert_eq!(r, json!({"id": 5, "err": ERR_STARTING, "starting": true}));
    assert_eq!(woken.load(Ordering::SeqCst), 1);
    // Up again: the real answer.
    h.phone.set_starting(false);
    let r = ask(&mut h, &mut sim, 1, 6, "balance", json!({})).await;
    assert!(r["ok"]["confirmed"].is_number(), "{r}");
    assert_eq!(woken.load(Ordering::SeqCst), 2);
    // A phone removed on the desktop: refused before anything wakes.
    let id = h.phone.devices()[0].id.clone();
    h.phone.revoke(&id).unwrap();
    let f = sim.req(7, "balance", json!({}));
    h.feed(1, f);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(woken.load(Ordering::SeqCst), 2);
}

// ----- house notes on the phone (v0.2.5) -----------------------------------------------------

#[tokio::test]
async fn the_phone_sees_its_notes_and_the_houses() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    assert_eq!(ask(&mut h, &mut sim, 1, 1, "status", json!({})).await["ok"]["credit"], true);

    let r = ask(&mut h, &mut sim, 1, 2, "notes", json!({})).await;
    assert_eq!(
        r["ok"][0],
        json!({"house": 3, "name": "Bank of Leith", "state": "o", "state_name": "Open", "amount": 0.05, "demanded": 0.0,
               "redeemable": 0.05, "can_redeem": true, "can_demand": true, "rate_bps": 1000, "type": "open",
               "unit": "sat", "units_mg": null, "demanded_mg": null, "redeemable_mg": null, "price_sats_per_gram": null,
               "pending_units": null})
    );
    // Suspended: only the demanded notes can be redeemed, with their interest.
    assert_eq!(r["ok"][1]["state_name"], "Suspended");
    assert_eq!(r["ok"][1]["redeemable"], 0.005);
    assert_eq!(r["ok"][1]["demanded"], 0.005);

    let r = ask(&mut h, &mut sim, 1, 3, "houses", json!({})).await;
    assert_eq!(
        r["ok"][1],
        json!({"house": 4, "name": "Ayr Bank", "state": "d", "state_name": "Suspended", "ratio_bps": 6000,
               "outstanding": 0.4, "reserves": 0.24, "attested_at": 100, "rate_bps": 1000, "type": "open",
               "unit": "sat", "notes_out_mg": null, "till_ratio_bps": null, "spread_bps": null})
    );
}

#[test]
fn the_phone_hears_a_houses_type() {
    // Node v0.2.19's members-only and redeem-only houses; older nodes say nothing: open.
    assert_eq!(house_view(&json!({"id": 1, "type": "members"}))["type"], "members");
    assert_eq!(house_view(&json!({"id": 2, "type": "redeem"}))["type"], "redeem");
    assert_eq!(house_view(&json!({"id": 3}))["type"], "open");
    assert_eq!(house_view(&json!({"id": 4, "type": "something new"}))["type"], "open");
}

#[tokio::test]
async fn notes_need_the_wallet_unlocked_for_a_moment() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    // Locked, and phone sends off: the phone hears how to allow it, and nothing is unlocked.
    let r = ask(&mut h, &mut sim, 1, 1, "notes", json!({})).await;
    assert_eq!(r["err"], ERR_NOTES_LOCKED);
    assert!(h.rpc.params_of("walletpassphrase").is_empty());
    // With phone sends on: unlocked for the read, locked again.
    h.phone.phone_send_on(Zeroizing::new(PASS.into())).await.unwrap();
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 2, "notes", json!({})).await;
    assert_eq!(r["ok"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(h.rpc.methods(), ["listmynotes", "getwalletinfo", "walletpassphrase", "listmynotes", "walletlock", "listhouses", "getblockchaininfo"]);
    assert!(!h.rpc.unlocked());
}

#[tokio::test]
async fn a_node_that_lists_notes_locked_shows_them_without_phone_sends() {
    // v0.7.1: node v0.2.19 and later list notes with the wallet locked, so the phone sees them with phone sends off
    // and nothing is unlocked.
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.encrypt(PASS);
    h.rpc.notes_locked_ok.store(true, Ordering::SeqCst);
    h.rpc.forget_calls();
    let r = ask(&mut h, &mut sim, 1, 1, "notes", json!({})).await;
    assert_eq!(r["ok"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(h.rpc.methods(), ["listmynotes", "listhouses", "getblockchaininfo"]);
    assert!(h.rpc.params_of("walletpassphrase").is_empty());
}

#[tokio::test]
async fn on_a_gram_chain_the_phones_note_actions_count_grams_at_the_house_rate() {
    // v0.7.2: on a gram-notes chain the page sends whole mg; the notes count against the daily limit at the house's
    // rate (Gold B: its 30-day highest ask, rounded up), with the fee and carriers; a page that sends an sECX amount, or
    // a house with no rate posted, is refused.
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.grams.store(true, Ordering::SeqCst);
    // No rate posted: the worth can't be counted.
    let r = ask(&mut h, &mut sim, 1, 1, "note-send", json!({"house": 3, "address": TO, "units_mg": 500})).await;
    assert_eq!(r["err"], ERR_NO_RATE, "{r}");
    h.rpc.rate.store(100_000, Ordering::SeqCst);
    // An older page's sECX amount.
    let r = ask(&mut h, &mut sim, 1, 2, "note-send", json!({"house": 3, "address": TO, "amount": 0.02})).await;
    assert_eq!(r["err"], ERR_PAGE_IN_SECX, "{r}");
    assert!(h.rpc.params_of("transfernote").is_empty());
    // 0.5 g at 100,000 sats a gram: 50,000 sats, with the fee (100,000) and carriers (2,000): within the limit.
    let r = ask(&mut h, &mut sim, 1, 3, "note-send", json!({"house": 3, "address": TO, "units_mg": 500})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert_eq!(h.rpc.params_of("transfernote"), vec![vec![json!(3), json!(500), json!(NOTE_FEE), json!(TO)]]);
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.09848).abs() < 1e-12);
    let logged = h.ev.named(EV_SEND);
    assert_eq!((logged[0]["grams"].clone(), logged[0]["amount"].clone()), (json!(0.5), json!(0.0005)));
    // 2 kg is worth 2 sECX: over the limit, so it waits for the desktop, which sees it in grams and in sECX.
    let r = ask(&mut h, &mut sim, 1, 4, "note-redeem", json!({"house": 3, "units_mg": 2_000_000})).await;
    assert!(r["ok"]["pending"].is_string(), "{r}");
    let held = h.phone.held();
    assert_eq!((held[0].grams, held[0].amount), (Some(2000.0), 2.0));
    assert!(h.rpc.params_of("redeemnote").is_empty());
    // Confirmed on the desktop: the chain must still count grams; its worth is re-priced at the house's rate now.
    let confirm = held[0].confirm.clone();
    h.rpc.grams.store(false, Ordering::SeqCst);
    let e = h.phone.confirm_send(&confirm, true, None).await.err().unwrap();
    assert!(e.contains("counts notes differently"), "{e}");
    h.rpc.grams.store(true, Ordering::SeqCst);
    h.rpc.rate.store(120_000, Ordering::SeqCst);
    let r = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    assert!(r.txid.is_some(), "paid");
    assert_eq!(h.rpc.params_of("redeemnote"), vec![vec![json!(3), json!(2_000_000), json!(NOTE_FEE)]]);
    let logged = h.ev.named(EV_SEND);
    let last = logged.last().unwrap();
    assert_eq!((last["grams"].clone(), last["amount"].clone()), (json!(2000.0), json!(2.4)), "at 120,000 sats a gram");
}

#[test]
fn the_phone_views_say_the_note_unit() {
    let h = json!({"id": 1, "classid": "kelso", "effective_status": "open", "mintedunits": 1_500_000,
                   "tillratiobps": 250, "brassagebps": 0, "lastattestreserves": 2.499});
    let g = house_view_in(&h, true);
    assert_eq!((g["unit"].clone(), g["notes_out_mg"].clone(), g["till_ratio_bps"].clone(), g["spread_bps"].clone()),
               (json!("mg"), json!(1_500_000), json!(250), json!(0)));
    let s = house_view(&h);
    assert_eq!((s["unit"].clone(), s["notes_out_mg"].clone()), (json!("sat"), Value::Null));
    let mine = json!([{"house_id": 1, "units": 300_000, "demanded_units": 1000, "redeemable": true, "demandable": true,
                       "house_status": "o"}]);
    let n = notes_view_in(&mine, &json!([h]), true, &HashMap::from([(1, 100_000)]));
    assert_eq!((n[0]["unit"].clone(), n[0]["units_mg"].clone(), n[0]["demanded_mg"].clone()),
               (json!("mg"), json!(300_000), json!(1000)));
    assert_eq!(n[0]["price_sats_per_gram"], 100_000, "the house's bid (Gold B)");
    assert_eq!(notes_view_in(&mine, &json!([h]), true, &HashMap::new())[0]["price_sats_per_gram"], Value::Null, "no rate posted");
    assert_eq!(notes_view(&mine, &json!([h]))[0]["unit"], "sat");
    assert_eq!(n[0]["pending_units"], Value::Null, "an older node can't tell pending from in a block");
}

#[test]
fn the_notes_view_says_what_still_waits_for_a_block() {
    // node v1.2.10: listmynotes' pending_units, in the chain's note unit, never more than the units held.
    let h = json!({"id": 1, "classid": "kelso", "effective_status": "open"});
    let mine = json!([{"house_id": 1, "units": 300_000, "pending_units": 120_000, "house_status": "o"},
                      {"house_id": 2, "units": 50, "pending_units": 0, "house_status": "o"},
                      {"house_id": 3, "units": 10, "pending_units": 99, "house_status": "o"}]);
    let n = notes_view_in(&mine, &json!([h]), true, &HashMap::new());
    assert_eq!((n[0]["pending_units"].clone(), n[1]["pending_units"].clone(), n[2]["pending_units"].clone()),
               (json!(120_000), json!(0), json!(10)));
    assert_eq!(notes_view(&mine, &json!([h]))[0]["pending_units"], 120_000, "sats on an sECX chain");
}

#[tokio::test]
async fn a_note_send_within_the_limit_goes_and_counts() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 1, "note-send", json!({"house": 3, "address": TO, "amount": 0.02})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    // freebankd's transfernote: house, units (1 unit is 1 sat), fee, address.
    assert_eq!(h.rpc.params_of("transfernote"), vec![vec![json!(3), json!(2_000_000), json!(NOTE_FEE), json!(TO)]]);
    // Notes count against the daily limit, with the fee and the carriers (0.02 + 0.001 + 0.00002).
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.07898).abs() < 1e-12);
    let logged = h.ev.named(EV_SEND);
    assert_eq!((logged[0]["kind"].clone(), logged[0]["house"].clone()), (json!("note-send"), json!(3)));
    // A bad address, a missing house or nothing at all: refused before anything is reserved.
    for (a, why) in [
        (json!({"house": 3, "address": "1abc", "amount": 0.01}), "FreeBank address"),
        (json!({"address": TO, "amount": 0.01}), "Which house"),
        (json!({"house": 3, "address": TO, "amount": 0}), "more than zero"),
    ] {
        let r = ask(&mut h, &mut sim, 1, 2, "note-send", a).await;
        assert!(r["err"].as_str().unwrap().contains(why), "{r}");
    }
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.07898).abs() < 1e-12);
}

#[tokio::test]
async fn a_redeem_over_the_limit_waits_for_the_desktop() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 7, "note-redeem", json!({"house": 3, "amount": 0.5})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    assert_eq!(r["ok"]["why"], "limit");
    assert!(h.rpc.params_of("redeemnote").is_empty());
    let held = h.phone.held();
    assert_eq!((held[0].kind, held[0].house, held[0].address.as_str()), (Kind::NoteRedeem, Some(3), ""));
    assert_eq!(held[0].amount, 0.5);
    // It survives a restart's held.json as a note redeem, and is cancelled there like any held send; here the desktop
    // confirms it.
    let c = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    let r = sim.open(&h.next().await["d"]);
    assert_eq!(r, json!({"id": 7, "pending": confirm, "ok": {"txid": c.txid.unwrap()}}));
    assert_eq!(h.rpc.params_of("redeemnote"), vec![vec![json!(3), json!(50_000_000), json!(NOTE_FEE)]]);
}

#[tokio::test]
async fn a_demand_the_node_refuses_says_what_to_do() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.rpc.fail_send.store(true, Ordering::SeqCst);
    let r = ask(&mut h, &mut sim, 1, 1, "note-demand", json!({"house": 4, "amount": 0.01})).await;
    let e = r["err"].as_str().unwrap();
    assert!(e.contains("sum exactly") && e.contains("gather them first on your desktop"), "{e}");
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.1).abs() < 1e-12, "a failed demand gives the limit back");
}

#[tokio::test]
async fn note_actions_take_face_id_like_a_send() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let fid = Authenticator::new(7);
    assert!(add_passkey(&mut h, &mut sim, 1, 1, &fid, true).await["ok"].is_object());
    // Without an assertion over a send challenge, nothing is reserved or done.
    for (id, m, a) in [
        (3, "note-send", json!({"house": 3, "address": TO, "amount": 0.01})),
        (4, "note-redeem", json!({"house": 3, "amount": 0.01})),
        (5, "note-demand", json!({"house": 4, "amount": 0.01})),
    ] {
        assert_eq!(ask(&mut h, &mut sim, 1, id, m, a).await["err"], ERR_AUTH_FAILED, "{m}");
    }
    assert!(h.rpc.params_of("transfernote").is_empty() && h.rpc.params_of("redeemnote").is_empty());
    assert_eq!(limit_left(&mut h, &mut sim, 1).await, 0.1);
    let c = ask(&mut h, &mut sim, 1, 6, "auth-start", json!({"for": "send"})).await;
    let a = json!({"house": 3, "amount": 0.01, "auth": fid.assert(&c["ok"]["challenge"])});
    let r = ask(&mut h, &mut sim, 1, 7, "note-redeem", a).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
}

#[tokio::test]
async fn with_the_app_closed_a_held_note_action_is_refused() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    h.phone.set_background(true);
    let r = ask(&mut h, &mut sim, 1, 1, "note-redeem", json!({"house": 3, "amount": 0.5})).await;
    assert_eq!(r["err"], ERR_CLOSED_LIMIT);
    assert!(h.phone.held().is_empty());
}

// ----- Approve on my phone (v0.2.5) -----------------------------------------------------------

/// The next `n` frames to the phone on `ch`, opened.
async fn opened(h: &mut H, sim: &mut Sim, n: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for _ in 0..n {
        let f = h.next().await;
        out.push(sim.open(&f["d"]));
    }
    out
}

/// A paired phone with Face ID on channel 1.
async fn approver(h: &mut H, sim: &mut Sim, fid: &Authenticator) {
    paired(h, sim, 1).await;
    assert!(add_passkey(h, sim, 1, 1, fid, false).await["ok"].is_object());
}

#[tokio::test]
async fn a_send_is_approved_with_face_id_on_the_phone() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.request_approval(Approve::Send { sats: 250_000_000, address: TO.into() }).await });
    // The phone is shown what it approves, and the challenge its Face ID signs.
    let m = opened(&mut h, &mut sim, 1).await.remove(0);
    let ap = &m["approve"];
    assert_eq!((ap["what"].clone(), ap["amount"].clone(), ap["address"].clone()), (json!("send"), json!(2.5), json!(TO)));
    assert_eq!(ap["cred"], "Y3JlZC1pZA");
    assert_eq!(h.ev.named(EV_APPROVAL)[0]["text"], format!("Send 2.5 sECX to {TO}"));
    // Another key's proof: refused, and it keeps waiting.
    let other = Authenticator::new(9);
    h.feed(1, sim.req(10, "approve", json!({"id": ap["id"], "auth": other.assert(&ap["challenge"])})));
    assert_eq!(opened(&mut h, &mut sim, 1).await[0]["err"], ERR_AUTH_FAILED);
    assert!(!task.is_finished());
    // Its own Face ID over that challenge: approved.
    h.feed(1, sim.req(11, "approve", json!({"id": ap["id"], "auth": fid.assert(&ap["challenge"])})));
    let frames = opened(&mut h, &mut sim, 2).await;
    assert!(frames.iter().any(|f| f["id"] == 11 && f["ok"] == json!({})), "{frames:?}");
    assert!(frames.iter().any(|f| f["approve-done"] == ap["id"]), "the card goes: {frames:?}");
    assert_eq!(task.await.unwrap(), Ok(()));
    // Used up: a second answer finds nothing.
    let r = ask(&mut h, &mut sim, 1, 12, "approve", json!({"id": ap["id"], "auth": fid.assert(&ap["challenge"])})).await;
    assert!(r["err"].as_str().unwrap().contains("no longer waiting"));
}

#[tokio::test]
async fn a_decline_a_timeout_and_no_phone_with_face_id() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    // No phone with Face ID: nothing to ask.
    assert_eq!(
        h.phone.request_approval(Approve::Change { text: "x".into() }).await,
        Err(ERR_NO_APPROVER.to_string())
    );
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.request_approval(Approve::Send { sats: 1, address: TO.into() }).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    h.feed(1, sim.req(20, "approve", json!({"id": ap["id"], "decline": true})));
    opened(&mut h, &mut sim, 2).await;
    assert_eq!(task.await.unwrap(), Err(ERR_APPROVE_DECLINED.to_string()));
    // Nobody answers: it ends, and the phone's card goes.
    h.phone.set_approve_secs(1);
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.request_approval(Approve::Send { sats: 1, address: TO.into() }).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert_eq!(task.await.unwrap(), Err(ERR_APPROVE_TIMEOUT.to_string()));
    assert_eq!(opened(&mut h, &mut sim, 1).await[0]["approve-done"], ap["id"]);
    // Cancel on the desktop.
    h.phone.set_approve_secs(60);
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.request_approval(Approve::Send { sats: 1, address: TO.into() }).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    h.phone.cancel_approval(ap["id"].as_str().unwrap());
    assert_eq!(task.await.unwrap(), Err(ERR_APPROVE_CANCELLED.to_string()));
}

#[tokio::test]
async fn a_phone_opening_later_hears_the_approval() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    // The phone's session ends; the desktop asks; the phone opens FreeBank again.
    h.phone.handle_frame(json!({"ch": 1, "closed": true}));
    h.phone.chans.lock().unwrap().clear();
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.request_approval(Approve::Send { sats: 5, address: TO.into() }).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let hello = sim.hello();
    h.feed(2, hello);
    let ok = h.next().await;
    sim.hello_ok(&h.d_pub(), &ok["d"]);
    // Nothing before the session's Face ID (security review L1): someone holding the unlocked phone sees nothing.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(h.quiet());
    let c = ask(&mut h, &mut sim, 2, 28, "auth-start", json!({"for": "open"})).await;
    h.feed(2, sim.req(29, "auth", fid.assert(&c["ok"]["challenge"])));
    let frames = opened(&mut h, &mut sim, 2).await;
    let ap = frames.iter().find(|f| f.get("approve").is_some()).expect("the approval, once it passed Face ID")["approve"].clone();
    assert!(frames.iter().any(|f| f["id"] == 29 && f["ok"] == json!({})));
    assert_eq!(ap["amount"], 0.00000005);
    // The seconds left, for the phone to count from (its clock may differ, L6).
    assert!(ap["secs"].as_u64().unwrap() <= APPROVE_SECS);
    h.feed(2, sim.req(30, "approve", json!({"id": ap["id"], "auth": fid.assert(&ap["challenge"])})));
    opened(&mut h, &mut sim, 2).await;
    assert_eq!(task.await.unwrap(), Ok(()));
}

#[tokio::test]
async fn a_decline_takes_the_sessions_face_id() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.request_approval(Approve::Send { sats: 5, address: TO.into() }).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    // A new session that hasn't passed Face ID can't decline it (L1).
    session(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 50, "approve", json!({"id": ap["id"], "decline": true})).await;
    assert_eq!(r["err"], ERR_AUTH_NEEDED);
    assert!(!task.is_finished());
    h.phone.cancel_approval(ap["id"].as_str().unwrap());
    assert_eq!(task.await.unwrap(), Err(ERR_APPROVE_CANCELLED.to_string()));
}

const ECX: u64 = 100_000_000;

fn a_send(sats: u64) -> Approve {
    Approve::Send { sats, address: TO.into() }
}

/// Approve the next approval card on `ch` with `fid`.
async fn approve_next(h: &mut H, sim: &mut Sim, fid: &Authenticator, id: u64) -> Value {
    let ap = opened(h, sim, 1).await.remove(0)["approve"].clone();
    h.feed(1, sim.req(id, "approve", json!({"id": ap["id"], "auth": fid.assert(&ap["challenge"])})));
    opened(h, sim, 2).await;
    ap
}

#[tokio::test]
async fn the_desktop_counts_a_days_payments_then_asks() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    // Off: nothing counts.
    assert_eq!(h.phone.clear_desktop(5, a_send(5)).await, Ok(Cleared::Off));
    assert_eq!(h.phone.desk_left(), None);
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    // 0.6 and then 0.4 sECX: within 1 sECX a day, so they count and go.
    assert!(matches!(h.phone.clear_desktop(60_000_000, a_send(60_000_000)).await, Ok(Cleared::Counted { sats: 60_000_000, .. })));
    h.later(10);
    let b = h.phone.clear_desktop(40_000_000, a_send(40_000_000)).await.unwrap();
    assert_eq!(h.phone.desk_left(), Some(0));
    // One sat more: the phone is asked, so splitting a payment doesn't get round it (security review H1).
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.clear_desktop(1, a_send(1)).await });
    approve_next(&mut h, &mut sim, &fid, 60).await;
    assert_eq!(task.await.unwrap(), Ok(Cleared::Approved));
    assert_eq!(h.phone.desk_left(), Some(0), "an approved payment doesn't count");
    // One that didn't go out gives its count back.
    h.phone.uncount(b);
    assert_eq!(h.phone.desk_left(), Some(40_000_000));
    // Kept across a restart; after a day, forgotten.
    h.restart();
    assert_eq!(h.phone.desk_left(), Some(40_000_000));
    h.later(DAY_SECS);
    assert_eq!(h.phone.desk_left(), Some(ECX));
    // Off clears the count.
    h.phone.clear_desktop(30_000_000, a_send(30_000_000)).await.unwrap();
    h.phone.set_approve_over(None, true).await.unwrap();
    assert!(h.phone.config.lock().unwrap().desk_spent.len() == 1, "the words' way waits a day");
}

#[tokio::test]
async fn a_held_payment_confirmed_here_counts_unless_its_phone_signed_it() {
    // The phone asked for 0.5 sECX, over its limit of 0.1, without its own Face ID: the desktop's confirm asks a phone,
    // as 0.5 sECX is more than the day's 0.3 (security review M1).
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(30_000_000), false).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 70, "send", json!({"address": TO, "amount": 0.5})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    let p = h.phone.clone();
    let c2 = confirm.clone();
    let task = tokio::spawn(async move { p.confirm_send(&c2, true, None).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert_eq!((ap["what"].clone(), ap["amount"].clone()), (json!("send"), json!(0.5)));
    assert!(h.rpc.params_of("sendtoaddress").is_empty(), "nothing paid before the approval");
    h.feed(1, sim.req(71, "approve", json!({"id": ap["id"], "auth": fid.assert(&ap["challenge"])})));
    let r = task.await.unwrap();
    assert!(r.as_ref().is_ok_and(|c| c.txid.is_some()), "{r:?}");
    assert_eq!(h.phone.desk_left(), Some(30_000_000), "approved: it doesn't count");
    // The approval's answer, its card going, and the payment's outcome.
    let frames = opened(&mut h, &mut sim, 3).await;
    assert!(frames.iter().any(|f| f["id"] == 70 && f["ok"]["txid"].is_string()), "{frames:?}");
    // A small one counts against the day's amount instead. Asked for the passphrase it still counts (and isn't
    // asked again); declined, it gives the count back.
    h.rpc.encrypt(PASS);
    let r = ask(&mut h, &mut sim, 1, 72, "send", json!({"address": TO, "amount": 0.03})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    let c = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    assert!(c.need_passphrase);
    // 0.03 sECX, and 0.001 for the fee the node will choose.
    assert_eq!(h.phone.desk_left(), Some(26_900_000));
    assert!(h.phone.confirm_send(&confirm, true, None).await.unwrap().need_passphrase);
    assert_eq!(h.phone.desk_left(), Some(26_900_000), "counted once");
    h.phone.confirm_send(&confirm, false, None).await.unwrap();
    assert_eq!(h.phone.desk_left(), Some(30_000_000));

    // A phone that signs each payment with its own Face ID: its held payment needs no second ask.
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    assert!(add_passkey(&mut h, &mut sim, 1, 1, &fid, true).await["ok"].is_object());
    h.phone.set_approve_over(Some(30_000_000), false).await.unwrap();
    let c = ask(&mut h, &mut sim, 1, 80, "auth-start", json!({"for": "send"})).await;
    let r = ask(&mut h, &mut sim, 1, 81, "send", json!({"address": TO, "amount": 0.5, "auth": fid.assert(&c["ok"]["challenge"])})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    assert!(h.phone.held()[0].face_id);
    let r = h.phone.confirm_send(&confirm, true, None).await.unwrap();
    assert!(r.txid.is_some());
    assert_eq!(h.phone.desk_left(), Some(30_000_000), "and it doesn't count");
}

#[tokio::test]
async fn the_recovery_words_wait_a_day_and_a_phone_can_cancel() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    // The words turn it off a day from now, not at once (security review H2).
    let due = h.phone.set_approve_over(None, true).await.unwrap();
    assert_eq!(due, Some(h.at() + WORDS_WAIT_SECS));
    assert_eq!(h.phone.approve_over(), Some(ECX), "still on for now");
    assert_eq!(h.phone.scheduled().map(|s| s.over), Some(None));
    // The phone hears it. Declining cancels it.
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert_eq!((ap["what"].clone(), ap["secs"].clone()), (json!("scheduled"), json!(WORDS_WAIT_SECS)));
    assert!(ap["text"].as_str().unwrap().contains("recovery words"));
    h.feed(1, sim.req(90, "approve", json!({"id": ap["id"], "decline": true})));
    let frames = opened(&mut h, &mut sim, 2).await;
    assert!(frames.iter().any(|f| f["approve-done"] == ap["id"]), "{frames:?}");
    assert_eq!((h.phone.scheduled(), h.phone.approve_over()), (None, Some(ECX)));
    // Not on the desktop's waiting screen: Settings shows it.
    h.phone.set_approve_over(Some(2 * ECX), true).await.unwrap();
    assert!(h.phone.approvals_waiting().is_empty());
    // A phone's Face ID makes it at once.
    approve_next(&mut h, &mut sim, &fid, 91).await;
    assert_eq!((h.phone.scheduled(), h.phone.approve_over()), (None, Some(2 * ECX)));
    // The desktop can cancel it too.
    h.phone.set_approve_over(None, true).await.unwrap();
    opened(&mut h, &mut sim, 1).await;
    h.phone.cancel_scheduled();
    assert_eq!(opened(&mut h, &mut sim, 1).await[0]["approve-done"].as_str().map(|s| s.starts_with("words-")), Some(true));
    assert_eq!(h.phone.approve_over(), Some(2 * ECX));
    // Otherwise it waits out its day, also across a restart, and then happens. Turning it on again drops nothing.
    h.phone.set_approve_over(None, true).await.unwrap();
    h.restart();
    h.later(WORDS_WAIT_SECS - 1);
    assert_eq!(h.phone.approve_over(), Some(2 * ECX));
    h.later(1);
    assert_eq!(h.phone.approve_over(), None);
    assert_eq!(h.phone.scheduled(), None);
    // A stronger setting drops a waiting change.
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    h.phone.set_approve_over(None, true).await.unwrap();
    h.phone.set_approve_over(Some(ECX / 2), false).await.unwrap();
    assert_eq!((h.phone.scheduled(), h.phone.approve_over()), (None, Some(ECX / 2)));
}

#[tokio::test]
async fn a_phones_first_face_id_takes_another_phones_yes() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    // A second phone, paired before: turning Face ID on would make it an approver (security review M2).
    let mut sim2 = Sim::new();
    paired(&mut h, &mut sim2, 2).await;
    assert_eq!(ask(&mut h, &mut sim2, 2, 1, "status", json!({})).await["ok"]["add_asks"], true);
    let r = ask(&mut h, &mut sim2, 2, 2, "auth-start", json!({"for": "add"})).await;
    assert_eq!(r["err"], ERR_ADD_ASKED);
    // The first phone is asked; asking again doesn't ask twice.
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert!(ap["text"].as_str().unwrap().contains("approve the desktop's payments too"), "{ap}");
    assert_eq!(ask(&mut h, &mut sim2, 2, 3, "auth-start", json!({"for": "add"})).await["err"], ERR_ADD_ASKED);
    assert!(h.quiet());
    // Approved: the second phone may add its passkey for 10 minutes.
    h.feed(1, sim.req(100, "approve", json!({"id": ap["id"], "auth": fid.assert(&ap["challenge"])})));
    opened(&mut h, &mut sim, 2).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let fid2 = Authenticator::new(8);
    assert_eq!(add_passkey(&mut h, &mut sim2, 2, 4, &fid2, false).await["ok"], json!({}));
    assert_eq!(h.phone.approvers(), 2);
    // With no phone left to say yes, it can't be done until the setting is off.
    let mut sim3 = Sim::new();
    paired(&mut h, &mut sim3, 3).await;
    for d in h.phone.devices().iter().filter(|d| d.passkey.is_some()) {
        h.phone.remove_passkey(&d.id).unwrap();
    }
    assert_eq!(ask(&mut h, &mut sim3, 3, 1, "auth-start", json!({"for": "add"})).await["err"], ERR_ADD_NO_APPROVER);
}

#[tokio::test]
async fn a_note_actions_fee_counts_against_the_phones_limit() {
    // 0.1 sECX a day: a note send of 0.09 costs 0.09 + 0.001 fee + 0.00002 in carriers (security review M3).
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    let r = ask(&mut h, &mut sim, 1, 1, "note-send", json!({"house": 3, "address": TO, "amount": 0.09})).await;
    assert!(r["ok"]["txid"].is_string(), "{r}");
    assert!((limit_left(&mut h, &mut sim, 1).await - 0.00898).abs() < 1e-12);
    // A tiny one still costs its fee, so taps can't drain the wallet past the limit.
    for i in 0..8 {
        let r = ask(&mut h, &mut sim, 1, 10 + i, "note-send", json!({"house": 3, "address": TO, "amount": 0.00000001})).await;
        assert!(r["ok"]["txid"].is_string(), "{r}");
    }
    let r = ask(&mut h, &mut sim, 1, 20, "note-send", json!({"house": 3, "address": TO, "amount": 0.00000001})).await;
    assert!(r["ok"]["pending"].is_string(), "the ninth waits for the desktop: {r}");
}

#[test]
fn the_credit_tabs_payments_cost_what_leaves_the_wallet() {
    let cost = |m: &str, p: Value, bill: Option<u64>| credit_payment(m, p.as_array().unwrap(), bill).map(|(c, _)| c);
    let fee = 100_000;
    assert_eq!(cost("listhouses", json!([]), None), None, "a read pays nothing");
    assert_eq!(cost("transfernote", json!([3, 5_000_000, 0.001, TO]), None), Some(5_000_000 + 2_000 + fee));
    assert_eq!(cost("transfernote", json!([3, 5_000_000, 0.001, ""]), None), Some(2_000 + fee), "to this wallet");
    assert_eq!(cost("swapnote", json!([1, "btxfornote", 700, 1, 0.001]), None), Some(700 + fee));
    assert_eq!(cost("createpool", json!([1, 10, 20, 30, 0.001]), None), Some(30 + fee));
    assert_eq!(cost("addpoolliquidity", json!([1, 10, 20, 0.001]), None), Some(30 + fee));
    assert_eq!(cost("issuebill", json!(["00", 2.0, 0.5, 900, 1008, 0.001]), None), Some(50_000_000 + fee));
    assert_eq!(cost("endorsebill", json!([4, "02ab", 0.001]), Some(70)), Some(70 + fee));
    // Repaying in the house's notes (node v0.2.27): the fee is the second argument, and the face leaves either way.
    assert_eq!(cost("retirebill", json!([4, 0.001]), Some(70)), Some(70 + fee));
    assert_eq!(cost("retirebill", json!([4, 0.001, 50]), Some(70)), Some(70 + fee));
    let (_, what) = credit_payment("retirebill", json!([4, 0.001, 1_980_000]).as_array().unwrap(), Some(2_000_000)).unwrap();
    assert_eq!(
        what,
        Approve::Action { text: "Repay bill #4: 0.02 sECX, up to 0.0198 of it in the house's own notes".into(), sats: Some(2_100_000) }
    );
    assert_eq!(cost("redeemnote", json!([3, 9, 0.001]), None), Some(2_000 + fee));
    // A demand: the carrier and fee; with a payout address (pre-authorised), the discharge goes there, so the notes count.
    assert_eq!(cost("demandnote", json!([3, 9, 0.001]), None), Some(2_000 + fee));
    assert_eq!(cost("demandnote", json!([3, 900, 0.001, TO]), None), Some(900 + 2_000 + fee));
    assert_eq!(cost("demandnote", json!([3, 900, 0.001, TO, false]), None), Some(900 + 2_000 + fee));
    assert_eq!(cost("demandnote", json!([3, 900, 0.001, ""]), None), Some(2_000 + fee));
    assert_eq!(cost("attesthouse", json!([3, 0.001]), None), Some(fee));
    // A house's pledges are locked away from this wallet's spending (re-review L1).
    assert_eq!(cost("registerhouse", json!([1, 1, "leith", 1000, [1.5, 0.5], 0.001]), None), Some(2 * ECX + fee));
    // Node v0.2.19's optional arguments after the fee: a house's type, a mint's address.
    assert_eq!(cost("registerhouse", json!([1, 1, "leith", 1000, [1.5, 0.5], 0.001, "members"]), None), Some(2 * ECX + fee));
    // To an address: the notes count (review M1); to this wallet: the fee only.
    assert_eq!(cost("mintnote", json!([3, 500, 0.001, TO]), None), Some(500 + fee));
    assert_eq!(cost("mintnote", json!([3, 500, 0.001]), None), Some(fee));
    // The member list's changes pay their fee.
    assert_eq!(cost("addhousemembers", json!([3, [TO, TO], 0.001]), None), Some(fee));
    assert_eq!(cost("removehousemembers", json!([3, [TO], 0.001]), None), Some(fee));
    assert_eq!(cost("purgehousemembers", json!([3, 0.001]), None), Some(fee));
    let (_, what) = credit_payment("addhousemembers", json!([3, [TO, TO], 0.001]).as_array().unwrap(), None).unwrap();
    assert_eq!(what, Approve::Action { text: "Add 2 members to house #3".into(), sats: Some(fee) });
    // What can't be read counts as more than any day's amount: a phone is asked.
    assert_eq!(cost("endorsebill", json!([4, "02ab", 0.001]), None), Some(u64::MAX));
    assert_eq!(cost("swapnote", json!([1, "btxfornote", "lots", 1, 0.001]), None), Some(u64::MAX));
    let (_, what) = credit_payment("transfernote", json!([3, 5_000_000, 0.001, TO]).as_array().unwrap(), None).unwrap();
    assert_eq!(what, Approve::Action { text: format!("Send 0.05 sECX of house #3's notes to {TO}"), sats: Some(5_102_000) });
    // Node v1.2.12: a collect of registered claims costs its fee, the third argument; clearbills after it is no fee.
    let (c, what) = credit_payment("collectclaims", json!([3, ["ab:0", "cd:1"], 0.002, false]).as_array().unwrap(), None).unwrap();
    assert_eq!((c, what), (200_000, Approve::Action { text: "Collect 2 registered claims at house #3 from its escrow".into(), sats: Some(200_000) }));
    let (_, what) = credit_payment("collectclaims", json!([3, ["ab:0"], 0.001]).as_array().unwrap(), None).unwrap();
    assert_eq!(what, Approve::Action { text: "Collect 1 registered claim at house #3 from its escrow".into(), sats: Some(fee) });
    let (_, what) = credit_payment("collectclaims", json!([3, null, 0.001]).as_array().unwrap(), None).unwrap();
    assert_eq!(what, Approve::Action { text: "Collect up to 100 registered claims at house #3 from its escrow".into(), sats: Some(fee) });
}

#[test]
fn on_a_gram_node_notes_count_at_their_house_rate_and_tokens_at_their_pool() {
    const T: &str = "b7d5ee5160e1f5a76944ac3e0cee8fd0ba6b5275bf06610524ae11d8d87d2d75";
    let fee = 100_000;
    // Gold B (node v1.2.0): the house's 30-day highest ask is 0.0011 sECX a gram; USDX's pool holds 600,000 units against
    // 0.66 sECX.
    let f = CreditFacts { grams: true, price: Some(110_000), pool: Some((600_000, 66_000_000)), ticker: Some("USDX".into()), bill: None };
    let pay = |m: &str, p: Value, f: &CreditFacts| credit_payment_with(m, p.as_array().unwrap(), f).unwrap();
    let cost = |m: &str, p: Value, f: &CreditFacts| pay(m, p, f).0;
    // 300 g of notes to an address: 0.33 sECX at the house's rate, not 300,000 sats.
    assert_eq!(cost("transfernote", json!([1, 300_000, 0.001, TO]), &f), 33_000_000 + 2_000 + fee);
    assert_eq!(
        pay("transfernote", json!([1, 300_000, 0.001, TO]), &f).1,
        Approve::Action { text: format!("Send 300.000 g of house #1's notes to {TO}"), sats: Some(33_102_000) }
    );
    assert_eq!(cost("transfernote", json!([1, 300_000, 0.001, ""]), &f), 2_000 + fee, "within this wallet");
    assert_eq!(cost("mintnote", json!([1, 1_500, 0.001, TO]), &f), 165_000 + fee);
    assert_eq!(cost("redeemnote", json!([1, 9_000, 0.001]), &f), 2_000 + fee);
    assert_eq!(cost("demandnote", json!([1, 9_000, 0.001]), &f), 2_000 + fee);
    assert_eq!(cost("demandnote", json!([1, 9_000]), &f), 2_000 + fee, "the FreeBank node's default fee");
    assert_eq!(cost("demandnote", json!([1, 9_000, 0.001, TO]), &f), 990_000 + 2_000 + fee);
    assert_eq!(cost("demandnote", json!([1, 9_000, 0.001, TO]), &CreditFacts { price: None, ..f.clone() }), u64::MAX);
    // A token's pool: what goes in, at the pool's price; the fee is the node's default when left out.
    assert_eq!(cost("swaptoken", json!([T, "sell", 1_000]), &f), 110_000 + fee);
    assert_eq!(cost("swaptoken", json!([T, "buy", 110_000]), &f), 110_000 + fee);
    assert_eq!(cost("swaptoken", json!([T, "sell", 1_000, 0.0002]), &f), 110_000 + 20_000);
    // An add: the node takes the sECX side at the pool's price as pending trades leave it, uncapped, so always a phone.
    assert_eq!(cost("addtokenliquidity", json!([T, 10_000]), &f), u64::MAX);
    assert_eq!(
        pay("addtokenliquidity", json!([T, 10_000]), &f).1,
        Approve::Action { text: "Add 10000 units of USDX and about 0.011 sECX (at the pool's price when it goes in) to its pool".into(), sats: None }
    );
    // With max_sats (node v1.1.0) the sECX side is bounded: the token's worth and that bound count; 0 is no bound.
    assert_eq!(cost("addtokenliquidity", json!([T, 10_000, 0.001, 1_107_312]), &f), 1_100_000 + 1_107_312 + fee);
    assert_eq!(cost("addtokenliquidity", json!([T, 10_000, 0.001, 0]), &f), u64::MAX);
    assert_eq!(cost("addtokenliquidity", json!([T, 10_000, 0.001, "1107312"]), &f), u64::MAX, "the FreeBank node refuses a string");
    assert_eq!(
        pay("addtokenliquidity", json!([T, 10_000, 0.001, 1_107_312]), &f).1,
        Approve::Action { text: "Add 10000 units of USDX and at most 0.01107312 sECX to its pool".into(), sats: Some(2_307_312) }
    );
    // A swap's min_out changes nothing counted: a sale counts the token's worth, a buy what goes in.
    assert_eq!(cost("swaptoken", json!([T, "sell", 1_000, 0.001, 108_393]), &f), 110_000 + fee);
    assert_eq!(cost("swaptoken", json!([T, "buy", 110_000, 0.001, 980]), &f), 110_000 + fee);
    // A sale counts at the pool's price alone: a token on FreeBank has no gram price since Gold B.
    let pumped = CreditFacts { pool: Some((60_000, 66_000_000)), ..f.clone() };
    assert_eq!(cost("swaptoken", json!([T, "sell", 1_000]), &pumped), 1_100_000 + fee);
    assert_eq!(cost("swaptoken", json!([T, "sell", 1_000]), &CreditFacts { price: None, ..f.clone() }), 110_000 + fee);
    assert_eq!(cost("removetokenliquidity", json!([T, 104_706]), &f), fee);
    assert_eq!(
        pay("swaptoken", json!([T, "sell", 1_000]), &f).1,
        Approve::Action { text: "Sell 1000 units of USDX in its pool".into(), sats: Some(210_000) }
    );
    // A token sent on: its worth can't be read, so a phone is asked.
    assert_eq!(pay("sendissued", json!([T, 5_000, TO]), &f).1, Approve::Action { text: format!("Send 5000 units of USDX to {TO}"), sats: None });
    // v0.7.5: a protest and a claim cost only their fee.
    assert_eq!(pay("protestnote", json!([1, 0.001]), &f).1, Approve::Action { text: "Protest the unpaid demand on house #1's notes".into(), sats: Some(fee) });
    assert_eq!(cost("protestnote", json!([1]), &f), fee, "the FreeBank node's default fee");
    assert_eq!(
        pay("claimnote", json!([1, 25_000, 0.001]), &f).1,
        Approve::Action { text: "Claim 25.000 g of house #1's notes from its escrow".into(), sats: Some(fee) }
    );
    // Node v1.2.12: collecting registered claims costs only its fee (the node's default when left out).
    assert_eq!(
        pay("collectclaims", json!([1, ["ab:0", "cd:1"], 0.001, false]), &f).1,
        Approve::Action { text: "Collect 2 registered claims at house #1 from its escrow".into(), sats: Some(fee) }
    );
    assert_eq!(cost("collectclaims", json!([1, ["ab:0"]]), &f), fee, "the FreeBank node's default fee");
    // Gold B, Run a house: the rate key and a rate cost only their fee (the node's default when left out).
    assert_eq!(pay("sethouseratekey", json!([1]), &f).1, Approve::Action { text: "Set house #1's rate key".into(), sats: Some(fee) });
    assert_eq!(cost("sethouseratekey", json!([1, "", 0.0002]), &f), 20_000);
    assert_eq!(
        pay("posthouserate", json!([1, 100_000, 101_000]), &f).1,
        Approve::Action { text: "Post house #1's rate: it pays 0.001 sECX a gram and asks 0.00101 sECX".into(), sats: Some(fee) }
    );
    assert_eq!(cost("posthouserate", json!([1, 100_000, 101_000, 0.0002]), &f), 20_000);
    // The removed gold calls (node v1.2.0) are no credit payments here: the app no longer makes them.
    assert!(credit_payment_with("pledgegold", json!([1, 0, T, 800_000, 0.001]).as_array().unwrap(), &f).is_none());
    assert!(credit_payment_with("movetill", json!([1, T, 200_000, 0.001]).as_array().unwrap(), &f).is_none());
    // Bills: the face is whole mg (face_mg), paid at the reference house's rate; the bond is sECX.
    assert_eq!(cost("issuebill", json!(["00", 50_000, 0.001, 900, 1008, 0.001]), &f), 100_000 + fee);
    // Gold B (node v1.2.0): the reference house comes after the fee and is no fee.
    assert_eq!(cost("issuebill", json!(["00", 50_000, 0.001, 900, 1008, 0.001, 4]), &f), 100_000 + fee);
    assert_eq!(
        pay("issuebill", json!(["00", 50_000, 0.001, 900, 1008, 0.001]), &f).1,
        Approve::Action { text: "Issue a bill for 50.000 g, bonded with 0.001 sECX".into(), sats: Some(200_000) }
    );
    assert_eq!(
        pay("issuebill", json!(["00", 0.0005, 0.001, 900, 1008, 0.001]), &f).1,
        Approve::Action { text: "Issue a bill for ? g, bonded with 0.001 sECX".into(), sats: Some(200_000) },
        "a face that isn't whole mg is shown as unknown (the FreeBank node refuses it)"
    );
    let bill = CreditFacts { bill: Some(50_000), ..f.clone() };
    assert_eq!(cost("endorsebill", json!([4, "02ab", 0.001]), &bill), 5_500_000 + fee);
    // Repaying adds retirebill's margin (SA-W6: 4th argument, default 50 bps), rounded up.
    assert_eq!(cost("retirebill", json!([4, 0.001]), &bill), 5_527_500 + fee);
    assert_eq!(cost("retirebill", json!([4, 0.001, 20_000]), &bill), 5_527_500 + fee, "in notes or sECX, the face leaves");
    assert_eq!(cost("retirebill", json!([4, 0.001, 0, 0]), &bill), 5_500_000 + fee, "margin 0 names the ask exactly");
    assert_eq!(cost("retirebill", json!([4, 0.001, 0, 9_999]), &bill), 6_875_000 + fee, "the FreeBank node's ceiling, 2,500");
    assert_eq!(
        pay("retirebill", json!([4, 0.001]), &bill).1,
        Approve::Action {
            text: "Repay bill #4: 50.000 g, paid in sECX at its reference house's rate plus 0.5%".into(),
            sats: Some(5_527_500 + fee)
        }
    );
    // getbill's face: face_mg on a gram node, amount (8-decimal sECX) on an older one.
    assert_eq!(crate::phone::bill_face(&json!({"face_mg": 50_000, "escrow": 0.001})), Some(50_000));
    assert_eq!(crate::phone::bill_face(&json!({"face_mg": 0.5})), None, "not whole mg: unknown, so a phone is asked");
    assert_eq!(crate::phone::bill_face(&json!({"amount": 0.0005})), Some(50_000));
    assert_eq!(crate::phone::bill_face(&json!({"escrow": 1})), None);
    // No rate posted, no pool, a bill (not yet in grams): the cost can't be read, so a phone is asked.
    let none = CreditFacts { grams: true, ..CreditFacts::default() };
    assert_eq!(cost("transfernote", json!([1, 300_000, 0.001, TO]), &none), u64::MAX);
    assert_eq!(cost("sendissued", json!([T, 5_000, TO]), &none), u64::MAX);
    assert_eq!(cost("swaptoken", json!([T, "sell", 1_000]), &none), u64::MAX);
    assert_eq!(cost("endorsebill", json!([4, "02ab", 0.001]), &CreditFacts { bill: Some(70), ..none.clone() }), u64::MAX);
    assert_eq!(cost("endorsebill", json!([4, "02ab", 0.001]), &f), u64::MAX, "no bill amount");
    assert_eq!(cost("swaptoken", json!([T, "sideways", 1_000]), &f), u64::MAX);
    // A house's rate from gethousecapital: its bid, and the 30-day highest ask that limits count at.
    assert_eq!(rate_of(&json!({"bid": 100_000, "ask": 101_000, "ask_30d_high": 125_000})), (Some(100_000), Some(125_000)));
    assert_eq!(rate_of(&json!({"bid": 100_000, "ask": 101_000})), (Some(100_000), Some(101_000)));
    assert_eq!(rate_of(&json!({"bid": null, "ask": null, "ask_30d_high": 0})), (None, None), "no rate posted");
    // A token the node didn't name, in words that can't break on odd input.
    let anon = CreditFacts { ticker: None, ..f.clone() };
    assert_eq!(pay("removetokenliquidity", json!(["é漢字abcdefgh", 5]), &anon).1, Approve::Action {
        text: "Take 5 shares out of token é漢字abcde…'s pool".into(),
        sats: Some(fee)
    });
    // The pool and token calls are credit payments wherever they come from, even without the node's unit.
    for m in ["swaptoken", "addtokenliquidity", "removetokenliquidity", "sendissued"] {
        assert!(CREDIT_PAYMENTS.contains(&m), "{m} goes through the phone");
        assert!(credit_payment(m, json!([T, 1]).as_array().unwrap(), None).is_some());
    }
}

#[tokio::test]
async fn weakening_the_setting_takes_the_phone_or_the_words() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    // On needs a phone with Face ID.
    assert!(h.phone.set_approve_over(Some(100_000_000), false).await.is_err());
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(100_000_000), false).await.unwrap();
    assert_eq!(h.phone.approve_over(), Some(100_000_000));
    // A lower amount: at once.
    h.phone.set_approve_over(Some(50_000_000), false).await.unwrap();
    // Off: the phone is asked, and nothing changes until it approves.
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.set_approve_over(None, false).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert_eq!(ap["what"], "change");
    assert!(ap["text"].as_str().unwrap().starts_with("Turn \"Approve sends on my phone\" off"));
    assert_eq!(h.phone.approve_over(), Some(50_000_000));
    h.feed(1, sim.req(40, "approve", json!({"id": ap["id"], "decline": true})));
    opened(&mut h, &mut sim, 2).await;
    assert_eq!(task.await.unwrap(), Err(ERR_APPROVE_DECLINED.to_string()));
    assert_eq!(h.phone.approve_over(), Some(50_000_000), "declined: still on");
    // With the recovery words (checked by the command), no phone is asked: it happens a day later.
    h.phone.set_approve_over(None, true).await.unwrap();
    opened(&mut h, &mut sim, 1).await;
    h.later(WORDS_WAIT_SECS);
    assert_eq!(h.phone.approve_over(), None);
    // Kept across a restart.
    h.phone.set_approve_over(Some(7), false).await.unwrap();
    h.restart();
    assert_eq!(h.phone.approve_over(), Some(7));
}

// ----- house notes against a real node (ignored; FB_CREDIT_RPC) ---------------------------------

/// freebankd's JSON-RPC with a user and password (a local test chain's).
struct RealRpc {
    url: String,
    user: String,
    pass: String,
    http: reqwest::Client,
}

impl Rpc for RealRpc {
    fn call<'a>(&'a self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, RpcFail>> {
        Box::pin(async move {
            let body = json!({"jsonrpc": "1.0", "id": "t", "method": method, "params": params});
            let r = self.http.post(&self.url).basic_auth(&self.user, Some(&self.pass)).json(&body).send().await;
            let v: Value = match r {
                Ok(r) => r.json().await.map_err(|e| RpcFail::rpc(-1, e.to_string()))?,
                Err(e) => return Err(RpcFail::rpc(-1, e.to_string())),
            };
            if !v["error"].is_null() {
                return Err(RpcFail::rpc(v["error"]["code"].as_i64().unwrap_or(-1), v["error"]["message"].as_str().unwrap_or("").to_string()));
            }
            Ok(v["result"].clone())
        })
    }
}

/// The phone's notes, houses and note actions against a real freebankd whose wallet holds 2.0 sECX of house 1's notes
/// (a local test chain). FB_CREDIT_RPC=http://127.0.0.1:<port> (user t, password t); blocks are made by the caller
/// between runs. `cargo test credit_real_node -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn credit_real_node() {
    let url = std::env::var("FB_CREDIT_RPC").expect("FB_CREDIT_RPC");
    let rpc = Arc::new(RealRpc { url, user: "t".into(), pass: "t".into(), http: reqwest::Client::new() });
    let mut h = harness(None);
    let n2 = h.now.clone();
    let (phone, rx) = Phone::new(&h.dir, rpc.clone(), h.ev.clone(), Arc::new(move || n2.load(Ordering::SeqCst))).unwrap();
    h.phone = phone;
    h.rx = rx;
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    assert_eq!(ask(&mut h, &mut sim, 1, 1, "status", json!({})).await["ok"]["credit"], true);

    let notes = ask(&mut h, &mut sim, 1, 2, "notes", json!({})).await;
    println!("notes: {}", notes["ok"]);
    let n = &notes["ok"][0];
    assert_eq!((n["house"].clone(), n["name"].clone(), n["state_name"].clone()), (json!(1), json!("leith"), json!("Open")));
    let held_before = n["amount"].as_f64().unwrap();
    let houses = ask(&mut h, &mut sim, 1, 3, "houses", json!({})).await;
    println!("houses: {}", houses["ok"]);
    assert_eq!(houses["ok"][0]["name"], "leith");

    // Within the limit: 0.01 sECX of notes to a fresh address of the same wallet.
    let to = rpc.call("getnewaddress", vec![json!(""), json!("legacy")]).await.unwrap();
    let r = ask(&mut h, &mut sim, 1, 4, "note-send", json!({"house": 1, "address": to, "amount": 0.01})).await;
    println!("note-send: {r}");
    assert!(r["ok"]["txid"].is_string(), "{r}");

    // A redeem whose amount no single holder's coins sum to: the node refuses, and the phone hears what to do.
    let r = ask(&mut h, &mut sim, 1, 5, "note-redeem", json!({"house": 1, "amount": 0.05})).await;
    println!("note-redeem 0.05: {r}");
    let e = r["err"].as_str().unwrap_or_default();
    assert!(e.contains("sum exactly") && e.contains("one of your own addresses"), "{r}");

    // Over the limit, held, then confirmed on the desktop: the 0.01 coin, redeemed whole... no: the rest, 1.99.
    let rest = ((held_before - 0.01) * 1e8).round() / 1e8;
    let r = ask(&mut h, &mut sim, 1, 6, "note-redeem", json!({"house": 1, "amount": rest})).await;
    println!("note-redeem {rest}: {r}");
    let confirm = r["ok"]["pending"].as_str().expect("held").to_string();
    let c = h.phone.confirm_send(&confirm, true, None).await;
    println!("confirmed: {:?}", c.as_ref().map(|c| c.txid.clone()));
    let f = sim.open(&h.next().await["d"]);
    println!("final: {f}");
    assert!(f["ok"]["txid"].is_string(), "{f}");
}

#[tokio::test]
async fn while_on_a_higher_phone_limit_or_removing_face_id_asks_a_phone() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    let mut sim2 = Sim::new();
    paired(&mut h, &mut sim2, 2).await;
    let ipad = h.phone.devices().iter().find(|d| d.passkey.is_none()).unwrap().id.clone();
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    // Lower: at once. Higher: within it the phone pays without the desktop, so a phone approves (re-review H1).
    h.phone.set_limit(&ipad, 0.05).await.unwrap();
    let p = h.phone.clone();
    let id = ipad.clone();
    let task = tokio::spawn(async move { p.set_limit(&id, 100_000.0).await });
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert!(ap["text"].as_str().unwrap().contains("pay up to 100000 sECX a day"), "{ap}");
    h.feed(1, sim.req(110, "approve", json!({"id": ap["id"], "decline": true})));
    opened(&mut h, &mut sim, 2).await;
    assert_eq!(task.await.unwrap(), Err(ERR_APPROVE_DECLINED.to_string()));
    assert_eq!(h.phone.devices().iter().find(|d| d.id == ipad).unwrap().limit_sats, 5_000_000);
    // The desktop's "Remove Face ID" asks too: that phone would then pay without it.
    let me = h.phone.devices().iter().find(|d| d.passkey.is_some()).unwrap().id.clone();
    let p = h.phone.clone();
    let task = tokio::spawn(async move { p.remove_passkey_asked(&me).await });
    approve_next(&mut h, &mut sim, &fid, 111).await;
    assert_eq!(task.await.unwrap(), Ok(()));
    assert_eq!(h.phone.approvers(), 0);
}

#[tokio::test]
async fn a_scheduled_card_answers_only_its_own_change_and_asks_rest_after_a_no() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    h.phone.set_approve_over(None, true).await.unwrap();
    let old = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    // Replaced by another change: the old card's Face ID makes nothing (re-review nit).
    h.later(5);
    h.phone.set_approve_over(Some(3 * ECX), true).await.unwrap();
    opened(&mut h, &mut sim, 2).await; // the old card goes, the new one comes
    let r = ask(&mut h, &mut sim, 1, 120, "approve", json!({"id": old["id"], "auth": fid.assert(&old["challenge"])})).await;
    assert_eq!(r["err"], ERR_APPROVE_GONE);
    assert_eq!(h.phone.approve_over(), Some(ECX));

    // A phone's first Face ID: declined, it isn't asked again for 10 minutes (re-review L6).
    h.phone.cancel_scheduled();
    opened(&mut h, &mut sim, 1).await;
    let mut sim2 = Sim::new();
    paired(&mut h, &mut sim2, 2).await;
    assert_eq!(ask(&mut h, &mut sim2, 2, 1, "auth-start", json!({"for": "add"})).await["err"], ERR_ADD_ASKED);
    let ap = opened(&mut h, &mut sim, 1).await.remove(0)["approve"].clone();
    assert!(ap["text"].as_str().unwrap().contains("paired 20"), "says when it was paired: {ap}");
    h.feed(1, sim.req(121, "approve", json!({"id": ap["id"], "decline": true})));
    opened(&mut h, &mut sim, 2).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(ask(&mut h, &mut sim2, 2, 2, "auth-start", json!({"for": "add"})).await["err"], ERR_ADD_REFUSED);
    assert!(h.quiet());
    h.later(601);
    assert_eq!(ask(&mut h, &mut sim2, 2, 3, "auth-start", json!({"for": "add"})).await["err"], ERR_ADD_ASKED);
}

#[test]
fn a_phone_link_that_failed_to_start_refuses_while_the_setting_is_on() {
    let dir = temp_dir("guard");
    let state = commands::PhoneState(Err("broken".into()));
    assert!(matches!(state.guard(&dir), Ok(None)), "off: nothing to ask");
    let store = Store::new(&dir);
    store.save_config(&Config { approve_over: Some(5), ..Config::default() }).unwrap();
    assert!(state.guard(&dir).err().is_some_and(|e| e.contains("didn't start")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_held_send_the_wallet_cant_pay_says_so_before_the_passphrase() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    paired(&mut h, &mut sim, 1).await;
    // 2 sECX: over the phone's limit (held), more than the stand-in wallet's 1.5.
    let r = ask(&mut h, &mut sim, 1, 1, "send", json!({"address": TO, "amount": 2})).await;
    let confirm = r["ok"]["pending"].as_str().unwrap().to_string();
    h.rpc.forget_calls();
    let e = h.phone.confirm_send(&confirm, true, None).await.unwrap_err();
    assert!(e.starts_with("Not enough sECX: the wallet has 1.5 and this payment is 2"), "{e}");
    assert_eq!(h.rpc.methods(), ["getbalance"], "no unlock, no send");
    assert_eq!(h.phone.held().len(), 1, "it keeps waiting");
}

/// A desktop unlock and a phone unlock at once, on the app's one relock guard: the screens (and the automatic house
/// attests) hold the wallet's client while they unlock; the phone reaches the same client through its door. Both finish.
#[tokio::test]
async fn a_desktop_unlock_and_a_phone_unlock_both_finish() {
    let (client, calls) = crate::rpc::stub::serve(|m, _| match m {
        "walletpassphrase" => Ok(Value::Null),
        _ => Err((-32601, "Method not found".into())),
    });
    let client = Arc::new(tokio::sync::Mutex::new(client));
    let guard = Arc::new(crate::wallet::RelockGuard::default());
    let dir = temp_dir("unlock-order");
    let rpc: Arc<dyn Rpc> = Arc::new(commands::NodeRpc(client.clone()));
    let (phone, _rx) = Phone::new(&dir, rpc, Arc::new(MockEvents::default()), Arc::new(unix_now)).unwrap();
    phone.share_relock_guard(guard.clone());
    // The screens hold the client, as an unlock from them does.
    let held = client.clone().lock_owned().await;
    // Meanwhile the phone's unlock starts.
    let p = phone.clone();
    let from_phone = tokio::spawn(async move { p.unlock_once("pw", 30).await.map_err(|e| e.plain()) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The screens' unlock, through the same guard.
    let from_screens = tokio::spawn(async move {
        let mut c = held;
        guard
            .run(30, || c.call_fresh_typed("walletpassphrase", vec![json!("pw"), json!(30)]), |_: &crate::rpc::RpcError| true)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    });
    let both = tokio::time::timeout(Duration::from_secs(5), async { (from_screens.await.unwrap(), from_phone.await.unwrap()) }).await;
    let (screens, phone_side) = both.expect("both unlocks finish");
    assert_eq!((screens, phone_side), (Ok(()), Ok(())));
    assert_eq!(calls.lock().unwrap().iter().filter(|(m, _)| m.ends_with("walletpassphrase")).count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same for a hosted wallet's unlock, which goes to that wallet.
#[tokio::test]
async fn a_desktop_unlock_and_a_hosted_unlock_both_finish() {
    let (mut client, calls) = crate::rpc::stub::serve(|m, _| match m {
        "walletpassphrase" => Ok(Value::Null),
        _ => Err((-32601, "Method not found".into())),
    });
    // Hosted wallets live only on the app's own node: one with a data folder and its cookie.
    let dir = temp_dir("hosted-unlock-order");
    std::fs::write(dir.join(".cookie"), "user:pass").unwrap();
    let url = client.url().unwrap().to_string();
    assert!(client.configure_local(&url, dir.clone()));
    let client = Arc::new(tokio::sync::Mutex::new(client));
    let guard = Arc::new(crate::wallet::RelockGuard::default());
    let rpc: Arc<dyn Rpc> = Arc::new(commands::NodeRpc(client.clone()));
    let (phone, _rx) = Phone::new(&dir, rpc, Arc::new(MockEvents::default()), Arc::new(unix_now)).unwrap();
    phone.share_relock_guard(guard.clone());
    let held = client.clone().lock_owned().await;
    let p = phone.clone();
    let hosted = tokio::spawn(async move { p.unlock_hosted("hosted-1", "pw", 30).await.map_err(|e| e.plain()) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let from_screens = tokio::spawn(async move {
        let mut c = held;
        guard
            .run(30, || c.call_fresh_typed("walletpassphrase", vec![json!("pw"), json!(30)]), |_: &crate::rpc::RpcError| true)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    });
    let both = tokio::time::timeout(Duration::from_secs(5), async { (from_screens.await.unwrap(), hosted.await.unwrap()) }).await;
    assert_eq!(both.expect("both unlocks finish"), (Ok(()), Ok(())));
    let methods: Vec<String> = calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
    assert_eq!(methods, ["walletpassphrase", "/wallet/hosted-1 walletpassphrase"], "the screens' first, then the hosted one");
    let _ = std::fs::remove_dir_all(&dir);
}

mod hosted;
mod nostr_link;

/// A round's node for the netting holds: "fund-pays" (house 5 pays 2.5 g), "fund-even" (house 5 pays nothing),
/// "sign-half" and "sign-more" (house 5 put in 0.5 and 0.6 sECX), "sign-refused" (the node refuses, sending nothing).
fn netting_node() -> (crate::commands::ClientState, crate::rpc::stub::Calls) {
    let (client, calls) = crate::rpc::stub::serve(|m, p| match m {
        "decodenetting" => Ok(match p[0].as_str().unwrap_or("") {
            "f0" => json!({"houses": [5, 6], "stage": "funding", "nets": [{"house": 5, "pays": 2500}, {"house": 6, "pays": 0}]}),
            "f1" => json!({"houses": [5, 6], "stage": "funding", "nets": [{"house": 5, "pays": 0}, {"house": 6, "pays": 2500}]}),
            "a5" => json!({"houses": [5, 6], "stage": "signing", "signed": [], "parts": [{"house": 5, "fundingcoins": 1, "fundingvalue": 0.5}]}),
            "a6" => json!({"houses": [5, 6], "stage": "signing", "signed": [], "parts": [{"house": 5, "fundingcoins": 1, "fundingvalue": 0.6}]}),
            "a7" => json!({"houses": [5, 6], "stage": "signing", "signed": [], "parts": [{"house": 5, "fundingcoins": 1, "fundingvalue": 0.3}]}),
            _ => return Err((-8, "not a round".into())),
        }),
        "fundnetting" => Ok(json!({"status": "funded", "round": "next"})),
        "signnetting" if p[1] == json!("a7") => Err((-4, "Refused: this house's part changed".into())),
        "signnetting" => Ok(json!({"status": "signed", "round": "next"})),
        _ => Err((-32601, "Method not found".into())),
    });
    (Arc::new(tokio::sync::Mutex::new(client)), calls)
}

fn called(calls: &crate::rpc::stub::Calls, method: &str) -> usize {
    calls.lock().unwrap().iter().filter(|(m, _)| m == method).count()
}

#[tokio::test]
async fn funding_a_round_the_house_pays_in_goes_to_the_phone_first() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    let (client, calls) = netting_node();
    // Paying nothing: no phone, funded at once.
    crate::house::fund_held(&client, Some(&h.phone), 5, "f1").await.unwrap();
    assert_eq!(called(&calls, "fundnetting"), 1);
    // Paying 2.5 g: the phone is asked, whatever the day's amount left, and nothing is funded until it approves.
    let (p, c2) = (h.phone.clone(), client.clone());
    let task = tokio::spawn(async move { crate::house::fund_held(&c2, Some(&p), 5, "f0").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(called(&calls, "fundnetting"), 1, "not funded before the phone says yes");
    let ap = approve_next(&mut h, &mut sim, &fid, 60).await;
    assert!(ap["text"].as_str().unwrap_or("").contains("2.500 g"), "{ap}");
    task.await.unwrap().unwrap();
    assert_eq!(called(&calls, "fundnetting"), 2);
    assert_eq!(h.phone.desk_left(), Some(ECX), "funding counts nothing: signing does");
}

#[tokio::test]
async fn signing_a_round_counts_its_coins_and_asks_the_phone_over_the_days_amount() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    let (client, calls) = netting_node();
    // 0.5 sECX in: within the day's 1 sECX, so it counts and is signed.
    crate::house::sign_held(&client, Some(&h.phone), 5, "a5").await.unwrap();
    assert_eq!(h.phone.desk_left(), Some(ECX / 2));
    // Refused by the node before anything went: its count comes back.
    assert!(crate::house::sign_held(&client, Some(&h.phone), 5, "a7").await.unwrap_err().contains("Refused"));
    assert_eq!(h.phone.desk_left(), Some(ECX / 2));
    // 0.6 more is over the day's amount: the phone is asked, and nothing is signed until it approves.
    let (p, c2) = (h.phone.clone(), client.clone());
    let task = tokio::spawn(async move { crate::house::sign_held(&c2, Some(&p), 5, "a6").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(called(&calls, "signnetting"), 2, "the 0.6 round isn't signed before the phone says yes");
    approve_next(&mut h, &mut sim, &fid, 61).await;
    task.await.unwrap().unwrap();
    assert_eq!(called(&calls, "signnetting"), 3);
    // Without the phone link on, nothing is held.
    crate::house::sign_held(&client, None, 5, "a6").await.unwrap();
    assert_eq!(called(&calls, "signnetting"), 4);
}

/// A payment that went out costing more than was counted (a fee the wallet set as it built it): the rest counts.
#[tokio::test]
async fn a_payment_that_cost_more_than_it_counted_counts_the_rest() {
    let mut h = harness(None);
    let mut sim = Sim::new();
    let fid = Authenticator::new(7);
    approver(&mut h, &mut sim, &fid).await;
    h.phone.set_approve_over(Some(ECX), false).await.unwrap();
    let cl = h.phone.clear_desktop(100_000, a_send(100_000)).await.unwrap();
    h.phone.count_more(&cl, 50_000);
    assert_eq!(h.phone.desk_left(), Some(ECX - 150_000));
    h.phone.count_more(&cl, 0);
    assert_eq!(h.phone.desk_left(), Some(ECX - 150_000));
    // Approved on a phone (not counted), or off: nothing to add to.
    h.phone.count_more(&Cleared::Approved, 50_000);
    h.phone.count_more(&Cleared::Off, 50_000);
    assert_eq!(h.phone.desk_left(), Some(ECX - 150_000));
}
