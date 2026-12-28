//! The app's two wallets in the eCash node, watch-only (v0.2.6 security review H1, H2): made from the accounts' public
//! keys, read, asked for addresses (each checked against the key derived here: review M3), and asked to fund payments
//! that `sign.rs` checks and signs here.

use super::conn::Conn;
use super::keys::{Account, AccountKey, AccountPub};
use super::sign::{self, Expect};
use super::{sats_of, to_coins};
use crate::rpc::RpcError;
use crate::seed::Chain;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Core's RPC_WALLET_NOT_FOUND and RPC_WALLET_ALREADY_LOADED.
const WALLET_NOT_FOUND: i64 = -18;
const WALLET_ALREADY_LOADED: i64 = -35;

/// What the app keeps about its eCash wallets (`<app data>/wallet/ecash.json`): only public things. The wallets' names
/// carry the eCash root's fingerprint, so other words make other wallets beside them (review L1); the key id says which
/// words (seed.rs's header); the accounts' xpubs are what every address and payment is checked against.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub key_id: String,
    pub chain: String,
    pub fingerprint: String,
    pub main_name: String,
    pub bids_name: String,
    pub main_xpub: String,
    pub bids_xpub: String,
}

impl Record {
    pub fn chain(&self) -> Result<Chain, String> {
        match self.chain.as_str() {
            "test" => Ok(Chain::Test),
            other => Chain::from_name(other),
        }
    }

    pub fn name(&self, a: Account) -> &str {
        match a {
            Account::Main => &self.main_name,
            Account::Bids => &self.bids_name,
            // Another wallet's words are never kept (other.rs): it has no wallet here, and a name no wallet has (never
            // "", which is the node's default wallet).
            Account::Other => "freebank-no-other-wallet",
        }
    }

    pub fn public(&self, a: Account) -> Result<AccountPub, String> {
        let x = match a {
            Account::Main => &self.main_xpub,
            Account::Bids => &self.bids_xpub,
            Account::Other => return Err("FreeBank keeps no other wallet.".into()),
        };
        AccountPub::from_record(x, &self.fingerprint, self.chain()?, a)
    }
}

/// The wallets' names for an eCash root.
pub fn names(fingerprint: &str) -> (String, String) {
    (format!("freebank-ecash-{}", fingerprint), format!("freebank-bids-{}", fingerprint))
}

/// `name` is one `names` gives: one of FreeBank's own eCash wallets, watch-only (made with private keys disabled; the
/// keys come from the words). The eCash node's old chains' tidy deletes these with their folder, and no other wallet.
pub fn is_own_name(name: &str) -> bool {
    name.strip_prefix("freebank-ecash-")
        .or_else(|| name.strip_prefix("freebank-bids-"))
        .is_some_and(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn record_path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash.json")
}

/// The bidding account's private key: owner-only, kept so bids can be signed with nobody there.
pub fn bids_key_path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash-bids.key")
}

/// Beside the bidding key file while its warning stands: the file was found readable by other users of this computer,
/// and nobody has yet pressed "I've read this" under the warning.
pub fn key_warning_path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash-bids.key.was-readable")
}

/// The bidding key file's warning, while it stands: shown in the Bidding card whether bidding is on or off, and what
/// Turn on says instead of turning it on.
pub fn key_warning(app_dir: &Path) -> Option<String> {
    key_warning_path(app_dir).exists().then(|| {
        format!(
            "The bidding wallet's key file ({}) could be read by other users of this computer; FreeBank has made it \
             private again. If someone else uses this computer, move the bidding wallet's eCash back and keep bidding \
             off: its key may have been copied.",
            bids_key_path(app_dir).display()
        )
    })
}

/// "I've read this": the warning goes, and bidding may be turned on again.
pub fn key_warning_read(app_dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(key_warning_path(app_dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

pub fn read_record(app_dir: &Path) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(record_path(app_dir)).ok()?).ok()
}

pub fn write_record(app_dir: &Path, r: &Record) -> Result<(), String> {
    let p = record_path(app_dir);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    // Owner-only (re-review L-F): it names every address of both wallets.
    write_private(&p, &serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?)
}

/// What the eCash tab and every refusal of an address say while the record's mismatch mark stands.
pub const MISMATCH: &str = "Your eCash wallet's record doesn't match your recovery words, so FreeBank won't give out its \
     addresses. Set it up again in the eCash tab.";

/// The mark kept once the record was found not to be the words' own on a passphrase path (a payment, a deposit, the
/// private keys, a changer payment, a Bring in): while it stands the eCash tab asks to set up again, and no address of
/// the record's is given out (new_address_placed). Setting up again (keep_record) takes it away.
pub fn mismatch_path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash-mismatch")
}

pub fn mismatched(app_dir: &Path) -> bool {
    mismatch_path(app_dir).exists()
}

/// Whether the record's two accounts are the ones the words give (`root`, opened with the passphrase); when not, the
/// mark is set.
pub fn record_is_words(app_dir: &Path, r: &Record, root: &super::keys::Root, chain: Chain) -> Result<bool, String> {
    let mut same = true;
    for a in [Account::Main, Account::Bids] {
        let words = root.account(chain, a)?.public.clone();
        same = same && r.public(a).is_ok_and(|p| p == words);
    }
    if !same {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if let Some(d) = mismatch_path(app_dir).parent() {
            let _ = std::fs::create_dir_all(d);
        }
        write_private(&mismatch_path(app_dir), at.to_string().as_bytes())?;
    }
    Ok(same)
}

/// Set-up's record. One it replaces that isn't the same is set aside first as `ecash.json.mismatch-<unix ms>`, to see
/// what was in it (it holds no private keys: the two newest such copies are kept); then the mismatch mark goes.
pub fn keep_record(app_dir: &Path, r: &Record) -> Result<(), String> {
    let p = record_path(app_dir);
    if let Ok(old) = std::fs::read(&p) {
        if serde_json::from_slice::<Record>(&old).ok().as_ref() != Some(r) {
            set_aside(&p, &old)?;
        }
    }
    write_record(app_dir, r)?;
    match std::fs::remove_file(mismatch_path(app_dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

fn set_aside(p: &Path, bytes: &[u8]) -> Result<(), String> {
    const PREFIX: &str = "ecash.json.mismatch-";
    let dir = p.parent().ok_or("The eCash record has no folder.")?;
    let mut ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    while dir.join(format!("{PREFIX}{ms}")).exists() {
        ms += 1;
    }
    write_private(&dir.join(format!("{PREFIX}{ms}")), bytes)?;
    let mut copies: Vec<(u128, PathBuf)> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| {
            let e = e.ok()?;
            let at = e.file_name().to_str()?.strip_prefix(PREFIX)?.parse().ok()?;
            Some((at, e.path()))
        })
        .collect();
    copies.sort();
    for (_, old) in copies.iter().rev().skip(2) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Write `bytes` to `p` owner-only, as the seed file is (seed::write_private): a new file beside it, flushed to disk,
/// renamed over it, and the folder flushed, so a power cut leaves the old file or the new one, never an empty one.
pub(crate) fn write_private(p: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::seed::write_private(p, bytes)
}

pub fn write_bids_key(app_dir: &Path, key: &AccountKey) -> Result<(), String> {
    use std::io::Write;
    let p = bids_key_path(app_dir);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&p);
    let mut f = crate::node::install::private_file(&p).map_err(|e| format!("Couldn't write {}: {}", p.display(), e))?;
    f.write_all(key.to_file().as_bytes()).map_err(|e| e.to_string())
}

pub fn read_bids_key(app_dir: &Path, r: &Record) -> Result<AccountKey, String> {
    let p = bids_key_path(app_dir);
    let meta = std::fs::metadata(&p).map_err(|_| "The bidding wallet's key file is missing: set up again.")?;
    // Only this user's, and only theirs to read (re-review nit): a copy others can read may already be out.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::getuid() } {
            return Err(format!("The bidding wallet's key file ({}) belongs to another user: FreeBank won't use it.", p.display()));
        }
        if meta.mode() & 0o077 != 0 {
            // Made private again, bidding off at once, and the warning kept until it is read (key_warning): the key
            // comes from the words, so a new setup would give the same one. The key is still used to move the
            // bidding wallet's eCash back.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
            let was_on = super::bmm::RUNNER.stop();
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let kept = write_private(&key_warning_path(app_dir), at.to_string().as_bytes());
            crate::activity::note(&format!(
                "bmm: {}the bidding wallet's key file could be read by other users of this computer, so its key may \
                 have been copied. FreeBank made the file private again; bidding stays off until you've read the warning \
                 in the Bidding card.",
                if was_on { "bidding turned off: " } else { "" }
            ));
            if let Err(e) = kept {
                return Err(format!("{} ({e})", key_warning(app_dir).unwrap_or_else(|| p.display().to_string())));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    let text = zeroize::Zeroizing::new(std::fs::read_to_string(&p).map_err(|_| "The bidding wallet's key file can't be read.")?);
    let k = AccountKey::from_file(&text, r.chain()?, Account::Bids)?;
    if k.public != r.public(Account::Bids)? {
        return Err("The bidding wallet's key file isn't this wallet's.".into());
    }
    Ok(k)
}

pub fn chain_name(c: Chain) -> &'static str {
    match c {
        Chain::Main => "main",
        Chain::Regtest => "regtest",
        Chain::Test => "test",
    }
}

fn say(e: RpcError) -> String {
    match e {
        RpcError::Rpc { message, .. } => message,
        e => e.to_string(),
    }
}

/// Open a wallet if the node has it on disk. False: the node has no such wallet.
pub async fn open(conn: &Conn, name: &str) -> Result<bool, String> {
    let loaded = conn.node().call_typed("listwallets", vec![]).await.map_err(say)?;
    if loaded.as_array().is_some_and(|l| l.iter().any(|w| w == name)) {
        return Ok(true);
    }
    // load_on_startup: the node opens it again after a restart.
    match conn.node().call_typed("loadwallet", vec![json!(name), json!(true)]).await {
        Ok(_) | Err(RpcError::Rpc { code: WALLET_ALREADY_LOADED, .. }) => Ok(true),
        Err(RpcError::Rpc { code: WALLET_NOT_FOUND, .. }) => Ok(false),
        Err(e) => Err(format!("The eCash node couldn't open the wallet {}: {}", name, say(e))),
    }
}

/// Whether the wallet watches `acct`: watch-only, and its first receive and first change addresses are the account's.
pub async fn holds(conn: &Conn, name: &str, acct: &AccountPub) -> Result<bool, String> {
    Ok(holds_branch(conn, name, acct, 0).await? && holds_branch(conn, name, acct, 1).await?)
}

/// Whether the wallet is watch-only and its first address on `branch` (0 receive, 1 change) is the account's.
async fn holds_branch(conn: &Conn, name: &str, acct: &AccountPub, branch: u32) -> Result<bool, String> {
    let w = conn.wallet(name);
    let info = w.call_typed("getwalletinfo", vec![]).await.map_err(say)?;
    if info["private_keys_enabled"] != Value::Bool(false) {
        return Ok(false);
    }
    let first = acct.address(branch, 0)?;
    let a = w.call_typed("getaddressinfo", vec![json!(first)]).await.map_err(say)?;
    Ok(a["ismine"] == Value::Bool(true) || a["iswatchonly"] == Value::Bool(true))
}

/// Whether the wallet is watch-only with no keys at all: a wallet whose making stopped before its keys went in.
async fn blank(conn: &Conn, name: &str) -> Result<bool, String> {
    let w = conn.wallet(name);
    let info = w.call_typed("getwalletinfo", vec![]).await.map_err(say)?;
    if info["private_keys_enabled"] != Value::Bool(false) {
        return Ok(false);
    }
    let d = w.call_typed("listdescriptors", vec![]).await.map_err(say)?;
    Ok(d["descriptors"].as_array().is_some_and(|v| v.is_empty()))
}

/// When to rescan from on import: a little before the eCash fork's pinned block (nothing of this wallet's can be
/// older), or the start on regtest.
async fn rescan_from(conn: &Conn) -> Value {
    if conn.chain == Chain::Regtest {
        return json!(0);
    }
    match conn.node().call_typed("getblockheader", vec![json!(crate::network::current().pin_hash)]).await {
        Ok(h) => json!(h["time"].as_u64().unwrap_or(0).saturating_sub(7200)),
        Err(_) => json!(0),
    }
}

/// Make (or reuse) the watch-only wallet `name` for `acct`. A wallet of that name that isn't the account's, watch-only,
/// is refused: FreeBank never changes a wallet it didn't make.
pub async fn create(conn: &Conn, name: &str, acct: &AccountPub) -> Result<(), String> {
    if open(conn, name).await? {
        if holds(conn, name, acct).await? {
            return Ok(());
        }
        // Made here but not finished (a setup that stopped between making it and giving it the keys, or after the
        // receive keys): its keys go in now. Anything else isn't this one.
        if !(blank(conn, name).await? || holds_branch(conn, name, acct, 0).await?) {
            return Err(format!("Your eCash node already has a wallet called {} that isn't this one. FreeBank won't change it.", name));
        }
    } else {
        // Watch-only (no private keys), blank, descriptors, no passphrase (it holds nothing secret), opened again after
        // the node restarts.
        conn.node()
            .call_typed(
                "createwallet",
                vec![json!(name), json!(true), json!(true), json!(""), json!(false), json!(true), json!(true)],
            )
            .await
            .map_err(|e| format!("The eCash node couldn't make the wallet {}: {}", name, say(e)))?;
    }
    let ts = rescan_from(conn).await;
    let req = json!([
        {"desc": acct.descriptor(0)?, "active": true, "internal": false, "timestamp": ts},
        {"desc": acct.descriptor(1)?, "active": true, "internal": true, "timestamp": ts},
    ]);
    let r = conn
        .wallet(name)
        .without_timeout()
        .call_typed("importdescriptors", vec![req])
        .await
        .map_err(|e| format!("The eCash node couldn't take the wallet's public keys: {}", say(e)))?;
    if let Some(bad) = r.as_array().and_then(|v| v.iter().find(|x| x["success"] != Value::Bool(true))) {
        return Err(format!(
            "The eCash node couldn't take the wallet's public keys: {}",
            bad["error"]["message"].as_str().unwrap_or("no reason given")
        ));
    }
    if !holds(conn, name, acct).await? {
        return Err(format!("The wallet {} doesn't show the keys it was given.", name));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Balance {
    /// Spendable: confirmed, and the wallet's own unconfirmed change.
    pub trusted: u64,
    /// Coming in, not confirmed yet.
    pub pending: u64,
}

pub async fn balance(conn: &Conn, name: &str) -> Result<Balance, String> {
    let b = conn.wallet(name).call_typed("getbalances", vec![]).await.map_err(say)?;
    // Watch-only wallets report under "mine" in descriptor wallets (and "watchonly" in legacy ones).
    let part = if b["mine"].is_object() { &b["mine"] } else { &b["watchonly"] };
    Ok(Balance {
        trusted: sats_of(&part["trusted"]).unwrap_or(0),
        pending: sats_of(&part["untrusted_pending"]).unwrap_or(0),
    })
}

/// The place (branch, index) of `address` in `acct`, by what the node says of it, checked against the key derived
/// here. Refused if the node's description doesn't match (review M3: someone may have given the node other keys).
pub async fn place_of(conn: &Conn, name: &str, acct: &AccountPub, address: &str) -> Result<(u32, u32), String> {
    let a = conn.wallet(name).call_typed("getaddressinfo", vec![json!(address)]).await.map_err(say)?;
    let place = a["desc"].as_str().and_then(|d| acct.place_of_desc(d));
    match place {
        Some((b, i)) if acct.address(b, i)? == address => Ok((b, i)),
        _ => Err("The eCash node gave an address that isn't this wallet's. Nothing was done.".into()),
    }
}

/// A new receive address (branch 0) of the wallet, checked.
pub async fn new_address(conn: &Conn, name: &str, acct: &AccountPub) -> Result<String, String> {
    Ok(new_address_placed(conn, name, acct).await?.0)
}

/// The same, with its place in the account.
pub async fn new_address_placed(conn: &Conn, name: &str, acct: &AccountPub) -> Result<(String, (u32, u32)), String> {
    if conn.app_dir.as_deref().is_some_and(mismatched) {
        return Err(MISMATCH.into());
    }
    let v = conn.wallet(name).call_typed("getnewaddress", vec![json!(""), json!("bech32")]).await.map_err(say)?;
    let a = v.as_str().ok_or("The eCash wallet gave no address.")?.to_string();
    match place_of(conn, name, acct, &a).await? {
        (0, i) => {
            within_reach(conn, acct, (0, i))?;
            Ok((a, (0, i)))
        }
        _ => Err("The eCash node gave an address that isn't this wallet's. Nothing was done.".into()),
    }
}

/// A new address of the node's at `place` is no further past the ones this wallet has taken than a restore looks
/// (reach.rs), when the app's folder is known.
fn within_reach(conn: &Conn, acct: &AccountPub, place: (u32, u32)) -> Result<(), String> {
    match &conn.app_dir {
        Some(d) => super::reach::take(d, acct, place),
        None => Ok(()),
    }
}

/// A new change address (branch 1) of the wallet, checked.
pub async fn change_address(conn: &Conn, name: &str, acct: &AccountPub) -> Result<(String, (u32, u32)), String> {
    let v = conn.wallet(name).call_typed("getrawchangeaddress", vec![json!("bech32")]).await.map_err(say)?;
    let a = v.as_str().ok_or("The eCash wallet gave no change address.")?.to_string();
    match place_of(conn, name, acct, &a).await? {
        (1, i) => {
            within_reach(conn, acct, (1, i))?;
            Ok((a, (1, i)))
        }
        _ => Err("The eCash node gave a change address that isn't this wallet's. Nothing was done.".into()),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Tx {
    /// "main" or "bids".
    pub wallet: &'static str,
    pub txid: String,
    /// Core's category: "send", "receive", "generate", "immature"; or "deposit" (or "deposit_failed"), a deposit into
    /// FreeBank (`deposit::fold_into`).
    pub category: String,
    /// Signed: out is negative. Fees not included.
    pub sats: i64,
    /// The fee this wallet paid (sends only), sats.
    pub fee: u64,
    pub confirmations: i64,
    pub time: u64,
    pub address: Option<String>,
}

fn signed_sats(v: &Value) -> i64 {
    let f = v.as_f64().unwrap_or(0.0);
    (f * 100_000_000.0).round() as i64
}

/// Both wallets' newest payments, newest first.
pub async fn history(conn: &Conn, r: &Record) -> Result<Vec<Tx>, String> {
    history_n(conn, r, 100).await
}

/// The same, up to `count` from each wallet (the export takes them all, v0.6.8).
pub async fn history_n(conn: &Conn, r: &Record, count: u32) -> Result<Vec<Tx>, String> {
    let mut all = Vec::new();
    for (a, tag) in [(Account::Main, "main"), (Account::Bids, "bids")] {
        let list = conn
            .wallet(r.name(a))
            .call_typed("listtransactions", vec![json!("*"), json!(count), json!(0), json!(true)])
            .await
            .map_err(say)?;
        for t in list.as_array().into_iter().flatten() {
            all.push(Tx {
                wallet: tag,
                txid: t["txid"].as_str().unwrap_or("").to_string(),
                category: t["category"].as_str().unwrap_or("").to_string(),
                sats: signed_sats(&t["amount"]),
                fee: signed_sats(&t["fee"]).unsigned_abs(),
                confirmations: t["confirmations"].as_i64().unwrap_or(0),
                time: t["time"].as_u64().unwrap_or(0),
                address: t["address"].as_str().map(String::from),
            });
        }
    }
    // Newest first; rows of one time by confirmations, the newest first too.
    all.sort_by(|x, y| y.time.cmp(&x.time).then(x.confirmations.cmp(&y.confirmations)));
    Ok(all)
}

/// The fee rate for a payment, sat/vB: the node's estimate for 6 blocks, else 2 (eCash betanet's blocks are rarely
/// full), between 1 and 500 (rate_of).
pub async fn fee_rate(conn: &Conn) -> f64 {
    let est = conn.node().call_typed("estimatesmartfee", vec![json!(6)]).await.ok();
    rate_of(est.and_then(|e| e["feerate"].as_f64()))
}

/// The sat/vB rate for an estimate in BTC/kvB (None: 2), between 1 and 500, to 3 decimals: Core reads a fee_rate with
/// no more and refuses one with more as an invalid amount, and an estimate times 100,000 is often a float a hair off
/// (0.00007 gives 6.999999999999999).
pub fn rate_of(btc_per_kvb: Option<f64>) -> f64 {
    let r = btc_per_kvb.map(|e| e * 100_000.0).filter(|r| r.is_finite()).unwrap_or(2.0).clamp(1.0, 500.0);
    (r * 1000.0).round() / 1000.0
}

/// Wallet `name`'s confirmed coins: txid, vout and value.
async fn confirmed_coins(conn: &Conn, name: &str) -> Result<Vec<(String, u32, u64)>, String> {
    let list = conn.wallet(name).call_typed("listunspent", vec![json!(1)]).await.map_err(say)?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| Some((u["txid"].as_str()?.to_string(), u["vout"].as_u64()? as u32, sats_of(&u["amount"])?)))
        .collect())
}

/// The most any payment's fee may be (0.01 ECX), whatever its size; its rate is bounded too (Expect::max_rate).
pub const MAX_FEE: u64 = 1_000_000;

/// A payment ready to sign: what arrives where, the fee, and the node's unsigned PSBT.
#[derive(Debug, Clone)]
pub struct Quote {
    pub psbt: String,
    pub address: String,
    pub sats: u64,
    pub fee: u64,
    /// The fee rate asked for, sat/vB, rounded up: the fee may be no higher than this on the payment's largest size.
    pub rate: u64,
}

/// Fund a payment of `sats` to `address` from wallet `name`, or of everything it can spend (None), the fee then taken
/// from the amount.
pub async fn quote(conn: &Conn, name: &str, address: &str, sats: Option<u64>) -> Result<Quote, String> {
    quote_from(conn, name, address, sats, false).await
}

/// The same, from confirmed coins only (`confirmed_only`), for the bidding wallet: a lost bid's change is the wallet's
/// own unconfirmed coin, but it can't confirm before the bid does, and a stale bid never is mined; when it leaves the
/// eCash node and is abandoned, a payment spending its change would go with it.
pub async fn quote_from(conn: &Conn, name: &str, address: &str, sats: Option<u64>, confirmed_only: bool) -> Result<Quote, String> {
    let v = conn.node().call_typed("validateaddress", vec![json!(address)]).await.map_err(say)?;
    if v["isvalid"] != Value::Bool(true) {
        return Err("That isn't an eCash address.".into());
    }
    let coins = if confirmed_only { Some(confirmed_coins(conn, name).await?) } else { None };
    let (amount, max) = match sats {
        Some(s) if s > 0 => (s, false),
        Some(_) => return Err("Enter an amount above zero.".into()),
        None => {
            let total = match &coins {
                Some(c) => c.iter().map(|(_, _, v)| v).sum(),
                None => balance(conn, name).await?.trusted,
            };
            if total == 0 {
                return Err("There is nothing to send yet.".into());
            }
            (total, true)
        }
    };
    // Given inputs, the node spends those alone (an empty list would let it choose any).
    let inputs = match &coins {
        Some(c) if c.is_empty() => return Err("There isn't enough ECX for that and its fee.".into()),
        Some(c) => json!(c.iter().map(|(txid, vout, _)| json!({"txid": txid, "vout": vout})).collect::<Vec<_>>()),
        None => json!([]),
    };
    let rate = fee_rate(conn).await;
    let mut opts = json!({"fee_rate": rate, "replaceable": true});
    if max {
        opts["subtractFeeFromOutputs"] = json!([0]);
    }
    // Nodes on Core 32 (eCash 1.2.0, easynet-4.1) answer with a version-2 PSBT unless asked for version 0, the only one
    // the signing here reads: so ask for transaction version 2 (the default) and PSBT version 0. An older node takes
    // neither argument and answers with its help text (code -1): then ask again without them.
    let args = vec![inputs, json!([{ address: to_coins(amount) }]), json!(super::replay_locktime()), opts, json!(true)];
    let mut v0 = args.clone();
    v0.extend([json!(2), json!(0)]);
    let w = conn.wallet(name);
    let r = match w.call_typed("walletcreatefundedpsbt", v0).await {
        Err(RpcError::Rpc { code: -1, message }) if message.starts_with("walletcreatefundedpsbt") => {
            w.call_typed("walletcreatefundedpsbt", args).await
        }
        r => r,
    }
    .map_err(|e| match e {
        RpcError::Rpc { code: -4, message } if message.contains("Insufficient funds") => {
            "There isn't enough ECX for that and its fee.".to_string()
        }
        e => say(e),
    })?;
    let fee = sats_of(&r["fee"]).ok_or("The eCash node didn't say the fee.")?;
    let psbt = r["psbt"].as_str().ok_or("The eCash node gave no transaction.")?.to_string();
    let sats = if max { amount.saturating_sub(fee) } else { amount };
    Ok(Quote { psbt, address: address.to_string(), sats, fee, rate: rate.ceil() as u64 })
}

impl Quote {
    /// What the payment must be, to `to` (the address's script).
    pub fn expect(&self, to: bitcoin::ScriptBuf) -> Expect {
        Expect { to, sats: self.sats, fee: self.fee, max_fee: MAX_FEE, max_rate: self.rate + 1 }
    }
}

/// Why a payment didn't go through: before it left FreeBank (nothing went out), or after the signed transaction went
/// to the node, which then didn't say it took it (it may have gone out: re-review M-B).
#[derive(Debug, Clone, PartialEq)]
pub struct SendFail {
    pub sent: bool,
    pub message: String,
    pub txid: Option<String>,
    pub inputs: Vec<bitcoin::OutPoint>,
}

impl SendFail {
    fn before(message: String) -> SendFail {
        SendFail { sent: false, message, txid: None, inputs: Vec::new() }
    }
}

/// When a coin a prepared payment spends has been spent since: by a bid, another payment, or anything else.
pub const SPENT: &str = "A coin this payment spends has been spent since it was prepared, so nothing was sent. Prepare it again.";

/// Every coin `tx` spends still unspent, as the eCash node sees it with its mempool: a payment is prepared minutes
/// before it is signed, and its coins aren't locked meanwhile. No answer about a coin stops it too.
pub async fn coins_unspent(conn: &Conn, tx: &bitcoin::Transaction) -> Result<(), String> {
    for i in &tx.input {
        let o = i.previous_output;
        let out = conn
            .node()
            .call_typed("gettxout", vec![json!(o.txid.to_string()), json!(o.vout), json!(true)])
            .await
            .map_err(|e| format!("The eCash node: {}", say(e)))?;
        if out.is_null() {
            return Err(SPENT.into());
        }
    }
    Ok(())
}

/// Check the quote's PSBT and that its coins are still unspent, sign it here with `key`, and send it with a fee-rate
/// ceiling just above its own. `must_spend_one_of`: the coins of an earlier payment that may have gone out; this one
/// must spend one of them, so only one of the two can confirm.
pub async fn sign_and_send(
    conn: &Conn,
    q: &Quote,
    key: &AccountKey,
    must_spend_one_of: Option<&[bitcoin::OutPoint]>,
) -> Result<String, SendFail> {
    let to = conn.script_of(&q.address).map_err(SendFail::before)?;
    let checked =
        sign::check(&q.psbt, &key.public, &q.expect(to)).map_err(SendFail::before)?;
    super::reach::take_change(conn.app_dir.as_deref(), &key.public, &checked).map_err(SendFail::before)?;
    let inputs: Vec<bitcoin::OutPoint> = checked.tx.input.iter().map(|i| i.previous_output).collect();
    if let Some(earlier) = must_spend_one_of {
        if !inputs.iter().any(|i| earlier.contains(i)) {
            return Err(SendFail::before(
                "Your last payment from this wallet may still go out (the eCash node didn't say it took it). Wait until \
                 it shows under Payments, or half an hour."
                    .into(),
            ));
        }
    }
    coins_unspent(conn, &checked.tx).await.map_err(SendFail::before)?;
    let txid = checked.tx.compute_txid().to_string();
    let hex = sign::sign(checked.tx, &checked.spends, key).map_err(SendFail::before)?;
    let ceiling = sign::max_fee_rate(&hex, checked.fee).map_err(SendFail::before)?;
    match conn.node().call_typed("sendrawtransaction", vec![json!(hex), json!(ceiling)]).await {
        Ok(v) if v.as_str() == Some(txid.as_str()) => Ok(txid),
        // From here the signed payment is the node's: whatever it answers, it may have gone out.
        Ok(_) | Err(_) => Err(SendFail {
            sent: true,
            message: "The eCash node didn't say it took the payment, so it may have gone out. Look under Payments before \
                      sending again."
                .into(),
            txid: Some(txid),
            inputs,
        }),
    }
}
