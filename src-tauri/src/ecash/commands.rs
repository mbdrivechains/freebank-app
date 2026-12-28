//! The eCash tab's commands. The wallets in the eCash node are watch-only and FreeBank signs (v0.2.6 security review
//! H1, H2): the main account's key comes from the words, which the wallet passphrase opens for each payment; the
//! bidding account's from its owner-only key file. Neither the passphrase nor a private key goes to the node.

use super::conn::{self, Conn};
use super::keys::{Account, AccountKey, AccountPub, Root};
use super::other;
use super::to_coins;
use super::wallet::{self, Balance, Record, Tx};
use crate::node::NodeManager;
use crate::phone::commands::PhoneState;
use crate::phone::Approve;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tauri::State;
use zeroize::Zeroizing;

/// A prepared payment is good for this long (the fee may change after).
const QUOTE_LIFE: Duration = Duration::from_secs(300);
const EXPIRED: &str = "That payment was prepared too long ago. Prepare it again.";
const NOT_READY: &str = "Set up your eCash wallet first.";

struct Pending {
    quote: wallet::Quote,
    to_bids: bool,
    /// From the bidding wallet back to the main one (signed with the key file; confirmed with no passphrase).
    from_bids: bool,
    /// A move into the bidding wallet: its address's place there, so the confirm can check the address is the words'
    /// own and not only ecash.json's.
    to_place: Option<(u32, u32)>,
    at: Instant,
}

/// Keep a prepared payment for its confirm, and give its id.
fn book(q: wallet::Quote, to_bids: bool, from_bids: bool) -> String {
    book_placed(q, to_bids, from_bids, None)
}

fn book_placed(q: wallet::Quote, to_bids: bool, from_bids: bool, to_place: Option<(u32, u32)>) -> String {
    let id = format!("{:016x}", rand::random::<u64>());
    let mut book = BOOK.lock().unwrap();
    book.retain(|_, p| p.at.elapsed() < QUOTE_LIFE);
    book.insert(id.clone(), Pending { quote: q, to_bids, from_bids, to_place, at: Instant::now() });
    id
}

/// A move into the bidding wallet pays the address the words' own bidding key gives at its booked place. ecash.json
/// alone named it when it was prepared, and the file may have been other then.
fn to_words_bids(p: &Pending, words_bids: &AccountPub) -> bool {
    p.to_place.is_some_and(|(b, i)| words_bids.address(b, i).is_ok_and(|a| a == p.quote.address))
}

/// For tests: whether the prepared payment `id` would pass that check, without using it.
#[cfg(test)]
pub(crate) fn booked_to_words_bids(id: &str, words_bids: &AccountPub) -> Option<bool> {
    BOOK.lock().unwrap().get(id).map(|p| to_words_bids(p, words_bids))
}

/// Take a prepared payment of the kind asked for (from the bidding wallet or the main one), if still good.
fn take(id: &str, from_bids: bool) -> Result<Pending, String> {
    let mut book = BOOK.lock().unwrap();
    match book.get(id) {
        Some(p) if p.from_bids == from_bids && p.at.elapsed() < QUOTE_LIFE => Ok(book.remove(id).unwrap()),
        _ => Err(EXPIRED.into()),
    }
}

static BOOK: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);

pub(crate) use super::uncertain::{after_send, must_spend};

#[derive(Debug, Serialize)]
pub struct Status {
    /// Why the eCash wallet can't be used now, in plain words (None: it can).
    pub problem: Option<String>,
    /// The eCash node took BitWindow's default login, which any program on this computer can use.
    pub default_login: bool,
    /// "none" (not set up for the words this app has), "ready", "missing" (set up, but the eCash node lacks the
    /// wallets: another node, or they were removed), "mismatch" (the record was found not to be the words' own:
    /// wallet::mismatched; set up again).
    pub state: &'static str,
    /// FreeBank has the recovery words saved (needed to set up).
    pub has_words: bool,
    /// Wallets of other words stay in the eCash node (watch-only, nothing secret): said on screen.
    pub earlier: bool,
    pub main: Option<Balance>,
    pub bids: Option<Balance>,
}

async fn settings(mgr: &NodeManager) -> crate::node::Settings {
    mgr.settings.lock().await.clone()
}

pub(crate) async fn connect(mgr: &NodeManager) -> Result<Conn, String> {
    conn::connect(&mgr.http, &settings(mgr).await, Some(&mgr.app_dir)).await
}

/// The record, if it is for the words this app has and the network the node is on.
fn record_for(mgr: &NodeManager, c: &Conn) -> Option<Record> {
    let r = wallet::read_record(&mgr.app_dir)?;
    (Some(&r.key_id) == crate::seed::sealed_key_id_hex(&mgr.app_dir).as_ref() && r.chain == wallet::chain_name(c.chain))
        .then_some(r)
}

/// The record, if it is for the words this app has, whatever the node says (no node needed).
fn own_record(mgr: &NodeManager) -> Result<Record, String> {
    let r = wallet::read_record(&mgr.app_dir).ok_or(NOT_READY)?;
    if Some(&r.key_id) != crate::seed::sealed_key_id_hex(&mgr.app_dir).as_ref() {
        return Err(NOT_READY.into());
    }
    Ok(r)
}

/// An eCash wallet is set up for the words this app has (its record, no node needed): there is something to read.
pub(crate) fn set_up(mgr: &NodeManager) -> bool {
    own_record(mgr).is_ok()
}

/// The wallets, if set up for the words this app has and present in the node.
pub(crate) async fn ready(mgr: &NodeManager) -> Result<(Conn, Record), String> {
    let c = connect(mgr).await?;
    let r = record_for(mgr, &c).ok_or(NOT_READY)?;
    for a in [Account::Main, Account::Bids] {
        if !wallet::open(&c, r.name(a)).await? {
            return Err(NOT_READY.into());
        }
    }
    Ok((c, r))
}

pub(crate) async fn status_of(mgr: &NodeManager) -> Status {
    let has_words = crate::seed::seed_path(&mgr.app_dir).is_file();
    let mut st = Status { problem: None, default_login: false, state: "none", has_words, earlier: false, main: None, bids: None };
    let c = match connect(mgr).await {
        Ok(c) => c,
        Err(e) => {
            st.problem = Some(e);
            return st;
        }
    };
    st.default_login = c.default_login;
    if wallet::mismatched(&mgr.app_dir) {
        st.state = "mismatch";
        return st;
    }
    let Some(r) = record_for(mgr, &c) else {
        st.earlier = wallet::read_record(&mgr.app_dir).is_some();
        return st;
    };
    let present = async {
        let mut ok = true;
        for a in [Account::Main, Account::Bids] {
            ok = ok && wallet::open(&c, r.name(a)).await? && wallet::holds(&c, r.name(a), &r.public(a)?).await?;
        }
        Ok::<_, String>(ok)
    };
    match present.await {
        Ok(true) => {}
        Ok(false) => {
            st.state = "missing";
            return st;
        }
        Err(e) => {
            st.problem = Some(e);
            return st;
        }
    }
    st.state = "ready";
    match (wallet::balance(&c, &r.main_name).await, wallet::balance(&c, &r.bids_name).await) {
        (Ok(m), Ok(b)) => {
            st.main = Some(m);
            st.bids = Some(b);
        }
        (Err(e), _) | (_, Err(e)) => st.problem = Some(e),
    }
    st
}

#[tauri::command]
pub async fn ecash_status(mgr: State<'_, Arc<NodeManager>>) -> Result<Status, String> {
    Ok(status_of(&mgr).await)
}

/// The eCash root from the saved words (the passphrase opens them).
async fn root_from_words(mgr: &NodeManager, pass: &Zeroizing<String>, chain: crate::seed::Chain) -> Result<(Root, String), String> {
    let (entropy, key_id) = crate::recovery::ops::open_saved_blocking(&mgr.app_dir, pass).await?;
    Ok((Root::from_words(&entropy, chain)?, crate::seed::key_id_hex(&key_id)))
}

/// Make the two watch-only eCash wallets from the saved recovery words, and the bidding key file. The passphrase opens
/// the words here; the node gets only the accounts' public keys.
#[tauri::command]
pub async fn ecash_setup(mgr: State<'_, Arc<NodeManager>>, passphrase: String) -> Result<Status, String> {
    let pass = Zeroizing::new(passphrase);
    let c = connect(&mgr).await?;
    let (root, key_id) = root_from_words(&mgr, &pass, c.chain).await?;
    let fp = root.fingerprint().to_string();
    let (main_name, bids_name) = wallet::names(&fp);
    let main = root.account(c.chain, Account::Main)?;
    let bids = root.account(c.chain, Account::Bids)?;
    drop(root);
    wallet::create(&c, &main_name, &main.public).await?;
    wallet::create(&c, &bids_name, &bids.public).await?;
    wallet::write_bids_key(&mgr.app_dir, &bids)?;
    let r = Record {
        key_id,
        chain: wallet::chain_name(c.chain).into(),
        fingerprint: fp,
        main_name,
        bids_name,
        main_xpub: main.public.to_record().0,
        bids_xpub: bids.public.to_record().0,
    };
    // A record it replaces is set aside, and the mismatch mark goes (wallet::keep_record). The node's wallets above
    // are only opened or made, never unloaded or replaced: one of the same name that isn't this one stops set-up.
    wallet::keep_record(&mgr.app_dir, &r)?;
    crate::activity::note("ecash: wallets set up");
    Ok(status_of(&mgr).await)
}

/// "Use this wallet in Sparrow or Electrum" (v0.7.3): the main eCash wallet's public side, for a watch-only copy
/// there. Whoever has it sees every address and payment of this wallet, but can't spend.
#[derive(Debug, Serialize)]
pub struct EcashExport {
    /// "main", "test" (Bitcoin's test prefixes: the other wallet runs as testnet) or "regtest".
    pub chain: String,
    /// The eCash root's fingerprint and the account's path: the key origin Sparrow asks for.
    pub fingerprint: String,
    pub path: String,
    pub zpub: String,
    pub xpub: String,
    /// Receive and change in one (BIP389), with the key origin.
    pub descriptor: String,
    /// The wallet's first receiving address: the other wallet should show the same one.
    pub first_address: String,
    /// The eCash node Sparrow connects to as Bitcoin Core: host:port, and its data folder when FreeBank runs it (where
    /// Sparrow finds the login). None when unknown.
    pub node: Option<String>,
    pub node_dir: Option<String>,
}

#[tauri::command]
pub async fn ecash_export(mgr: State<'_, Arc<NodeManager>>) -> Result<EcashExport, String> {
    let r = own_record(&mgr)?;
    let p = r.public(Account::Main)?;
    let s = settings(&mgr).await;
    Ok(EcashExport {
        chain: r.chain.clone(),
        fingerprint: r.fingerprint.clone(),
        path: p.path(),
        zpub: p.zpub(),
        xpub: p.xpub.to_string(),
        descriptor: p.descriptor_both()?,
        first_address: p.address(0, 0)?,
        node: conn::rpc_endpoint(&s).ok().filter(|a| !a.is_empty()),
        node_dir: s.l1_datadir.clone().filter(|d| !d.trim().is_empty()),
    })
}

/// The private side (v0.7.3), after the passphrase: whoever has it can spend this eCash wallet from anywhere. Wiped
/// when dropped (after it is sent).
#[derive(Serialize)]
pub struct EcashSecret {
    /// The eCash root, a master key: Sparrow's "Master Private Key (BIP32)", native segwit at its usual path.
    pub master_xprv: String,
    /// The main account's key: Electrum's "Use a master key".
    pub zprv: String,
}

impl std::fmt::Debug for EcashSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EcashSecret { .. }")
    }
}

impl Drop for EcashSecret {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.master_xprv.zeroize();
        self.zprv.zeroize();
    }
}

/// Show the main eCash wallet's private keys, once the passphrase opens the words and they give this wallet. While
/// "Approve sends on my phone" is on, a phone approves it too, as for the recovery words (v0.2.5 review H2).
#[tauri::command]
pub async fn ecash_export_private(
    mgr: State<'_, Arc<NodeManager>>,
    phone: State<'_, PhoneState>,
    passphrase: String,
) -> Result<EcashSecret, String> {
    let pass = Zeroizing::new(passphrase);
    if pass.is_empty() {
        return Err("Please enter your wallet passphrase.".into());
    }
    let r = own_record(&mgr)?;
    let chain = r.chain()?;
    let (root, _) = root_from_words(&mgr, &pass, chain).await?;
    let same = wallet::record_is_words(&mgr.app_dir, &r, &root, chain)?;
    let key = root.account(chain, Account::Main)?;
    if !same || key.public != r.public(Account::Main)? {
        return Err("These words don't give this eCash wallet's key.".into());
    }
    let out = EcashSecret { master_xprv: root.xprv().to_string(), zprv: key.zprv().to_string() };
    drop(key);
    drop(root);
    if let Some(p) = phone.guard(&mgr.app_dir)?.filter(|p| p.approve_over().is_some()) {
        p.request_approval(Approve::Change { text: "Show the eCash wallet's private key on the desktop".into() }).await?;
    }
    crate::activity::note("ecash: private key shown");
    Ok(out)
}

/// "Bring in coins from Sparrow or Electrum" (v0.7.3, other.rs): what other words' wallet holds on eCash, and the move
/// of it all into the main eCash wallet, prepared (`id`; empty when there is nothing to move).
#[derive(Debug, Serialize)]
pub struct OtherFound {
    pub id: String,
    /// "bip39" or "electrum".
    pub kind: &'static str,
    pub path: String,
    pub first_address: String,
    pub coins: usize,
    pub sats: u64,
    /// What this move takes, of those: coins and their worth.
    pub taking: usize,
    pub taking_sats: u64,
    /// Coins worth less than the fee to move them (left where they are), and coins beyond what one move takes (a
    /// second move, once this one confirms, brings them).
    pub small: usize,
    pub left_out: usize,
    /// The main eCash wallet's address they go to, what arrives and the fee.
    pub to: String,
    pub arrives: u64,
    pub fee: u64,
}

struct OtherMove {
    public: AccountPub,
    /// Where in the main account the move pays (branch, index), checked against the words' own key at the move.
    to_place: (u32, u32),
    tx: bitcoin::Transaction,
    spends: Vec<super::sign::Spend>,
    fee: u64,
    at: Instant,
}

static OTHER: LazyLock<Mutex<HashMap<String, OtherMove>>> = LazyLock::new(Default::default);

/// Find the coins of `words` (with the seed's own `passphrase`, empty for none) on eCash, and prepare moving them all
/// into the main eCash wallet. The words are dropped when this returns; the move needs them again.
#[tauri::command]
pub async fn ecash_other_find(mgr: State<'_, Arc<NodeManager>>, words: String, passphrase: String) -> Result<OtherFound, String> {
    let words = Zeroizing::new(words);
    let seed_pass = Zeroizing::new(passphrase);
    let (c, r) = ready(&mgr).await?;
    // Most likely reading first; the second only when the words are both Electrum's and valid BIP39 (other.rs).
    let readings: Vec<(other::Kind, AccountPub)> =
        other::candidates(&words, &seed_pass, c.chain)?.into_iter().map(|(k, key)| (k, key.public.clone())).collect();
    drop(words);
    drop(seed_pass);
    let mut pick = None;
    for (kind, public) in &readings {
        let coins = other::scan(&c, public).await?;
        if !coins.is_empty() || pick.is_none() {
            let had = !coins.is_empty();
            pick = Some((*kind, public.clone(), coins));
            if had {
                break;
            }
        }
    }
    let (kind, public, coins) = pick.ok_or("These words give no wallet.")?;
    let sats = coins.iter().try_fold(0u64, |a, k| a.checked_add(k.value)).ok_or("The coins' amounts don't add up.")?;
    let mut found = OtherFound {
        id: String::new(),
        kind: kind.name(),
        path: public.path(),
        first_address: public.address(0, 0)?,
        coins: coins.len(),
        sats,
        taking: 0,
        taking_sats: 0,
        small: 0,
        left_out: 0,
        to: String::new(),
        arrives: 0,
        fee: 0,
    };
    if coins.is_empty() {
        return Ok(found);
    }
    let (to, to_place) = wallet::new_address_placed(&c, &r.main_name, &r.public(Account::Main)?).await?;
    let m = other::sweep(&coins, c.script_of(&to)?, wallet::fee_rate(&c).await)?;
    found.taking = m.taken;
    found.taking_sats = m.taken_sats;
    found.small = m.small;
    found.left_out = coins.len() - m.taken - m.small;
    found.to = to;
    found.arrives = m.arrives;
    found.fee = m.fee;
    let id = format!("{:016x}", rand::random::<u64>());
    {
        let mut book = OTHER.lock().unwrap();
        book.retain(|_, m| m.at.elapsed() < QUOTE_LIFE);
        book.insert(id.clone(), OtherMove { public, to_place, tx: m.tx, spends: m.spends, fee: m.fee, at: Instant::now() });
    }
    found.id = id;
    crate::activity::note(&format!("ecash: other words: {} coins found", found.coins));
    Ok(found)
}

/// Sign the prepared move with the same words and send it. The wallet passphrase opens this wallet's own words: the
/// record must be theirs, and the move pay only their main account's address at the place booked when it was prepared.
#[tauri::command]
pub async fn ecash_other_move(
    mgr: State<'_, Arc<NodeManager>>,
    id: String,
    words: String,
    passphrase: String,
    wallet_passphrase: String,
) -> Result<String, String> {
    let words = Zeroizing::new(words);
    let seed_pass = Zeroizing::new(passphrase);
    let wallet_pass = Zeroizing::new(wallet_passphrase);
    if wallet_pass.is_empty() {
        return Err("Please enter your wallet passphrase.".into());
    }
    let (c, r) = ready(&mgr).await?;
    let (public, to_place) = {
        let book = OTHER.lock().unwrap();
        match book.get(&id) {
            Some(m) if m.at.elapsed() < QUOTE_LIFE => (m.public.clone(), m.to_place),
            _ => return Err("Those coins were found too long ago. Look for them again.".into()),
        }
    };
    let (root, _) = root_from_words(&mgr, &wallet_pass, c.chain).await?;
    drop(wallet_pass);
    let same = wallet::record_is_words(&mgr.app_dir, &r, &root, c.chain)?;
    let words_main = root.account(c.chain, Account::Main)?.public.clone();
    drop(root);
    if !same {
        return Err("These words don't give this eCash wallet's key.".into());
    }
    // The words must give the account the coins were found on; only then is the prepared move used up.
    let key = other::account_for(&words, &seed_pass, c.chain, &public)?;
    drop(words);
    drop(seed_pass);
    let m = {
        let mut book = OTHER.lock().unwrap();
        match book.get(&id) {
            Some(m) if m.at.elapsed() < QUOTE_LIFE && m.public == public => book.remove(&id).unwrap(),
            _ => return Err("Those coins were found too long ago. Look for them again.".into()),
        }
    };
    if !other::pays_only(&m.tx, &words_main, to_place) {
        return Err("The eCash node gave an address that isn't this wallet's. Nothing was done.".into());
    }
    let txid = m.tx.compute_txid().to_string();
    let hex = super::sign::sign(m.tx, &m.spends, &key)?;
    drop(key);
    let ceiling = super::sign::max_fee_rate(&hex, m.fee)?;
    let r = c.node().call_typed("sendrawtransaction", vec![serde_json::json!(hex), serde_json::json!(ceiling)]).await;
    let moved = other::move_answer(r, &txid);
    if moved.is_ok() {
        crate::activity::note("ecash: other words' coins moved in");
    }
    moved
}

#[tauri::command]
pub async fn ecash_receive(mgr: State<'_, Arc<NodeManager>>) -> Result<String, String> {
    let (c, r) = ready(&mgr).await?;
    let a = wallet::new_address(&c, &r.main_name, &r.public(Account::Main)?).await?;
    crate::given::record(&mgr.app_dir, "ecash", &a, None, "app");
    Ok(a)
}

/// The eCash wallets' payments as a CSV file, as Home's history exports FreeBank's (v0.6.8): in Documents, else the home
/// folder.
#[tauri::command]
pub async fn ecash_history_csv(app: tauri::AppHandle, mgr: State<'_, Arc<NodeManager>>) -> Result<crate::send::CsvSaved, String> {
    let (c, r) = ready(&mgr).await?;
    let list = with_deposits(wallet::history_n(&c, &r, 100_000).await?, &mgr.app_dir);
    let text = history_csv_text(&list, &crate::given::notes(&mgr.app_dir));
    let folder = crate::send::export_folder(&app, &mgr)?;
    let file = crate::send::save_csv_as(&folder, "freebank-ecash-history", &text, &crate::send::today())?;
    Ok(crate::send::CsvSaved { path: file.to_string_lossy().into_owned(), rows: list.len() })
}

/// The payments as the screen shows them: the node lists a deposit as two sends, each with minus the old treasury as
/// its fee, and the record of deposits makes them one row (a record that can't be read leaves the rows as listed;
/// Deposit says why). The screen and the CSV file both go through here.
fn with_deposits(list: Vec<wallet::Tx>, app_dir: &std::path::Path) -> Vec<wallet::Tx> {
    deposit::fold_into(list, &deposit::load(app_dir).unwrap_or_default())
}

fn history_csv_text(list: &[wallet::Tx], notes: &std::collections::HashMap<String, String>) -> String {
    use crate::send::{csv_text, ecx, iso_utc};
    let mut s = String::from("txid,time,wallet,category,amount,fee,confirmations,address,note\n");
    for t in list {
        let fields = [
            csv_text(&t.txid),
            iso_utc(t.time as i64),
            if t.wallet == "bids" { "bidding" } else { "eCash" }.to_string(),
            csv_text(&t.category),
            ecx(t.sats),
            if t.fee > 0 { ecx(t.fee as i64) } else { String::new() },
            t.confirmations.to_string(),
            csv_text(t.address.as_deref().unwrap_or("")),
            csv_text(t.address.as_deref().and_then(|a| notes.get(a)).map_or("", |n| n.as_str())),
        ];
        s.push_str(&fields.join(","));
        s.push('\n');
    }
    s
}

/// The main eCash wallet's address book with what each address received (`listreceivedbyaddress`, empty ones too), for
/// Settings › Wallet's list of addresses given out (v0.6.8).
pub(crate) async fn received_by_address(mgr: &NodeManager) -> Result<serde_json::Value, String> {
    let (c, r) = ready(mgr).await?;
    c.wallet(&r.main_name)
        .call_typed("listreceivedbyaddress", vec![serde_json::json!(0), serde_json::json!(true), serde_json::json!(true)])
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn ecash_history(mgr: State<'_, Arc<NodeManager>>) -> Result<Vec<Tx>, String> {
    let (c, r) = ready(&mgr).await?;
    Ok(with_deposits(wallet::history(&c, &r).await?, &mgr.app_dir))
}

#[derive(Debug, Serialize)]
pub struct QuoteView {
    pub id: String,
    pub address: String,
    pub to_bids: bool,
    /// What arrives, sats.
    pub sats: u64,
    pub fee: u64,
    /// What leaves the wallet: sats + fee.
    pub total: u64,
}

fn parse_amount(amount: &Option<String>) -> Result<Option<u64>, String> {
    match amount.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(a) => crate::phone::store::decimal_to_sats(a)
            .map(Some)
            .map_err(|_| "Enter the amount as a number of ECX, with at most 8 decimals.".into()),
    }
}

/// Prepare a payment from the main eCash wallet: to `address`, or into the bidding wallet when `to_bids` (an address
/// of the bidding wallet's, checked against its key). No amount: everything it can spend, less the fee.
#[tauri::command]
pub async fn ecash_send_prepare(
    mgr: State<'_, Arc<NodeManager>>,
    address: String,
    amount: Option<String>,
    to_bids: bool,
) -> Result<QuoteView, String> {
    let sats = parse_amount(&amount)?;
    let (c, r) = ready(&mgr).await?;
    prepare_send(&c, &r, &address, sats, to_bids).await
}

/// A payment from the main eCash wallet, prepared and booked (see ecash_send_prepare).
pub(crate) async fn prepare_send(c: &Conn, r: &Record, address: &str, sats: Option<u64>, to_bids: bool) -> Result<QuoteView, String> {
    let (address, to_place) = if to_bids {
        let (a, place) = wallet::new_address_placed(c, &r.bids_name, &r.public(Account::Bids)?).await?;
        (a, Some(place))
    } else {
        (address.trim().to_string(), None)
    };
    let q = wallet::quote(c, &r.main_name, &address, sats).await?;
    // The PSBT is checked now too, so a bad one is said before the passphrase is asked.
    let to = c.script_of(&q.address)?;
    let main = r.public(Account::Main)?;
    let checked = super::sign::check(&q.psbt, &main, &q.expect(to))?;
    super::reach::take_change(c.app_dir.as_deref(), &main, &checked)?;
    let (sats, fee) = (q.sats, q.fee);
    let id = book_placed(q, to_bids, false, to_place);
    Ok(QuoteView { id, address, to_bids, sats, fee, total: sats + fee })
}

/// What a phone is asked to approve for a payment from the main eCash wallet.
pub(crate) fn approve_text(to_bids: bool, sats: u64, address: &str) -> String {
    if to_bids {
        format!("Move {} ECX into the bidding wallet ({})", to_coins(sats), address)
    } else {
        format!("Send {} ECX to {}", to_coins(sats), address)
    }
}

/// Sign and send a prepared payment. The passphrase opens the words here (a wrong one leaves the payment prepared),
/// then "Approve sends on my phone" counts it or asks a phone, then FreeBank checks the node's payment and signs it.
#[tauri::command]
pub async fn ecash_send_confirm(
    mgr: State<'_, Arc<NodeManager>>,
    phone: State<'_, PhoneState>,
    id: String,
    passphrase: String,
) -> Result<String, String> {
    let pass = Zeroizing::new(passphrase);
    {
        let book = BOOK.lock().unwrap();
        let p = book.get(&id).ok_or(EXPIRED)?;
        if p.from_bids || p.at.elapsed() >= QUOTE_LIFE {
            return Err(EXPIRED.into());
        }
    }
    let (c, r) = ready(&mgr).await?;
    let (root, _) = root_from_words(&mgr, &pass, c.chain).await?;
    let key = root.account(c.chain, Account::Main)?;
    // A move into the bidding wallet went to an address checked against ecash.json's bidding xpub, as the file was when
    // it was prepared: the record must be the words' now (re-review L-F), and that address the words' own, or a file
    // swapped meanwhile could send it elsewhere.
    let words_bids = root.account(c.chain, Account::Bids)?.public.clone();
    let bids_ok = words_bids == r.public(Account::Bids)?;
    // Either account not the words': the mark is set (the eCash tab asks to set up again).
    wallet::record_is_words(&mgr.app_dir, &r, &root, c.chain)?;
    drop(root);
    if key.public != r.public(Account::Main)? {
        return Err("These words don't give this eCash wallet's key.".into());
    }
    // Only now, with the passphrase right: the prepared payment is used once.
    let p = take(&id, false)?;
    if p.to_bids && !(bids_ok && to_words_bids(&p, &words_bids)) {
        return Err("The bidding wallet on record isn't the one these words give. Nothing was sent; set up eCash again.".into());
    }
    let total = p.quote.sats + p.quote.fee;
    let guard = phone.guard(&mgr.app_dir)?.filter(|ph| ph.approve_over().is_some());
    let cleared = match guard {
        Some(ph) => Some(
            ph.clear_desktop(total, Approve::Action { text: approve_text(p.to_bids, p.quote.sats, &p.quote.address), sats: Some(total) })
                .await?,
        ),
        None => None,
    };
    let must = must_spend(&c, &mgr.app_dir, &r.main_name).await;
    let res = wallet::sign_and_send(&c, &p.quote, &key, must.as_deref()).await;
    after_send(&mgr.app_dir, &r.main_name, &res, &must);
    match res {
        Ok(txid) => Ok(txid),
        Err(f) => {
            // Given back only if nothing left FreeBank: a payment handed to the node stays counted (re-review M-B).
            if !f.sent {
                if let (Some(cl), Some(ph)) = (cleared, guard) {
                    ph.uncount(cl);
                }
            }
            crate::activity::note(&format!("ecash: not sent: {}", crate::activity::mask_numbers(&f.message)));
            Err(f.message)
        }
    }
}

/// Prepare moving eCash from the bidding wallet back into the main one: `amount`, or all of it. The money goes to an
/// address of the main wallet's, checked; the fee is shown before anything goes (re-review L-C).
#[tauri::command]
pub async fn ecash_bids_withdraw_prepare(mgr: State<'_, Arc<NodeManager>>, amount: Option<String>) -> Result<QuoteView, String> {
    let sats = parse_amount(&amount)?;
    let (c, r) = ready(&mgr).await?;
    prepare_move_back(&c, &r, sats).await
}

/// The move back, prepared and booked; its coins are held from the bidding loop while it is good, so a bid doesn't take
/// one and leave the move to fail.
pub(crate) async fn prepare_move_back(c: &Conn, r: &Record, sats: Option<u64>) -> Result<QuoteView, String> {
    let to = wallet::new_address(c, &r.main_name, &r.public(Account::Main)?).await?;
    let q = wallet::quote_from(c, &r.bids_name, &to, sats, true).await?;
    let bids = r.public(Account::Bids)?;
    let checked = super::sign::check(&q.psbt, &bids, &q.expect(c.script_of(&q.address)?))?;
    super::reach::take_change(c.app_dir.as_deref(), &bids, &checked)?;
    let coins = checked.tx.input.iter().map(|i| i.previous_output).collect();
    let (sats, fee) = (q.sats, q.fee);
    let id = book(q, false, true);
    super::bmm::hold(&id, coins);
    Ok(QuoteView { id, address: to, to_bids: false, sats, fee, total: sats + fee })
}

/// A move back done with, sent or not: its coins may bid again.
pub(crate) fn release_move_back(id: &str) {
    super::bmm::release(id);
}

/// Move it: signed with the bidding key file, so nothing is asked.
#[tauri::command]
pub async fn ecash_bids_withdraw_confirm(mgr: State<'_, Arc<NodeManager>>, id: String) -> Result<String, String> {
    let res = async {
        let (c, r) = ready(&mgr).await?;
        let key: AccountKey = wallet::read_bids_key(&mgr.app_dir, &r)?;
        let q = take(&id, true)?.quote;
        let must = must_spend(&c, &mgr.app_dir, &r.bids_name).await;
        let res = wallet::sign_and_send(&c, &q, &key, must.as_deref()).await;
        after_send(&mgr.app_dir, &r.bids_name, &res, &must);
        res.map_err(|f| f.message)
    }
    .await;
    // Held until its answer is in: a bid between the move's last check and its sending would make it fail.
    release_move_back(&id);
    res
}

// ---- Bidding for FreeBank blocks ----------------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct RoundView {
    pub height: u64,
    pub outcome: String,
    pub fee: u64,
    pub at: u64,
    pub txid: String,
}

#[derive(Debug, Serialize)]
pub struct BmmView {
    pub on: bool,
    pub bid: u64,
    pub daily_cap: u64,
    /// Bids won or live in the last 24 hours, sats.
    pub spent_today: u64,
    pub won_today: usize,
    /// What the loop said last (unix time, words).
    pub last: Option<(u64, String)>,
    /// The newest rounds first.
    pub rounds: Vec<RoundView>,
    /// The bidding key file's warning, while it stands (until "I've read this").
    pub key_warning: Option<String>,
}

fn bmm_view(b: &super::bmm::Bmm, app_dir: &std::path::Path) -> BmmView {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    BmmView {
        key_warning: wallet::key_warning(app_dir),
        on: b.on,
        bid: b.bid,
        daily_cap: b.daily_cap,
        spent_today: b.spent_today(now),
        won_today: b.rounds.iter().filter(|r| r.outcome == "won" && r.at + 86_400 > now).count(),
        last: super::bmm::RUNNER.last(),
        rounds: b
            .rounds
            .iter()
            .rev()
            .take(20)
            .map(|r| RoundView { height: r.height, outcome: r.outcome.clone(), fee: r.fee, at: r.at, txid: r.txid.clone() })
            .collect(),
    }
}

#[tauri::command]
pub async fn bmm_status(mgr: State<'_, Arc<NodeManager>>) -> Result<BmmView, String> {
    Ok(bmm_view(&super::bmm::RUNNER.get(&mgr.app_dir).await?, &mgr.app_dir))
}

/// "I've read this" under the bidding key file's warning: it goes, and bidding may be turned on again.
#[tauri::command]
pub async fn bmm_key_warning_read(mgr: State<'_, Arc<NodeManager>>) -> Result<BmmView, String> {
    wallet::key_warning_read(&mgr.app_dir)?;
    crate::activity::note("bmm: the bidding key file's warning was read");
    Ok(bmm_view(&super::bmm::RUNNER.get(&mgr.app_dir).await?, &mgr.app_dir))
}

/// Bidding on or off, the bid and the daily cap (eCash amounts as typed). Turning it on needs the eCash wallets.
#[tauri::command]
pub async fn bmm_set(mgr: State<'_, Arc<NodeManager>>, on: bool, bid: String, daily_cap: String) -> Result<BmmView, String> {
    crate::node::process::freebank_on()?;
    let bid = crate::phone::store::decimal_to_sats(bid.trim()).map_err(|_| "Enter the bid in ECX, with at most 8 decimals.")?;
    let cap =
        crate::phone::store::decimal_to_sats(daily_cap.trim()).map_err(|_| "Enter the daily cap in ECX, with at most 8 decimals.")?;
    if bid == 0 {
        return Err("The bid must be above zero.".into());
    }
    if cap < bid {
        return Err("The daily cap must be at least one bid.".into());
    }
    if on {
        // Bids are signed with the bidding key file: it must be there, and not found readable by others (set says).
        let (_, r) = ready(&mgr).await?;
        wallet::read_bids_key(&mgr.app_dir, &r)?;
    }
    let b = super::bmm::RUNNER.set(&mgr.app_dir, on, bid, cap).await?;
    crate::activity::note(if on { "bmm: bidding on" } else { "bmm: bidding off" });
    Ok(bmm_view(&b, &mgr.app_dir))
}

// ---- The eCash node's login (Settings › Node & connection) ------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct EcashLogin {
    /// The RPC address in use, host:port.
    pub rpc: String,
    /// What Settings holds (empty: the defaults).
    pub l1_rpc: String,
    pub l1_datadir: String,
    pub user: String,
    pub has_password: bool,
}

#[tauri::command]
pub async fn ecash_login_get(mgr: State<'_, Arc<NodeManager>>) -> Result<EcashLogin, String> {
    let s = settings(&mgr).await;
    Ok(EcashLogin {
        rpc: conn::rpc_endpoint(&s).unwrap_or_else(|e| e),
        l1_rpc: s.l1_rpc.clone().unwrap_or_default(),
        l1_datadir: s.l1_datadir.clone().unwrap_or_default(),
        user: s.l1_user.clone().unwrap_or_default(),
        has_password: conn::password_path(&mgr.app_dir).is_file(),
    })
}

/// Save the eCash node's address, data folder and login (each empty: the default), then say whether it answers.
#[tauri::command]
pub async fn ecash_login_set(
    mgr: State<'_, Arc<NodeManager>>,
    rpc: String,
    datadir: String,
    user: String,
    password: Option<String>,
) -> Result<Status, String> {
    save_login(&mgr, rpc, datadir, user, password).await?;
    Ok(status_of(&mgr).await)
}

/// Save the eCash node's address, data folder and login (each empty: the default). `password` None keeps the one saved
/// while the address stays on the same host, and on another host forgets the login (NodeManager::save_settings); Some("")
/// forgets it; any other is the login's new password, kept for the address saved with it.
pub(crate) async fn save_login(mgr: &NodeManager, rpc: String, datadir: String, user: String, password: Option<String>) -> Result<(), String> {
    let opt = |v: String| Some(v.trim().to_string()).filter(|x| !x.is_empty());
    let mut s = settings(mgr).await;
    s.l1_rpc = opt(rpc);
    s.l1_datadir = opt(datadir);
    s.l1_user = opt(user);
    let password = password.map(Zeroizing::new);
    if password.as_ref().is_some_and(|p| !p.is_empty()) {
        mgr.save_settings_retyped(s).await?;
    } else {
        mgr.save_settings(s).await?;
    }
    if let Some(p) = password {
        conn::save_password(&mgr.app_dir, Some(p.as_str()))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------------
// Deposit at par (v0.3.0 "In and out", deposit.rs): eCash from the main eCash wallet into FreeBank through the peg.

use super::deposit;

struct PendingDeposit {
    built: deposit::Built,
    ctip: deposit::Ctip,
    address: String,
    fb_wallet: Option<String>,
    sats: u64,
    at: Instant,
}

static DEPOSITS: LazyLock<Mutex<HashMap<String, PendingDeposit>>> = LazyLock::new(Default::default);
/// deposits.json is read, changed and written by one call at a time, and a deposit is confirmed by one at a time,
/// from the treasury's last check to its broadcast (security review M1).
static DEPOSIT_FILE: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
static DEPOSIT_SEND: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// What a deposit will do, shown before the passphrase is asked.
#[derive(Debug, Serialize)]
pub struct DepositQuote {
    pub id: String,
    /// What leaves for the treasury, at par.
    pub sats: u64,
    /// What FreeBank credits: sats less its deposit fee (deposit::FREEBANK_DEPOSIT_FEE).
    pub credited: u64,
    pub fee: u64,
    /// What leaves the eCash wallet: sats + fee.
    pub total: u64,
    /// The FreeBank address credited, and the wallet it is in (None: the main one).
    pub address: String,
    pub fb_wallet: Option<String>,
}

/// Prepare a deposit at par of `amount` eCash, or with `max` of everything the eCash wallet can spend less the fee,
/// from the main eCash wallet into the FreeBank wallet in use. Nothing is signed yet.
#[tauri::command]
pub async fn deposit_prepare(
    mgr: State<'_, Arc<NodeManager>>,
    client: State<'_, crate::commands::ClientState>,
    amount: Option<String>,
    max: Option<bool>,
) -> Result<DepositQuote, String> {
    // Legal (11-09): nothing is deposited into FreeBank where it isn't open (eCash's mainnet for now).
    crate::node::process::freebank_on()?;
    let max = max.unwrap_or(false);
    let sats = if max { 0 } else { parse_amount(&amount)?.ok_or("Enter the amount to deposit.")? };
    let (c, r) = ready(&mgr).await?;
    if must_spend(&c, &mgr.app_dir, &r.main_name).await.is_some() {
        return Err(MAY_HAVE_GONE.into());
    }
    let enforcer = settings(&mgr).await.enforcer;
    let ctip = deposit::treasury(&mgr.http, &enforcer, &c).await?;
    let (answer, fb_wallet) = {
        let mut fb = client.lock().await;
        let w = fb.wallet().map(str::to_string);
        let a = fb.call_fresh_typed("getdepositaddress", vec![]).await.map_err(|e| format!("FreeBank: {e}"))?;
        (a, w)
    };
    let address = deposit::plain_deposit_address(answer.as_str().ok_or("FreeBank gave no deposit address.")?)?;
    let acct = r.public(Account::Main)?;
    let coins = deposit::coins(&c, &r.main_name, &acct).await?;
    let rate = wallet::fee_rate(&c).await.ceil() as u64;
    let built = if max {
        deposit::build_max(&ctip, &address, &coins, rate)?
    } else {
        let (change_addr, _) = wallet::change_address(&c, &r.main_name, &acct).await?;
        let change = c.script_of(&change_addr)?;
        deposit::build(&ctip, &address, sats, &coins, rate, &change)?
    };
    if built.fee > wallet::MAX_FEE {
        return Err(format!("The fee would be {} ECX, more than FreeBank allows. Nothing was done.", to_coins(built.fee)));
    }
    let sats = built.deposit;
    let fee = built.fee;
    let id = format!("{:016x}", rand::random::<u64>());
    {
        let mut book = DEPOSITS.lock().unwrap();
        book.retain(|_, p| p.at.elapsed() < QUOTE_LIFE);
        book.insert(id.clone(), PendingDeposit { built, ctip, address: address.clone(), fb_wallet: fb_wallet.clone(), sats, at: Instant::now() });
    }
    Ok(DepositQuote { id, sats, credited: sats - deposit::FREEBANK_DEPOSIT_FEE, fee, total: sats + fee, address, fb_wallet })
}

const MAY_HAVE_GONE: &str = "Your last payment from this eCash wallet may still go out (the eCash node didn't say it took \
     it). Wait until it shows under Payments, or half an hour.";

/// Sign and send a prepared deposit. The passphrase opens the words here (a wrong one leaves it prepared) and the
/// deposit is signed; then "Approve sends on my phone" counts it or asks a phone; then, holding the send lock, the
/// treasury and every coin must still be unspent and the wallet clear of an uncertain payment; it is recorded in
/// deposits.json, and only then goes out (security review M1, L1).
#[tauri::command]
pub async fn deposit_confirm(
    mgr: State<'_, Arc<NodeManager>>,
    phone: State<'_, PhoneState>,
    id: String,
    passphrase: String,
) -> Result<String, String> {
    // Legal (11-09): nothing is deposited into FreeBank where it isn't open (eCash's mainnet for now).
    crate::node::process::freebank_on()?;
    let pass = Zeroizing::new(passphrase);
    if !DEPOSITS.lock().unwrap().get(&id).is_some_and(|p| p.at.elapsed() < QUOTE_LIFE) {
        return Err(EXPIRED.into());
    }
    let (c, r) = ready(&mgr).await?;
    let (root, _) = root_from_words(&mgr, &pass, c.chain).await?;
    wallet::record_is_words(&mgr.app_dir, &r, &root, c.chain)?;
    let key = root.account(c.chain, Account::Main)?;
    drop(root);
    if key.public != r.public(Account::Main)? {
        return Err("These words don't give this eCash wallet's key.".into());
    }
    let p = DEPOSITS.lock().unwrap().remove(&id).filter(|p| p.at.elapsed() < QUOTE_LIFE).ok_or(EXPIRED)?;
    // Signed before anything counts, so a failure here gives nothing back to give.
    let txid = p.built.tx.compute_txid().to_string();
    let hex = super::sign::sign(p.built.tx.clone(), &p.built.spends, &key)?;
    // Not kept through the phone's approval: signed already.
    drop(key);
    let ceiling = super::sign::max_fee_rate(&hex, p.built.fee)?;
    let total = p.sats + p.built.fee;
    let guard = phone.guard(&mgr.app_dir)?.filter(|ph| ph.approve_over().is_some());
    let cleared = match guard {
        Some(ph) => Some(
            ph.clear_desktop(total, Approve::Action { text: format!("Deposit {} ECX into FreeBank", to_coins(p.sats)), sats: Some(total) })
                .await?,
        ),
        None => None,
    };
    let give_back = || {
        if let (Some(cl), Some(ph)) = (cleared, guard) {
            ph.uncount(cl);
        }
    };
    let _send = DEPOSIT_SEND.lock().await;
    // After the phone's approval, which can take minutes: the treasury and every coin must still be what it spends.
    let enforcer = settings(&mgr).await.enforcer;
    let still = async {
        if deposit::treasury(&mgr.http, &enforcer, &c).await? != p.ctip {
            return Err("Another deposit reached FreeBank's treasury first. Nothing was sent; prepare yours again.".to_string());
        }
        if must_spend(&c, &mgr.app_dir, &r.main_name).await.is_some() {
            return Err(MAY_HAVE_GONE.to_string());
        }
        for i in p.built.tx.input.iter().skip(1) {
            let out = c
                .node()
                .call_typed("gettxout", vec![serde_json::json!(i.previous_output.txid.to_string()), serde_json::json!(i.previous_output.vout), serde_json::json!(true)])
                .await
                .map_err(|e| format!("The eCash node: {e}"))?;
            if out.is_null() {
                return Err("A coin this deposit spends was spent meanwhile. Nothing was sent; prepare it again.".to_string());
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = still {
        give_back();
        return Err(e);
    }
    let rec = deposit::Record {
        txid: txid.clone(),
        hex: hex.clone(),
        sats: p.sats,
        fee: p.built.fee,
        address: p.address.clone(),
        time: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        state: "signed".into(),
        fb_wallet: p.fb_wallet.clone(),
    };
    {
        let _g = DEPOSIT_FILE.lock().await;
        let saved = deposit::load(&mgr.app_dir).and_then(|mut all| {
            all.push(rec.clone());
            deposit::save(&mgr.app_dir, &all)
        });
        if let Err(e) = saved {
            give_back();
            return Err(format!("FreeBank couldn't record the deposit, so it didn't send it: {e}"));
        }
    }
    let sent = c.node().call_typed("sendrawtransaction", vec![serde_json::json!(hex), serde_json::json!(ceiling)]).await;
    let state = match &sent {
        Ok(v) if v.as_str() == Some(txid.as_str()) => "sent",
        Err(e) if e.already_there() => "sent",
        // The node refused it (security review M2): nothing went out.
        Err(e) if e.did_nothing() => "failed",
        // Whatever else it answered, it may have gone out: kept as signed, and sent again by the list.
        _ => "signed",
    };
    {
        let _g = DEPOSIT_FILE.lock().await;
        if let Ok(mut all) = deposit::load(&mgr.app_dir) {
            if let Some(x) = all.iter_mut().find(|x| x.txid == txid) {
                x.state = state.into();
            }
            let _ = deposit::save(&mgr.app_dir, &all);
        }
    }
    match (state, sent) {
        ("sent", _) => {
            crate::activity::note("ecash: deposit sent");
            Ok(txid)
        }
        ("failed", Err(e)) => {
            give_back();
            Err(format!("The eCash node refused the deposit, so nothing went out: {}", e.for_ui()))
        }
        _ => {
            let inputs: Vec<bitcoin::OutPoint> = p.built.tx.input.iter().skip(1).map(|i| i.previous_output).collect();
            let fail = wallet::SendFail { sent: true, message: String::new(), txid: Some(txid.clone()), inputs };
            after_send(&mgr.app_dir, &r.main_name, &Err(fail), &None);
            Err("The eCash node didn't say it took the deposit, so it may have gone out. It shows under Deposits, and \
                 FreeBank sends it again if it didn't."
                .into())
        }
    }
}

/// A deposit as the screens show it.
#[derive(Debug, Serialize)]
pub struct DepositView {
    pub txid: String,
    pub sats: u64,
    pub fee: u64,
    pub address: String,
    pub time: u64,
    /// "signed", "sent", "confirmed" (on eCash, waiting for FreeBank), "credited", "failed".
    pub state: String,
    /// eCash confirmations (0 while waiting in the mempool).
    pub confirmations: i64,
}

/// The deposits FreeBank made, newest first, each followed: sent again if it may not have gone out, failed when it
/// can't confirm, its eCash confirmations, and whether FreeBank has credited it.
#[tauri::command]
pub async fn deposit_list(
    mgr: State<'_, Arc<NodeManager>>,
    client: State<'_, crate::commands::ClientState>,
) -> Result<Vec<DepositView>, String> {
    let _g = DEPOSIT_FILE.lock().await;
    let mut all = deposit::load(&mgr.app_dir)?;
    // The eCash wallet is asked only while a deposit waits for it: Home's balance card reads this list every 15 s.
    let ready = if all.iter().any(|r| r.state == "signed" || r.state == "sent") { ready(&mgr).await.ok() } else { None };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut changed = false;
    let mut views = Vec::new();
    for rec in all.iter_mut() {
        let mut confirmations = 0;
        let mut answered = false;
        if let Some((c, r)) = &ready {
            if rec.state == "signed" || rec.state == "sent" {
                let t = c.wallet(&r.main_name).call_typed("gettransaction", vec![serde_json::json!(rec.txid), serde_json::json!(true)]).await;
                match t {
                    Ok(t) => {
                        confirmations = t["confirmations"].as_i64().unwrap_or(0);
                        answered = true;
                        if rec.state == "signed" {
                            rec.state = "sent".into();
                            changed = true;
                        }
                        // Conflicted: another spend of the treasury or of its coins confirmed. Its coins are free again.
                        if confirmations < 0 {
                            let _ = c.wallet(&r.main_name).call_typed("abandontransaction", vec![serde_json::json!(rec.txid)]).await;
                            rec.state = "failed".into();
                            changed = true;
                        }
                    }
                    Err(_) if rec.state == "signed" => {
                        let ceiling = super::sign::max_fee_rate(&rec.hex, rec.fee).unwrap_or_else(|_| "0.001".into());
                        match c.node().call_typed("sendrawtransaction", vec![serde_json::json!(rec.hex), serde_json::json!(ceiling)]).await {
                            Ok(_) => {
                                rec.state = "sent".into();
                                changed = true;
                            }
                            Err(e) if e.already_there() => {
                                rec.state = "sent".into();
                                changed = true;
                            }
                            // Refused for good (its treasury or coins spent by another): it can't go out (review M2).
                            Err(e) if e.did_nothing() => {
                                rec.state = "failed".into();
                                changed = true;
                            }
                            Err(_) => {}
                        }
                    }
                    Err(_) => {}
                }
            }
        }
        if deposit::watch_for_credit(&rec.state, confirmations, answered, now.saturating_sub(rec.time)) {
            let mut fb = client.lock().await;
            let args = vec![serde_json::json!("*"), serde_json::json!(1000)];
            let got = match &rec.fb_wallet {
                Some(w) => fb.call_fresh_typed_in(w, "listtransactions", args).await,
                None => fb.call_fresh_typed_main("listtransactions", args).await,
            };
            if got.is_ok_and(|v| deposit::credited_in(&v, &rec.address, rec.sats)) {
                rec.state = "credited".into();
                changed = true;
            }
        }
        let state = if rec.state == "sent" && confirmations > 0 { "confirmed".to_string() } else { rec.state.clone() };
        views.push(DepositView {
            txid: rec.txid.clone(),
            sats: rec.sats,
            fee: rec.fee,
            address: rec.address.clone(),
            time: rec.time,
            state,
            confirmations,
        });
    }
    if changed {
        deposit::save(&mgr.app_dir, &all)?;
    }
    views.reverse();
    Ok(views)
}

#[cfg(test)]
mod csv_tests {
    use super::*;

    #[test]
    fn the_ecash_export() {
        let t = |wallet, category: &str, sats, fee, address: Option<&str>| wallet::Tx {
            wallet,
            txid: "ab".repeat(32),
            category: category.into(),
            sats,
            fee,
            confirmations: 3,
            time: 1_790_000_000,
            address: address.map(String::from),
        };
        let list = [t("main", "receive", 5_000_000, 0, Some("tb1qa")), t("bids", "send", -1_000, 226, None)];
        let notes = std::collections::HashMap::from([("tb1qa".to_string(), "=from the faucet".to_string())]);
        let text = history_csv_text(&list, &notes);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "txid,time,wallet,category,amount,fee,confirmations,address,note");
        assert_eq!(lines[1], format!("{},2026-09-21T14:13:20Z,eCash,receive,0.05000000,,3,tb1qa,'=from the faucet", "ab".repeat(32)));
        assert_eq!(lines[2], format!("{},2026-09-21T14:13:20Z,bidding,send,-0.00001000,0.00000226,3,,", "ab".repeat(32)));
    }

    /// The CSV file shows a deposit as one row with its own fee, as the screen does, not the node's two sends.
    #[test]
    fn the_ecash_export_folds_deposits_as_the_screen_does() {
        let d = std::env::temp_dir().join(format!("fb-ecash-csv-deposits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let rec = deposit::Record {
            txid: "aa".repeat(32),
            hex: String::new(),
            sats: 200_000_000,
            fee: 707,
            address: "XFreeBank".into(),
            time: 7,
            state: "credited".into(),
            fb_wallet: None,
        };
        deposit::save(&d, &[rec]).unwrap();
        let row = |sats: i64| wallet::Tx {
            wallet: "main",
            txid: "aa".repeat(32),
            category: "send".into(),
            sats,
            fee: 2_499_799_582,
            confirmations: 12,
            time: 1_790_000_000,
            address: None,
        };
        let list = with_deposits(vec![row(0), row(-2_699_800_000)], &d);
        let text = history_csv_text(&list, &Default::default());
        let lines: Vec<&str> = text.lines().skip(1).collect();
        assert_eq!(lines, [format!("{},2026-09-21T14:13:20Z,eCash,deposit,-2.00000000,0.00000707,12,XFreeBank,", "aa".repeat(32))]);
        // The command builds its file from these rows.
        let src = include_str!("commands.rs");
        let csv = src.split("pub async fn ecash_history_csv").nth(1).and_then(|r| r.split("\n}\n").next()).unwrap();
        assert!(csv.contains("with_deposits(wallet::history_n("), "{csv}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
