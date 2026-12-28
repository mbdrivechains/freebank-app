//! Bidding for FreeBank blocks (BMM) from the bidding wallet (v0.2.6).
//!
//! The simple loop of the 2026-09-29 design ("Bid (M8)"),
//! on the FreeBank node's calls for an outside bidder (freebankd v0.2.16 and later, `src/rpc/misc.cpp`):
//! 1. On each new eCash tip T, the live rounds are settled first: `get_bmm_inclusions h*` names the eCash block that
//!    committed our FreeBank block, and `connect_block` connects it (won). Nothing named means "not yet": a round is
//!    lost only after three new tips with nothing (security review M2).
//! 2. Then, if bidding is on and the day's bids leave room under the cap, `get_block_template`. Its `prev_main_hash`
//!    must be T: a template for another tip is never bid on.
//! 3. The bid is built and signed here (review H1, L4), never by the eCash node: an M8, `OP_RETURN 00bf00 <130> <h*>
//!    <T in internal order>`, as output 0 (the enforcer reads only the first output), the whole bid as the fee, the
//!    change to the bidding wallet's change address (checked against its key), eCash's replay stamp. Its coin is a
//!    confirmed coin of the bidding wallet (checked to be its own by its key), or the coin of a lost bid the eCash
//!    node still holds: eCash nodes keep a stale bid (for up to two weeks), so the new bid replaces it (BIP125: a fee
//!    above the old by its size in sats), which frees the coin. It is sent with a fee-rate ceiling just above its own.
//!
//! What counts against the day's cap is decided here, never by what the eCash node says (re-review L-A): every bid of
//! the last 24 hours, except that each bid spends one coin, so of the bids on one coin at most one can confirm, and
//! only the largest of their fees counts. A round is recorded in bmm.json before its bid goes out, so neither a crash
//! nor an error from the node can leave a bid uncounted. Settings and the rounds are kept in
//! `<app data>/wallet/bmm.json`.

use super::conn::Conn;
use super::keys::AccountKey;
use super::sign::{self, Spend};
use super::wallet;
use super::{replay_locktime, sats_of, to_coins};
use crate::rpc::{FreeBankClient, RpcError};
use bitcoin::absolute::LockTime;
use bitcoin::script::PushBytesBuf;
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Txid, Witness};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// FreeBank's sidechain slot.
pub const SLOT: u8 = 130;
/// BIP301's M8 tag.
const M8_TAG: &str = "00bf00";
/// A bid coin keeps at least this much as change (well above the dust limit), else it isn't used.
pub const MIN_CHANGE: u64 = 1_000;
/// Rounds older than a day kept in bmm.json (every round of the last day is kept: the cap counts them).
const KEEP_ROUNDS: usize = 200;
const DAY: u64 = 86_400;
/// connect_block and get_bmm_inclusions are retried on this many new tips before a round counts as failed.
const MAX_TRIES: u32 = 5;
/// New tips with no inclusion before a round counts as lost.
const MISSES_FOR_LOST: u32 = 3;
/// New tips a paid round's block, still to connect, holds back another bid for its height (about three hours of eCash
/// blocks): long enough for a FreeBank node to come back, short enough that one block it never takes doesn't stop
/// bidding for good when no one else bids.
const MAX_WAITS: u32 = 18;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Bmm {
    pub on: bool,
    /// The bid per FreeBank block, sats (the eCash miner gets it as the fee).
    pub bid: u64,
    /// At most this much in bids in any 24 hours, sats.
    pub daily_cap: u64,
    pub rounds: Vec<Round>,
}

impl Default for Bmm {
    fn default() -> Self {
        // 0.0001 ECX a bid, as the ticker's refreshbmm in the docs; 0.005 ECX a day.
        Bmm { on: false, bid: 10_000, daily_cap: 500_000, rounds: Vec::new() }
    }
}

/// A bid's coin, as the bid spent it (so a replacement doesn't take the node's word for its value).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Coin {
    pub txid: String,
    pub vout: u32,
    pub value: u64,
    pub branch: u32,
    pub index: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Round {
    /// The eCash tip bid on (T), display order.
    pub main_tip: String,
    /// h*, as get_block_template gave it (internal order).
    pub critical: String,
    /// The FreeBank height of the block.
    pub height: u64,
    /// get_block_template's block object, for connect_block. Dropped once the round is final.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub block: Value,
    pub txid: String,
    pub fee: u64,
    pub at: u64,
    /// "live", "won", "lost", "replaced", "rejected" (the node refused the won block), "failed" (couldn't be settled).
    pub outcome: String,
    /// The eCash block that carried the bid, when won.
    pub main_block: Option<String>,
    /// New tips on which the FreeBank node gave no answer for it, and the last one counted (a pass every 10 seconds asks
    /// again on the same tip: a FreeBank node restarting for a minute is one try, not six).
    #[serde(default)]
    pub tries: u32,
    #[serde(default)]
    pub tried_tip: String,
    /// New tips seen with no inclusion, and the last one counted.
    #[serde(default)]
    pub misses: u32,
    #[serde(default)]
    pub last_tip: String,
    /// New tips on which a bid for its height waited on its block (paid, still to connect), and the last one counted.
    #[serde(default)]
    pub waits: u32,
    #[serde(default)]
    pub waited_tip: String,
    /// The bid was seen confirmed: paid, whatever the outcome.
    #[serde(default)]
    pub paid: bool,
    /// Nothing more to watch: its coin is the wallet's again (abandoned, replaced, or confirmed).
    #[serde(default)]
    pub freed: bool,
    #[serde(default)]
    pub coin: Option<Coin>,
}

pub fn path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("bmm.json")
}

/// The settings and rounds kept, or the defaults when there are none yet. Err when the file is there but can't be read:
/// its rounds hold what counts against the day's cap and the bids still to watch, so it is never taken for the defaults
/// (and then saved over).
pub fn load(app_dir: &Path) -> Result<Bmm, String> {
    let unreadable = |e: String| {
        format!(
            "FreeBank can't read its record of bids ({}): {}. It won't bid, or change the bidding settings, until it can.",
            path(app_dir).display(),
            e
        )
    };
    match std::fs::read(path(app_dir)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| unreadable(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Bmm::default()),
        Err(e) => Err(unreadable(e.to_string())),
    }
}

pub fn save(app_dir: &Path, b: &Bmm) -> Result<(), String> {
    let p = path(app_dir);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    wallet::write_private(&p, &serde_json::to_vec_pretty(b).map_err(|e| e.to_string())?)
}

impl Bmm {
    /// What counts against the cap now: the bids of the last 24 hours, the bids on one coin counting once, at the
    /// largest of their fees (only one of them can confirm). Nothing the eCash node said changes it.
    pub fn spent_today(&self, now: u64) -> u64 {
        self.spent_with(now, None)
    }

    /// What would count with one more bid of `fee` on `coin`: on a coin already bid on today (a replacement), the coin
    /// counts once, at the larger fee.
    pub fn spent_with(&self, now: u64, extra: Option<(&Coin, u64)>) -> u64 {
        let mut by_coin: std::collections::HashMap<(&str, u32), u64> = std::collections::HashMap::new();
        let mut total = 0u64;
        let today = self.rounds.iter().filter(|r| r.at + DAY > now).map(|r| (r.coin.as_ref(), r.fee));
        for (coin, fee) in today.chain(extra.map(|(c, f)| (Some(c), f))) {
            match coin {
                Some(c) => {
                    let most = by_coin.entry((c.txid.as_str(), c.vout)).or_insert(0);
                    *most = (*most).max(fee);
                }
                None => total = total.saturating_add(fee),
            }
        }
        by_coin.values().fold(total, |t, f| t.saturating_add(*f))
    }

    /// Drop the oldest rounds beyond KEEP_ROUNDS, but never one of the last 24 hours.
    pub fn prune(&mut self, now: u64) {
        let old = self.rounds.iter().take_while(|r| r.at + DAY <= now).count();
        let cut = old.min(self.rounds.len().saturating_sub(KEEP_ROUNDS));
        self.rounds.drain(..cut);
    }
}

/// The M8's data: tag, slot, h* as given (internal order), then T reversed from display order.
pub fn m8_data(critical: &str, main_tip: &str) -> Result<String, String> {
    let hex32 = |s: &str| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit());
    if !hex32(critical) || !hex32(main_tip) {
        return Err("The FreeBank node's block template had a malformed hash.".into());
    }
    let reversed: String = (0..32).rev().map(|i| &main_tip[2 * i..2 * i + 2]).collect();
    Ok(format!("{}{:02x}{}{}", M8_TAG, SLOT, critical.to_ascii_lowercase(), reversed.to_ascii_lowercase()))
}

/// A try on this tip that got no answer from the FreeBank node: counted once per new tip.
fn count_try(r: &mut Round, tip: &str) {
    if r.tried_tip != tip {
        r.tries += 1;
        r.tried_tip = tip.to_string();
    }
}

fn say(e: RpcError) -> String {
    match e {
        RpcError::Rpc { message, .. } => message,
        e => e.to_string(),
    }
}

/// What a tick did, for the screen's last line.
#[derive(Debug, Clone, PartialEq)]
pub enum Did {
    Nothing,
    /// Waiting: why (the cap, no coin, the node behind, ...).
    Waiting(String),
    Bid { txid: String, height: u64 },
}

/// The bidding wallet as a tick uses it: its name in the node and its key (from the owner-only key file).
pub struct Bids<'a> {
    pub name: &'a str,
    pub key: &'a AccountKey,
}

/// Keeping the rounds (to bmm.json) before a bid goes out: done, or why not.
pub type Kept = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;

/// Settle the live rounds against the new tip, and watch the decided ones' bids. Changes `b`; never fails as a whole.
async fn settle(b: &mut Bmm, conn: &Conn, fb: &FreeBankClient, bids: &Bids<'_>, tip: &str) {
    // The FreeBank chain's height: a round whose height it already has, with no inclusion of ours, went to another
    // bidder (the walk-through's second run: it used to wait three eCash blocks, half an hour on beta).
    let mut fb_height: Option<Option<u64>> = None;
    for r in b.rounds.iter_mut().filter(|r| r.outcome == "live" && r.main_tip != tip) {
        match fb.call_typed("get_bmm_inclusions", vec![json!(r.critical)]).await {
            Ok(list) => match list.as_array().and_then(|l| l.first()).and_then(Value::as_str) {
                Some(main) => match fb.call_typed("connect_block", vec![r.block.clone(), json!(main)]).await {
                    Ok(Value::Bool(true)) => {
                        r.outcome = "won".into();
                        r.main_block = Some(main.to_string());
                    }
                    Ok(_) => {
                        // Included, so paid; the node refused the block.
                        r.outcome = "rejected".into();
                        r.paid = true;
                        r.main_block = Some(main.to_string());
                    }
                    Err(_) => count_try(r, tip),
                },
                // "No inclusion yet": lost at once if the FreeBank chain already has a block at its height, else only after
                // a few new tips (the FreeBank node's eCash view may lag).
                None => {
                    if fb_height.is_none() {
                        fb_height = Some(fb.call_typed("getblockcount", vec![]).await.ok().and_then(|v| v.as_u64()));
                    }
                    if r.last_tip != tip {
                        r.misses += 1;
                        r.last_tip = tip.to_string();
                    }
                    if r.misses >= MISSES_FOR_LOST || fb_height.flatten().is_some_and(|h| h >= r.height) {
                        r.outcome = "lost".into();
                    }
                }
            },
            Err(_) => count_try(r, tip),
        }
        if r.outcome == "live" && r.tries >= MAX_TRIES {
            r.outcome = "failed".into();
        }
        if r.outcome == "won" || r.outcome == "rejected" {
            r.block = Value::Null;
        }
    }
    // Decided rounds whose bid may still move: confirmed (paid; a "lost" one connected after all if it can be), or out
    // of the mempool and unconfirmed (abandoned, so its coin is the wallet's again).
    let w = conn.wallet(bids.name);
    for r in b.rounds.iter_mut().filter(|r| !r.freed && matches!(r.outcome.as_str(), "lost" | "failed" | "rejected" | "won")) {
        let t = match w.call_typed("gettransaction", vec![json!(r.txid), json!(true)]).await {
            Ok(t) => t,
            // The wallet doesn't know it (never sent, or another wallet's): nothing to watch.
            Err(RpcError::Rpc { code: -5, .. }) => {
                r.freed = true;
                r.block = Value::Null;
                continue;
            }
            // No answer this time (the eCash node busy, restarting, the wallet not loaded): asked again next pass. Its
            // bid may still be in the mempool, to be replaced or abandoned.
            Err(_) => continue,
        };
        let conf = t["confirmations"].as_i64().unwrap_or(0);
        if conf > 0 {
            r.paid = true;
            if r.outcome != "won" && r.outcome != "rejected" && !r.block.is_null() {
                if let Some(main) = t["blockhash"].as_str() {
                    match fb.call_typed("connect_block", vec![r.block.clone(), json!(main)]).await {
                        Ok(Value::Bool(true)) => {
                            r.outcome = "won".into();
                            r.main_block = Some(main.to_string());
                        }
                        Ok(_) => {}
                        // No answer (the FreeBank node restarting): the block is kept and offered again next pass, as
                        // the node asks, until the FreeBank chain has a block at its height.
                        Err(_) => {
                            if fb_height.is_none() {
                                fb_height = Some(fb.call_typed("getblockcount", vec![]).await.ok().and_then(|v| v.as_u64()));
                            }
                            if !fb_height.flatten().is_some_and(|h| h >= r.height) {
                                continue;
                            }
                        }
                    }
                }
            }
            r.freed = true;
            r.block = Value::Null;
            continue;
        }
        if conf < 0 {
            // Its coin was spent by another bid (a replacement): nothing more.
            r.freed = true;
            r.block = Value::Null;
            continue;
        }
        if r.outcome == "won" {
            continue;
        }
        if conn.node().call_typed("getmempoolentry", vec![json!(r.txid)]).await.is_ok() {
            continue;
        }
        let abandoned = t["details"].as_array().is_some_and(|d| d.iter().any(|x| x["abandoned"] == Value::Bool(true)));
        if abandoned || w.call_typed("abandontransaction", vec![json!(r.txid)]).await.is_ok() {
            r.freed = true;
            r.block = Value::Null;
        }
    }
}

/// The smallest confirmed coin of the bidding wallet that pays `bid` and keeps MIN_CHANGE, checked to be its own by
/// its key.
async fn bid_coin(conn: &Conn, bids: &Bids<'_>, bid: u64) -> Result<Option<Coin>, String> {
    let list = conn.wallet(bids.name).call_typed("listunspent", vec![json!(1)]).await.map_err(say)?;
    let mut coins: Vec<Coin> = Vec::new();
    for u in list.as_array().into_iter().flatten() {
        let (Some(txid), Some(vout), Some(value), Some(desc), Some(spk)) = (
            u["txid"].as_str(),
            u["vout"].as_u64(),
            sats_of(&u["amount"]),
            u["desc"].as_str(),
            u["scriptPubKey"].as_str(),
        ) else {
            continue;
        };
        let Some((branch, index)) = bids.key.public.place_of_desc(desc) else { continue };
        if bids.key.public.script(branch, index)?.to_hex_string() != spk || value < bid + MIN_CHANGE {
            continue;
        }
        coins.push(Coin { txid: txid.into(), vout: vout as u32, value, branch, index });
    }
    // Not one a prepared move back spends: a bid with it would leave the move to fail.
    let held = held_coins();
    coins.retain(|c| !held.iter().any(|o| o.txid.to_string() == c.txid && o.vout == c.vout));
    coins.sort_by_key(|c| c.value);
    Ok(coins.into_iter().next())
}

/// How long a hold lasts: a prepared payment's life.
const HOLD_LIFE: std::time::Duration = std::time::Duration::from_secs(300);

/// Coins of the bidding wallet a prepared move back spends, by the move's id, and since when. The eCash node isn't asked
/// to lock them: a lock there outlives a move that is given up.
static HELD: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (Vec<OutPoint>, std::time::Instant)>>> =
    std::sync::LazyLock::new(Default::default);

/// Keep `coins` from bids for a prepared move back, `id`, until it is released or a prepared payment's life has passed.
pub fn hold(id: &str, coins: Vec<OutPoint>) {
    hold_since(id, coins, std::time::Instant::now());
}

pub(crate) fn hold_since(id: &str, coins: Vec<OutPoint>, at: std::time::Instant) {
    let mut h = HELD.lock().unwrap_or_else(|e| e.into_inner());
    h.retain(|_, (_, t)| t.elapsed() < HOLD_LIFE);
    h.insert(id.to_string(), (coins, at));
}

/// The move is sent, refused or given up: its coins may bid again.
pub fn release(id: &str) {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
}

/// The coins held now.
pub fn held_coins() -> Vec<OutPoint> {
    let h = HELD.lock().unwrap_or_else(|e| e.into_inner());
    h.values().filter(|(_, t)| t.elapsed() < HOLD_LIFE).flat_map(|(c, _)| c.iter().copied()).collect()
}

/// A lost bid the eCash node still holds, and what replacing it takes.
enum Stale {
    /// Replace it: its recorded coin, the fee the new bid must pay (the bid, or the old fee plus one sat a vbyte of the
    /// old bid, BIP125's least, whichever is more) and its txid.
    Replace(Coin, u64, String),
    /// Replacing it would cost more than twice the bid, though its coin could pay that: a higher bid replaces it.
    TooDear,
    /// None held, or its coin can't pay a replacement at this bid (a fresh coin then).
    No,
}

/// The newest lost bid with a recorded coin that the eCash node still holds, and what replacing it takes.
async fn stale_bid(b: &Bmm, conn: &Conn) -> Stale {
    let Some(r) = b.rounds.iter().rev().find(|r| (r.outcome == "lost" || r.outcome == "failed") && !r.freed && r.coin.is_some())
    else {
        return Stale::No;
    };
    let Ok(entry) = conn.node().call_typed("getmempoolentry", vec![json!(r.txid)]).await else { return Stale::No };
    let (Some(vsize), Some(coin)) = (entry["vsize"].as_u64(), r.coin.clone()) else { return Stale::No };
    let least = r.fee.saturating_add(vsize.min(400) + 1);
    let fee = b.bid.max(least);
    if fee <= 2 * b.bid && coin.value >= fee + MIN_CHANGE {
        Stale::Replace(coin, fee, r.txid.clone())
    } else if fee > 2 * b.bid && coin.value >= least + MIN_CHANGE {
        Stale::TooDear
    } else {
        Stale::No
    }
}

/// When the bidding wallet's coin is in a lost bid that a higher bid would replace, but this one can't: replacing it
/// would cost more than twice the bid.
pub const STALE_HOLDS: &str = "Your last bid still holds the bidding wallet's coin, and replacing it would cost more than \
     twice your bid. A higher bid replaces it; otherwise the eCash node lets it go within about two weeks.";

/// The bid transaction, unsigned: the coin in, the M8 first, the change after.
fn bid_tx(coin: &Coin, data_hex: &str, change: &ScriptBuf, fee: u64) -> Result<Transaction, String> {
    let data = hex::decode(data_hex).map_err(|e| e.to_string())?;
    let push = PushBytesBuf::try_from(data).map_err(|e| e.to_string())?;
    Ok(Transaction {
        version: Version::TWO,
        lock_time: LockTime::from_consensus(replay_locktime()),
        input: vec![TxIn {
            previous_output: OutPoint { txid: Txid::from_str(&coin.txid).map_err(|e| e.to_string())?, vout: coin.vout },
            script_sig: ScriptBuf::new(),
            sequence: Sequence(0xffff_fffd),
            witness: Witness::new(),
        }],
        output: vec![
            TxOut { value: Amount::ZERO, script_pubkey: ScriptBuf::new_op_return(&push) },
            TxOut { value: Amount::from_sat(coin.value - fee), script_pubkey: change.clone() },
        ],
    })
}

/// One pass: settle, then bid on the tip if there is room. `now` is unix seconds; `still_on` is asked again just
/// before a bid goes out (it may have been switched off, or its bid or cap changed, meanwhile: then this pass doesn't
/// bid), and `keep` is given the rounds, the new one included, to record before it does: if they can't be kept, the
/// bid isn't sent.
pub async fn tick(
    b: &mut Bmm,
    conn: &Conn,
    fb: &FreeBankClient,
    bids: &Bids<'_>,
    now: u64,
    still_on: &(dyn Fn() -> bool + Send + Sync),
    keep: &(dyn Fn(Vec<Round>) -> Kept + Send + Sync),
) -> Result<Did, String> {
    let tip = conn.node().call_typed("getbestblockhash", vec![]).await.map_err(say)?;
    let tip = tip.as_str().ok_or("The eCash node gave no tip.")?.to_string();
    settle(b, conn, fb, bids, &tip).await;
    if !b.on {
        return Ok(Did::Nothing);
    }
    if b.rounds.iter().any(|r| r.main_tip == tip) {
        return Ok(Did::Nothing);
    }
    // No room at all; whether this bid fits is decided once its coin and fee are known (a replacement's coin counts once).
    if b.spent_today(now) >= b.daily_cap {
        return Ok(Did::Waiting(format!("Today's bids have reached your cap of {} ECX.", to_coins(b.daily_cap))));
    }
    let t = match fb.call_typed("get_block_template", vec![]).await {
        Ok(t) => t,
        // -40: retry (the node is catching up, or the round isn't ready); -10: still syncing.
        Err(RpcError::Rpc { code: -40, message }) | Err(RpcError::Rpc { code: -10, message }) => {
            return Ok(Did::Waiting(format!("The FreeBank node isn't ready to bid: {}", message)))
        }
        Err(e) => return Err(format!("The FreeBank node gave no block to bid on: {}", say(e))),
    };
    let block = &t["block"];
    if block["prev_main_hash"].as_str() != Some(tip.as_str()) {
        return Ok(Did::Waiting("The FreeBank node's block is for another eCash block; trying again.".into()));
    }
    let height = block["height"].as_u64().unwrap_or(0);
    // A round for this height still open (its block not connected yet, so the node offers the height again): a second
    // bid for it would be paid for nothing.
    if let Some(r) = b.rounds.iter().find(|r| r.outcome == "live" && r.height == height) {
        return Ok(Did::Waiting(format!("Waiting for the bid on block {} to be decided.", r.height)));
    }
    // So does a round for it whose bid was paid and whose block is kept for connect_block (the FreeBank node erred on
    // it), for MAX_WAITS new tips; then bidding goes on, since a block the node never takes mustn't stop it for good.
    let paid_waiting = |r: &Round| r.height == height && r.outcome != "live" && r.paid && !r.freed && !r.block.is_null();
    if let Some(r) = b.rounds.iter_mut().find(|r| paid_waiting(r)) {
        if r.waited_tip != tip && r.waits <= MAX_WAITS {
            r.waits += 1;
            r.waited_tip = tip.clone();
            if r.waits > MAX_WAITS {
                crate::activity::note(&format!(
                    "bmm: stopped waiting on block {}'s connect after {} eCash blocks; bidding for its height again",
                    r.height, MAX_WAITS
                ));
            }
        }
        if r.waits <= MAX_WAITS {
            return Ok(Did::Waiting(format!("Waiting for the bid on block {} to be decided.", r.height)));
        }
    }
    let critical = t["critical_hash"].as_str().ok_or("The block template had no h*.")?.to_string();
    let data = m8_data(&critical, &tip)?;
    // The coin: a stale lost bid's (replacing it), else a confirmed one.
    let stale = stale_bid(b, conn).await;
    let (coin, fee, replaces) = match stale {
        Stale::Replace(c, f, old) => (c, f, Some(old)),
        held => {
            let Some(c) = bid_coin(conn, bids, b.bid).await? else {
                // Its coin may be in a bid still being decided.
                if let Some(r) = b.rounds.iter().rev().find(|r| r.outcome == "live") {
                    return Ok(Did::Waiting(format!("Waiting for the bid on block {} to be decided.", r.height)));
                }
                // Or in a lost bid the eCash node still holds, too dear to replace at this bid (a higher one would).
                if matches!(held, Stale::TooDear) {
                    return Ok(Did::Waiting(STALE_HOLDS.into()));
                }
                return Ok(Did::Waiting(format!(
                    "The bidding wallet needs a confirmed coin of at least {} ECX.",
                    to_coins(b.bid + MIN_CHANGE)
                )));
            };
            (c, b.bid, None)
        }
    };
    if b.spent_with(now, Some((&coin, fee))) > b.daily_cap {
        return Ok(Did::Waiting(format!("Today's bids have reached your cap of {} ECX.", to_coins(b.daily_cap))));
    }
    let (_, change_place) = wallet::change_address(conn, bids.name, &bids.key.public).await?;
    let change = bids.key.public.script(change_place.0, change_place.1)?;
    let tx = bid_tx(&coin, &data, &change, fee)?;
    let spend = Spend { vin: 0, place: (coin.branch, coin.index), value: coin.value, script: bids.key.public.script(coin.branch, coin.index)? };
    let unsigned_txid = tx.compute_txid();
    let hex = sign::sign(tx, &[spend], bids.key)?;
    if !still_on() {
        return Ok(Did::Nothing);
    }
    // Recorded before it goes out (re-review L-A): from here on the bid counts, whatever the node answers.
    let bid_txid = unsigned_txid.to_string();
    let before = b.rounds.clone();
    // A bid in place of a lost one: the old round stays watched until the node takes this one (it may refuse it, and
    // then the old bid still holds its coin). The two spend one coin, so the cap counts them once.
    b.rounds.push(Round {
        main_tip: tip.clone(),
        critical,
        height,
        block: block.clone(),
        txid: bid_txid.clone(),
        fee,
        at: now,
        outcome: "live".into(),
        main_block: None,
        tries: 0,
        tried_tip: String::new(),
        misses: 0,
        last_tip: tip,
        waits: 0,
        waited_tip: String::new(),
        paid: false,
        freed: false,
        coin: Some(coin),
    });
    b.prune(now);
    if let Err(e) = keep(b.rounds.clone()).await {
        b.rounds = before;
        return Err(format!("The bid couldn't be recorded, so it wasn't sent: {e}"));
    }
    // No fee-rate ceiling at the node (maxfeerate 0): a bid's whole value is its fee, so from about 0.187 ECX its rate
    // passes the 1 BTC/kvB the node takes as a ceiling at all. Its coin, fee and change are this app's own (bid_tx),
    // and the fee is the bid, checked against the cap above.
    match conn.node().call_typed("sendrawtransaction", vec![json!(hex), json!(0)]).await {
        Ok(Value::String(t)) if t == bid_txid => {
            // Taken in place of the old bid: that one can't confirm now.
            if let Some(old) = &replaces {
                if let Some(r) = b.rounds.iter_mut().find(|r| &r.txid == old) {
                    r.outcome = "replaced".into();
                    r.freed = true;
                    r.block = Value::Null;
                }
            }
            Ok(Did::Bid { txid: bid_txid, height })
        }
        // It may have gone out all the same: it stays recorded and counted, and is settled as any other.
        Ok(_) => Err("The eCash node answered the bid strangely. It may have gone out; it counts toward today's cap.".into()),
        Err(e) => Err(format!("The eCash node gave an error for the bid ({}). It may have gone out; it counts toward today's cap.", say(e))),
    }
}

// ---- The loop ---------------------------------------------------------------------------------------------------

/// The bidding loop's settings and rounds (bmm.json, read once), whether it is on (for the check just before a bid
/// goes out), and what its last pass said (unix time, words).
pub struct Runner {
    state: tokio::sync::Mutex<Option<Bmm>>,
    on: std::sync::atomic::AtomicBool,
    /// How many times the settings have been changed (set): a pass that read them before a change doesn't bid.
    changes: std::sync::atomic::AtomicU64,
    last: std::sync::Mutex<Option<(u64, String)>>,
}

pub static RUNNER: std::sync::LazyLock<Runner> = std::sync::LazyLock::new(Runner::fresh);

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The settings and rounds held, read from bmm.json the first time. A file that can't be read isn't held: it is read
/// again next time (so a file put right is seen), and until then nothing bids or saves over it.
fn loaded<'a>(g: &'a mut Option<Bmm>, app_dir: &Path) -> Result<&'a mut Bmm, String> {
    if g.is_none() {
        *g = Some(load(app_dir)?);
    }
    Ok(g.as_mut().expect("just set"))
}

impl Runner {
    fn fresh() -> Runner {
        Runner {
            state: tokio::sync::Mutex::new(None),
            on: std::sync::atomic::AtomicBool::new(false),
            changes: std::sync::atomic::AtomicU64::new(0),
            last: std::sync::Mutex::new(None),
        }
    }

    /// A runner of its own, for tests (the app has the one RUNNER).
    #[cfg(test)]
    pub(crate) fn new() -> Runner {
        Runner::fresh()
    }

    /// The settings' changes so far: read before the settings a pass works with (`unchanged_since`).
    pub fn changes(&self) -> u64 {
        self.changes.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Bidding is on, and the settings haven't changed since `seen` (changes): asked just before a bid goes out, so a
    /// pass that read the bid and cap before the person changed them doesn't bid with the old ones. The next pass does,
    /// with the new.
    pub fn unchanged_since(&self, seen: u64) -> bool {
        self.on.load(std::sync::atomic::Ordering::SeqCst) && self.changes() == seen
    }

    /// Keep the rounds (the bidding loop's, a new bid's included, before it goes out): the ones held change only once
    /// they are saved, so rounds that couldn't be kept aren't shown or saved later as if they had been.
    pub(crate) async fn keep_rounds(&self, app_dir: &Path, rounds: Vec<Round>) -> Result<(), String> {
        let mut g = self.state.lock().await;
        let cur = loaded(&mut g, app_dir)?;
        let next = Bmm { rounds, ..cur.clone() };
        save(app_dir, &next)?;
        *cur = next;
        Ok(())
    }

    /// The settings and rounds now. While the bidding key file's warning stands (wallet::key_warning), bidding is off,
    /// and kept off.
    pub async fn get(&self, app_dir: &Path) -> Result<Bmm, String> {
        let mut g = self.state.lock().await;
        let b = loaded(&mut g, app_dir)?;
        if b.on && wallet::key_warning(app_dir).is_some() {
            b.on = false;
            // Off as held either way; a file that can't be written now is written by the next change.
            let _ = save(app_dir, b);
        }
        self.on.store(b.on, std::sync::atomic::Ordering::SeqCst);
        Ok(b.clone())
    }

    /// Stop any bid about to go out (the check just before one does); the settings follow at the next `get`. Whether
    /// bidding was on.
    pub fn stop(&self) -> bool {
        self.on.swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// Change the settings (not the rounds) and keep them; held only once kept, so a change that couldn't be saved
    /// doesn't take effect anyway. Not on while the bidding key file's warning stands: that is what it says instead.
    pub async fn set(&self, app_dir: &Path, on: bool, bid: u64, daily_cap: u64) -> Result<Bmm, String> {
        if let Some(w) = on.then(|| wallet::key_warning(app_dir)).flatten() {
            return Err(w);
        }
        let mut g = self.state.lock().await;
        let b = loaded(&mut g, app_dir)?;
        let next = Bmm { on, bid, daily_cap, ..b.clone() };
        save(app_dir, &next)?;
        *b = next;
        self.changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.on.store(on, std::sync::atomic::Ordering::SeqCst);
        if !on {
            *self.last.lock().unwrap() = None;
        }
        Ok(b.clone())
    }

    pub fn last(&self) -> Option<(u64, String)> {
        self.last.lock().unwrap().clone()
    }

    fn say(&self, words: String) {
        *self.last.lock().unwrap() = Some((now(), words));
    }
}

/// Start the loop: a pass every 10 seconds for the app's life.
pub fn spawn(mgr: std::sync::Arc<crate::node::NodeManager>) {
    tauri::async_runtime::spawn(async move {
        loop {
            pass(&mgr).await;
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        }
    });
}

async fn pass(mgr: &crate::node::NodeManager) {
    if mgr.obliterated.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // Work on a copy, so changing the settings never waits on a slow connect_block; a change meanwhile stops this
    // pass's bid (unchanged_since).
    let seen = RUNNER.changes();
    let mut work = match RUNNER.get(&mgr.app_dir).await {
        Ok(b) => b,
        Err(e) => return RUNNER.say(e),
    };
    let busy = work.rounds.iter().any(|r| r.outcome == "live" || !r.freed);
    if !work.on && !busy {
        return;
    }
    let (conn, record) = match super::commands::ready(mgr).await {
        Ok(c) => c,
        Err(e) => return RUNNER.say(e),
    };
    let key = match wallet::read_bids_key(&mgr.app_dir, &record) {
        Ok(k) => k,
        Err(e) => return RUNNER.say(e),
    };
    // Found readable just now: bidding is off from here (this pass only settles what is out).
    if work.on && wallet::key_warning(&mgr.app_dir).is_some() {
        work.on = false;
        let _ = RUNNER.get(&mgr.app_dir).await;
    }
    let s = mgr.settings.lock().await.clone();
    // connect_block may take the node up to 3 minutes.
    let fb = crate::node::detect::local_client(&mgr.http, &s).with_timeout(std::time::Duration::from_secs(200));
    let before = work.rounds.clone();
    let bids = Bids { name: &record.bids_name, key: &key };
    let still_on = || RUNNER.unchanged_since(seen);
    let dir = mgr.app_dir.clone();
    let keep = move |rounds: Vec<Round>| -> Kept {
        let dir = dir.clone();
        Box::pin(async move { RUNNER.keep_rounds(&dir, rounds).await })
    };
    match tick(&mut work, &conn, &fb, &bids, now(), &still_on, &keep).await {
        Ok(Did::Bid { height, .. }) => {
            // The round's own fee: a replacement pays more than the bid set.
            let r = work.rounds.last();
            let fee = r.map_or(work.bid, |r| r.fee);
            let replaces = r.is_some_and(|r| work.rounds.iter().any(|x| x.outcome == "replaced" && x.coin == r.coin));
            let note = if replaces { " (in place of the last bid, on the same coin)" } else { "" };
            RUNNER.say(format!("Bid {} ECX for FreeBank block {}{}.", to_coins(fee), height, note));
            crate::activity::note("bmm: bid sent");
        }
        Ok(Did::Waiting(w)) => RUNNER.say(w),
        Ok(Did::Nothing) => {}
        Err(e) => RUNNER.say(e),
    }
    if work.rounds != before {
        let mut g = RUNNER.state.lock().await;
        if let Ok(cur) = loaded(&mut g, &mgr.app_dir) {
            cur.rounds = work.rounds;
            let _ = save(&mgr.app_dir, cur);
        }
    }
}
