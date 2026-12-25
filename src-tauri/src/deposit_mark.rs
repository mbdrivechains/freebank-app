//! Which coinbase credits are deposits from eCash, or refunds of cancelled withdrawals, when the wallet can't say. The
//! screens tell them from a won block by the address's label: "sidechain", which getdepositaddress gives a deposit
//! address, and withdraw.rs REFUND_LABEL, which the app gives a withdrawal's refund address. A wallet restored from its
//! words has the keys but not the labels, so both read as won blocks. The chain says what they are:
//! - A deposit's payout output is followed straight away by the deposit's record, an OP_RETURN holding the deposit
//!   serialized, which names the address it pays and the amount deposited.
//! - A refund has no record of its own, but its block holds the refund request, which names the withdrawal; the node's
//!   getwithdrawal (the chain's withdrawal table, not the wallet's) gives its refund address and amount, and the block
//!   is valid only if its coinbase pays exactly that (see refund_vouts).
//! - Output 0 is the block producer's and never a payout, so a credit there is a won block: it is never looked at.
//! Nothing is guessed: an output that is neither stays a won block. Home's list, History, a receipt and a phone's history
//! all go through here. The label is the app's view only: nothing is written to the wallet.

use crate::phone::BoxFuture;
use crate::rpc::FreeBankClient;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

/// The label getdepositaddress gives a deposit address, which the screens go by (receipts.ts coinKind).
pub const DEPOSIT_LABEL: &str = "sidechain";

/// A deposit record's script: OP_RETURN, the node's four marker bytes, then the deposit serialized, its op 'D' first.
const RECORD: &str = "6aacdcf66f44";

/// A refund request's script: OP_RETURN and the node's four marker bytes, then the withdrawal's id (32 bytes) and the
/// refund address's signature (65), 102 bytes in all (the node's CScript::IsWithdrawalRefundRequest).
const REQUEST: &str = "6afcd2e546";
const REQUEST_BYTES: usize = 102;

/// The node, for the calls this makes: the desktop's client, or a phone's door to it (phone::Door).
pub trait Ask: Send {
    fn ask<'a>(&'a mut self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, String>>;
}

impl Ask for FreeBankClient {
    fn ask<'a>(&'a mut self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(self.call_ui(method, params))
    }
}

/// What a coinbase output pays, for the screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Neither a deposit nor a refund (the screens call it a won block).
    Plain,
    Deposit,
    Refund,
}

/// Outputs looked at already, by txid:vout, with what each pays. A coinbase is read whole, so each of its outputs gets
/// its answer at once; a block never changes, so an answer holds. Nothing is kept from a reading that failed, so it is
/// tried again. Past CACHE_MAX the cache starts again.
static SEEN: LazyLock<Mutex<HashMap<(String, u32), Kind>>> = LazyLock::new(Mutex::default);
const CACHE_MAX: usize = 50_000;

/// A compact size: its value, and how many bytes it took.
fn compact_size(b: &[u8]) -> Option<(usize, usize)> {
    match *b.first()? {
        n @ 0..=0xfc => Some((n as usize, 1)),
        0xfd => Some((u16::from_le_bytes(b.get(1..3)?.try_into().ok()?) as usize, 3)),
        0xfe => Some((u32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as usize, 5)),
        _ => None, // far longer than any destination
    }
}

/// What a deposit record names: the destination the depositor gave, and the amount deposited in sats. After the op come
/// the slot (one byte), the destination (a compact size and its bytes) and the amount (8 bytes, little-endian).
fn record(script_hex: &str) -> Option<(String, i64)> {
    let b = hex::decode(script_hex.strip_prefix(RECORD)?).ok()?;
    let mut i = 1;
    let (len, n) = compact_size(b.get(i..)?)?;
    i += n;
    let dest = std::str::from_utf8(b.get(i..i.checked_add(len)?)?).ok()?.to_string();
    i += len;
    let amount = i64::from_le_bytes(b.get(i..i.checked_add(8)?)?.try_into().ok()?);
    Some((dest, amount))
}

/// Whether a destination, as the depositor wrote it, pays `address`: the address itself, or the full deposit address
/// `s<slot>_<address>_<six hex characters>` that getdepositaddress gives.
fn names(dest: &str, address: &str) -> bool {
    if dest == address {
        return true;
    }
    let full = || -> Option<bool> {
        let (slot, rest) = dest.strip_prefix('s')?.split_once('_')?;
        let (addr, check) = rest.rsplit_once('_')?;
        Some(
            !slot.is_empty()
                && slot.bytes().all(|c| c.is_ascii_digit())
                && addr == address
                && check.len() == 6
                && check.bytes().all(|c| c.is_ascii_hexdigit()),
        )
    };
    full().unwrap_or(false)
}

/// The addresses an output pays (decoderawtransaction writes "addresses"; later nodes write "address").
fn addresses(script: &Value) -> Vec<&str> {
    let mut out: Vec<&str> = script["addresses"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    out.extend(script["address"].as_str());
    out
}

/// The outputs of a decoded transaction (decoderawtransaction's answer) that pay deposits: each is followed by a deposit
/// record that names its address, for no more than was deposited (the node keeps a small fee).
pub fn deposit_vouts(tx: &Value) -> HashSet<u32> {
    let outs = tx["vout"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    outs.windows(2)
        .filter_map(|w| {
            let (pay, rec) = (&w[0], &w[1]);
            let (dest, deposited) = record(rec["scriptPubKey"]["hex"].as_str()?)?;
            let paid = crate::send::sats(&pay["value"])?;
            let n = u32::try_from(pay["n"].as_u64()?).ok()?;
            (paid > 0 && paid <= deposited && addresses(&pay["scriptPubKey"]).iter().any(|a| names(&dest, a))).then_some(n)
        })
        .collect()
}

/// A refund request's withdrawal id, as getwithdrawal takes it, from an output's script hex. The node copies the id's
/// bytes in as it holds them (GenerateWithdrawalRefundRequest), and writes an id byte-reversed, as a txid is.
fn refund_request(script_hex: &str) -> Option<String> {
    if script_hex.len() != 2 * REQUEST_BYTES || !script_hex.starts_with(REQUEST) {
        return None;
    }
    let b = hex::decode(script_hex).ok()?;
    let mut id = b.get(5..37)?.to_vec();
    if id.iter().all(|&x| x == 0) {
        return None; // the node refuses a null id
    }
    id.reverse();
    Some(hex::encode(id))
}

/// A block's refund requests (getblock's answer, transactions decoded), in the block's order: every output of every
/// transaction, as the block's check goes through them.
fn refund_requests(block: &Value) -> Vec<String> {
    block["tx"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|tx| tx["vout"].as_array().into_iter().flatten())
        .filter_map(|o| refund_request(o["scriptPubKey"]["hex"].as_str()?))
        .collect()
}

/// The coinbase outputs (decoded) that pay refunds, given what each of the block's requests is owed: its withdrawal's
/// refund address and amount in sats, in the block's order. As the node's block check claims them (validation.cpp,
/// ConnectBlock, at 88af1104: lines 5344-5348 keep output 0 for the producer, 5502-5540 note each request's refund
/// address script and amount, 5672 lets each deposit claim its payout, 6352-6380 let each refund claim one; the claim
/// is sidechain.cpp:420, the first output not claimed yet that is exactly the one owed): output 0 and the deposits'
/// outputs are claimed first, then each request claims the first unclaimed output paying exactly its amount to its
/// address. The node goes through the requests grouped by address and amount rather than in the block's order; an
/// output can only answer its own address and amount, so the outputs claimed are the same. A refund address is a plain
/// key address (the request's signature must come from it), which has one spelling, so its address stands for its
/// script. A request with nothing left to claim claims nothing: the block's check refuses such a block.
fn refund_vouts(coinbase: &Value, deposits: &HashSet<u32>, owed: &[(String, i64)]) -> HashSet<u32> {
    let outs = coinbase["vout"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut claimed: HashSet<u32> = deposits.clone();
    claimed.insert(0);
    let mut refunds = HashSet::new();
    for (address, amount) in owed {
        let hit = outs.iter().find_map(|o| {
            let n = u32::try_from(o["n"].as_u64()?).ok()?;
            let pays = !claimed.contains(&n)
                && crate::send::sats(&o["value"]) == Some(*amount)
                && addresses(&o["scriptPubKey"]).contains(&address.as_str());
            pays.then_some(n)
        });
        if let Some(n) = hit {
            claimed.insert(n);
            refunds.insert(n);
        }
    }
    refunds
}

/// A line (listtransactions, or a gettransaction detail) the screens would call a won block for want of a label: a
/// coinbase credit whose address has no label (none at all, or the empty one).
fn unlabelled_credit(e: &Value) -> bool {
    matches!(e["category"].as_str(), Some("generate" | "immature" | "orphan"))
        && e["amount"].as_f64().unwrap_or(0.0) > 0.0
        && e["label"].as_str().unwrap_or("").is_empty()
}

/// Such a line that may pay a deposit or a refund: any output but 0, the producer's.
fn candidate(e: &Value) -> bool {
    unlabelled_credit(e) && vout_of(e).is_some_and(|v| v > 0)
}

fn vout_of(e: &Value) -> Option<u32> {
    u32::try_from(e["vout"].as_u64()?).ok()
}

/// The cache's answer for txid:vout, if it has one.
fn seen(txid: &str, vout: u32) -> Option<Kind> {
    SEEN.lock().unwrap().get(&(txid.to_string(), vout)).copied()
}

/// Note what each of a coinbase's outputs pays. `rest`: the kind for an output that is neither a deposit nor a refund,
/// or None to note only those.
fn keep(txid: &str, coinbase: &Value, deposits: &HashSet<u32>, refunds: &HashSet<u32>, rest: Option<Kind>) {
    let outs: Vec<u32> =
        coinbase["vout"].as_array().into_iter().flatten().filter_map(|o| u32::try_from(o["n"].as_u64()?).ok()).collect();
    let mut seen = SEEN.lock().unwrap();
    if seen.len() + outs.len() > CACHE_MAX {
        seen.clear();
    }
    for n in outs {
        let kind = if deposits.contains(&n) {
            Some(Kind::Deposit)
        } else if refunds.contains(&n) {
            Some(Kind::Refund)
        } else {
            rest
        };
        if let Some(k) = kind {
            seen.insert((txid.to_string(), n), k);
        }
    }
}

/// Read the block that holds coinbase `txid` and note what each of the coinbase's outputs pays: deposits by their
/// records, refunds by the block's requests and the withdrawals they name. False: it couldn't be read now (the block,
/// or any of its withdrawals), so nothing is noted and it is looked at again next time.
async fn read_block(c: &mut impl Ask, txid: &str, blockhash: &str) -> bool {
    let Ok(block) = c.ask("getblock", vec![json!(blockhash), json!(2)]).await else { return false };
    // Only a block in the chain has passed the block check this reading leans on.
    if block["confirmations"].as_i64().unwrap_or(0) < 1 {
        return false;
    }
    let coinbase = &block["tx"][0];
    if coinbase["txid"].as_str() != Some(txid) {
        return false;
    }
    let deposits = deposit_vouts(coinbase);
    let mut owed = Vec::new();
    for id in refund_requests(&block) {
        let Ok(w) = c.ask("getwithdrawal", vec![json!(id)]).await else { return false };
        let (Some(address), Some(amount)) = (w["refunddestination"].as_str(), w["amount"].as_i64()) else { return false };
        owed.push((address.to_string(), amount));
    }
    let refunds = refund_vouts(coinbase, &deposits, &owed);
    keep(txid, coinbase, &deposits, &refunds, Some(Kind::Plain));
    true
}

/// A coinbase with no block to read: the wallet gives a block hash only while its block is in the chain, so this is an
/// orphaned block's. Its deposits are noted from its records (gettransaction's hex, if not given); a refund can't be told
/// without the block, so nothing else is noted, and it is looked at again next time.
async fn read_orphan(c: &mut impl Ask, txid: &str, hex: Option<String>) {
    let hex = match hex {
        Some(h) => h,
        None => match c.ask("gettransaction", vec![json!(txid)]).await {
            Ok(t) => match t["hex"].as_str() {
                Some(h) => h.to_string(),
                None => return,
            },
            Err(_) => return,
        },
    };
    let Ok(tx) = c.ask("decoderawtransaction", vec![json!(hex)]).await else { return };
    keep(txid, &tx, &deposit_vouts(&tx), &HashSet::new(), None);
}

/// Give the deposit or refund label, in this answer only, to the unlabelled lines the cache says pay one.
fn label(lines: &mut [Value], txid_of: impl Fn(&Value) -> Option<String>) {
    for e in lines.iter_mut().filter(|e| candidate(e)) {
        let (Some(txid), Some(vout)) = (txid_of(e), vout_of(e)) else { continue };
        match seen(&txid, vout) {
            Some(Kind::Deposit) => e["label"] = json!(DEPOSIT_LABEL),
            Some(Kind::Refund) => e["label"] = json!(crate::withdraw::REFUND_LABEL),
            Some(Kind::Plain) | None => {}
        }
    }
}

/// listtransactions' lines, with the deposits and refunds among the unlabelled coinbase credits labelled as the app's
/// addresses would have been.
pub async fn mark_list(c: &mut impl Ask, rows: &mut [Value]) {
    let mut tried = HashSet::new();
    for e in rows.iter().filter(|e| candidate(e)) {
        let (Some(txid), Some(vout)) = (e["txid"].as_str(), vout_of(e)) else { continue };
        if seen(txid, vout).is_none() && tried.insert(txid.to_string()) {
            match e["blockhash"].as_str() {
                Some(b) => {
                    read_block(c, txid, b).await;
                }
                None => read_orphan(c, txid, None).await,
            }
        }
    }
    label(rows, |e| e["txid"].as_str().map(String::from));
}

/// gettransaction's answer, the same for its details.
pub async fn mark_tx(c: &mut impl Ask, t: &mut Value) {
    let Some(txid) = t["txid"].as_str().map(String::from) else { return };
    let details = t["details"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let unknown = details.iter().filter(|e| candidate(e)).any(|e| vout_of(e).is_some_and(|v| seen(&txid, v).is_none()));
    if unknown {
        match t["blockhash"].as_str().map(String::from) {
            Some(b) => {
                read_block(c, &txid, &b).await;
            }
            None => read_orphan(c, &txid, t["hex"].as_str().map(String::from)).await,
        }
    }
    if let Some(d) = t["details"].as_array_mut() {
        label(d, |_| Some(txid.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::stub;

    const A: &str = "XkPvjfFq8Hj9wy9Wq3pRr1sBdXJxZ5nT2m";
    const B: &str = "XqWb3zRrJ7k2mMq1n9vH8u6tY5xC4pS3dF";

    /// A deposit record's script hex for `dest` and `amount` sats, as the node writes it (slot 130).
    fn rec(dest: &str, amount: i64) -> String {
        let mut b = vec![130u8, dest.len() as u8];
        b.extend(dest.as_bytes());
        b.extend(amount.to_le_bytes());
        b.extend([0u8; 12]); // the rest of the record: what follows isn't read
        format!("{RECORD}{}", hex::encode(b))
    }
    fn pay(n: u32, sats: i64, to: &str) -> Value {
        json!({"n": n, "value": sats as f64 / 1e8, "scriptPubKey": {"hex": "76a914", "addresses": [to]}})
    }
    fn data(n: u32, hex: &str) -> Value {
        json!({"n": n, "value": 0.0, "scriptPubKey": {"hex": hex}})
    }

    #[test]
    fn reads_the_record() {
        assert_eq!(record(&rec(A, 200_000_000)), Some((A.to_string(), 200_000_000)));
        assert_eq!(record("6aacdcf66f57"), None); // a withdrawal's op, and nothing after it
        assert_eq!(record(&rec(A, 5)[..30]), None); // cut short
        assert_eq!(record("6a24aa21a9ed"), None); // the witness commitment
    }

    #[test]
    fn full_deposit_addresses_name_their_address() {
        assert!(names(A, A));
        assert!(names(&format!("s130_{A}_0a1b2c"), A));
        assert!(names(&format!("s7_{A}_ABCDEF"), A));
        assert!(!names(&format!("s130_{A}_0a1b2"), A)); // five characters
        assert!(!names(&format!("s130_{A}_0a1b2z"), A));
        assert!(!names(&format!("sx_{A}_0a1b2c"), A));
        assert!(!names(&format!("s130_{B}_0a1b2c"), A));
        assert!(!names("D", A)); // a withdrawal bundle's change return
    }

    #[test]
    fn finds_deposits_by_their_record() {
        let tx = json!({"vout": [
            pay(0, 50_000, B),                               // the block's fees, to the winner
            pay(1, 199_999_000, A), data(2, &rec(A, 200_000_000)), // a deposit, less the node's fee
            pay(3, 99_999_000, B), data(4, &rec(&format!("s130_{B}_0a1b2c"), 100_000_000)),
            data(5, &rec(A, 500)),                           // dust: recorded, paid nothing
            data(6, "6a24aa21a9ed00"),
        ]});
        assert_eq!(deposit_vouts(&tx), HashSet::from([1, 3]));
    }

    #[test]
    fn a_record_must_name_the_output_before_it() {
        // The winner's output followed by a record for a deposit that paid nothing (dust, or a bundle's return):
        // the record names another address, or less than the output.
        let other = json!({"vout": [pay(0, 50_000, B), data(1, &rec(A, 500))]});
        assert!(deposit_vouts(&other).is_empty());
        let less = json!({"vout": [pay(0, 50_000, A), data(1, &rec(A, 500))]});
        assert!(deposit_vouts(&less).is_empty());
        let ret = json!({"vout": [pay(0, 50_000, B), data(1, &rec("D", 7_000_000))]});
        assert!(deposit_vouts(&ret).is_empty());
        // Later nodes write one "address"
        let one = json!({"vout": [
            {"n": 0, "value": 1.0, "scriptPubKey": {"hex": "0014", "address": A}}, data(1, &rec(A, 100_001_000))]});
        assert_eq!(deposit_vouts(&one), HashSet::from([0]));
    }

    fn line(txid: &str, category: &str, amount: f64, vout: u32, label: Option<&str>) -> Value {
        let mut e = json!({"txid": txid, "category": category, "amount": amount, "vout": vout, "blockhash": block_of(txid)});
        if let Some(l) = label {
            e["label"] = json!(l);
        }
        e
    }
    /// The block hash a test gives coinbase `txid`.
    fn block_of(txid: &str) -> String {
        format!("b{}", &txid[1..])
    }

    /// A refund request's script as the node builds it (GenerateWithdrawalRefundRequest): 102 bytes, OP_RETURN and the
    /// marker, the id's bytes as the node holds them (`held`, the reverse of how it writes the id), then the signature.
    fn request_script(held: &[u8; 32]) -> String {
        let mut b = vec![0u8; 102];
        b[..5].copy_from_slice(&[0x6a, 0xfc, 0xd2, 0xe5, 0x46]);
        b[5..37].copy_from_slice(held);
        b[37..].copy_from_slice(&[0x1f; 65]);
        hex::encode(b)
    }
    /// The id as the node writes it (uint256::ToString): its held bytes reversed.
    fn written(held: &[u8; 32]) -> String {
        let mut r = held.to_vec();
        r.reverse();
        hex::encode(r)
    }
    fn held(seed: u8) -> [u8; 32] {
        std::array::from_fn(|i| seed.wrapping_add(i as u8))
    }
    /// A plain transaction carrying a refund request (its fee's change first).
    fn request_tx(txid: &str, held: &[u8; 32]) -> Value {
        json!({"txid": txid, "vout": [pay(0, 10_000, B), data(1, &request_script(held))]})
    }

    #[test]
    fn reads_a_refund_request_as_the_node_writes_it() {
        let h: [u8; 32] = std::array::from_fn(|i| i as u8 + 1); // 01 02 .. 20 as held
        let script = request_script(&h);
        assert_eq!(script.len(), 204);
        assert_eq!(refund_request(&script), Some(written(&h)));
        assert!(refund_request(&script).unwrap().starts_with("201f1e"), "byte-reversed, as a txid");
        assert_eq!(refund_request(&script[..202]), None); // a byte short
        assert_eq!(refund_request(&format!("{script}00")), None); // a byte over
        assert_eq!(refund_request(&script.replacen("6afcd2e546", "6afcd2e547", 1)), None); // another marker
        assert_eq!(refund_request(&request_script(&[0u8; 32])), None); // a null id
        assert_eq!(refund_request(&rec(A, 100)), None); // a deposit record
    }

    #[test]
    fn refunds_are_claimed_as_the_block_check_claims_them() {
        let coinbase = json!({"vout": [
            pay(0, 30_000_000, A),                                  // the producer's: never a payout, even if it matches
            data(1, "6a24aa21a9ed00"),                               // a commit
            pay(2, 30_000_000, A),                                   // refund 1
            pay(3, 30_000_000, A),                                   // refund 2: the same address and amount
            pay(4, 30_000_000, A),                                   // a gift: no request left for it
            pay(5, 12_000_000, A),                                   // a gift: no request for this amount
            pay(6, 199_999_000, A), data(7, &rec(A, 200_000_000)), // a deposit
        ]});
        let deposits = deposit_vouts(&coinbase);
        assert_eq!(deposits, HashSet::from([6]));
        let owed = vec![(A.to_string(), 30_000_000), (A.to_string(), 30_000_000)];
        assert_eq!(refund_vouts(&coinbase, &deposits, &owed), HashSet::from([2, 3]));
        // A refund owed the deposit's exact amount and address claims another output, never the deposit's.
        let owed = vec![(A.to_string(), 199_999_000)];
        assert!(refund_vouts(&coinbase, &deposits, &owed).is_empty());
        // Another address, or no request at all: nothing.
        assert!(refund_vouts(&coinbase, &deposits, &[(B.to_string(), 30_000_000)]).is_empty());
        assert!(refund_vouts(&coinbase, &deposits, &[]).is_empty());
    }

    #[test]
    fn a_blocks_requests_in_its_order() {
        let block = json!({"tx": [
            {"txid": "cb", "vout": [pay(0, 1, A)]},
            request_tx("r1", &held(9)),
            {"txid": "p", "vout": [pay(0, 5, B), pay(1, 6, A)]},
            request_tx("r2", &held(40)),
        ]});
        assert_eq!(refund_requests(&block), vec![written(&held(9)), written(&held(40))]);
    }

    /// A node with one block: its coinbase pays the producer, a deposit, two refunds to one address and a gift; two
    /// requests name withdrawals 1 and 2. `fail`: getwithdrawal fails for that id.
    fn node(cb: String, fail: Option<String>) -> (crate::rpc::FreeBankClient, stub::Calls) {
        let (w1, w2) = (written(&held(1)), written(&held(77)));
        stub::serve(move |m, p| match m {
            "getblock" if p[0] == json!(block_of(&cb)) && p[1] == json!(2) => Ok(json!({"confirmations": 3, "tx": [
                {"txid": cb.as_str(), "vout": [
                    pay(0, 50_000, B),
                    data(1, "6a24aa21a9ed00"),
                    pay(2, 40_000_000, A), pay(3, 40_000_000, A),
                    pay(4, 199_999_000, A), data(5, &rec(A, 200_000_000)),
                    pay(6, 7_000, A),
                ]},
                request_tx(&"1".repeat(64), &held(1)),
                request_tx(&"2".repeat(64), &held(77)),
            ]})),
            "getwithdrawal" if Some(p[0].as_str().unwrap().to_string()) == fail => Err((-1, "Withdrawal does not exist!".into())),
            "getwithdrawal" if p[0] == json!(w1) || p[0] == json!(w2) => {
                Ok(json!({"refunddestination": A, "amount": 40_000_000, "status": "Spent"}))
            }
            _ => Err((-32601, "Method not found".into())),
        })
    }

    #[tokio::test]
    async fn labels_a_restored_wallets_deposits_and_refunds() {
        let (cb, won) = ("3".repeat(64), "4".repeat(64));
        let (mut c, calls) = node(cb.clone(), None);
        let mut rows = vec![
            line(&cb, "immature", 0.4, 2, None),
            line(&cb, "immature", 0.4, 3, Some("")),
            line(&cb, "immature", 1.99999, 4, None),
            line(&cb, "immature", 0.00007, 6, None),
            line(&cb, "immature", 0.0005, 0, None), // this wallet won the block too
            line(&won, "generate", 0.0005, 0, None), // a won block: never looked at
            line(&"5".repeat(64), "send", -1.0, 1, None),
            line(&cb, "immature", 0.4, 2, Some("pool payout")), // a label of its own: kept
        ];
        mark_list(&mut c, &mut rows).await;
        let labels: Vec<Value> = rows.iter().map(|r| r.get("label").cloned().unwrap_or(Value::Null)).collect();
        let refund = json!(crate::withdraw::REFUND_LABEL);
        assert_eq!(
            labels,
            vec![refund.clone(), refund, json!(DEPOSIT_LABEL), Value::Null, Value::Null, Value::Null, Value::Null, json!("pool payout")]
        );
        let asked: Vec<String> = calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
        assert_eq!(asked, vec!["getblock", "getwithdrawal", "getwithdrawal"], "one block, one call for each request; vout 0 never");
        // Every output of the coinbase is kept with what it pays, the gift and the producer's as plain.
        let kinds: Vec<Option<Kind>> = (0..7).map(|n| seen(&cb, n)).collect();
        use Kind::*;
        assert_eq!(kinds, vec![Some(Plain), Some(Plain), Some(Refund), Some(Refund), Some(Deposit), Some(Plain), Some(Plain)]);
        assert_eq!(seen(&won, 0), None);

        // Kept: the next list asks nothing more.
        let mut again = vec![line(&cb, "generate", 0.4, 3, None)];
        mark_list(&mut c, &mut again).await;
        assert_eq!(again[0]["label"], json!(crate::withdraw::REFUND_LABEL));
        assert_eq!(calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_withdrawal_that_cant_be_read_keeps_nothing_and_asks_again() {
        let cb = "6".repeat(64);
        let (mut c, calls) = node(cb.clone(), Some(written(&held(77))));
        let mut rows = vec![line(&cb, "immature", 0.4, 2, None), line(&cb, "immature", 1.99999, 4, None)];
        mark_list(&mut c, &mut rows).await;
        assert_eq!((rows[0].get("label"), rows[1].get("label")), (None, None), "not even the deposit: the block is read whole");
        assert_eq!((0..7).filter_map(|n| seen(&cb, n)).count(), 0);
        mark_list(&mut c, &mut rows).await;
        assert_eq!(calls.lock().unwrap().iter().filter(|(m, _)| m == "getblock").count(), 2);
    }

    #[tokio::test]
    async fn a_block_out_of_the_chain_keeps_nothing() {
        let cb = "8".repeat(64);
        let (mut c, calls) = stub::serve(move |m, _| match m {
            "getblock" => Ok(json!({"confirmations": -1, "tx": [{"txid": "8".repeat(64), "vout": [pay(0, 1, B), pay(1, 40_000_000, A)]},
                request_tx("r", &held(1))]})),
            _ => Ok(json!({"refunddestination": A, "amount": 40_000_000})),
        });
        let mut rows = vec![line(&cb, "immature", 0.4, 1, None)];
        mark_list(&mut c, &mut rows).await;
        assert_eq!(rows[0].get("label"), None);
        assert_eq!(seen(&cb, 1), None);
        assert_eq!(calls.lock().unwrap().len(), 1, "no withdrawal asked for");
    }

    /// A block whose coinbase isn't the line's says nothing about the line's outputs.
    #[tokio::test]
    async fn a_block_with_another_coinbase_keeps_nothing() {
        let cb = "f".repeat(64);
        let (mut c, calls) = stub::serve(move |m, _| match m {
            "getblock" => Ok(json!({"confirmations": 2, "tx": [{"txid": "f0".repeat(32), "vout": [pay(0, 1, B), pay(1, 40_000_000, A)]},
                request_tx("r", &held(1))]})),
            _ => Ok(json!({"refunddestination": A, "amount": 40_000_000})),
        });
        let mut rows = vec![line(&cb, "immature", 0.4, 1, None)];
        mark_list(&mut c, &mut rows).await;
        assert_eq!(rows[0].get("label"), None);
        assert_eq!(seen(&cb, 1), None);
        assert_eq!(calls.lock().unwrap().len(), 1, "no withdrawal asked for");
    }

    #[tokio::test]
    async fn labels_a_receipts_details() {
        let cb = "c".repeat(64);
        let (mut c, calls) = node(cb.clone(), None);
        let mut t = json!({"txid": cb, "hex": "00", "blockhash": block_of(&cb), "details": [
            {"category": "immature", "amount": 0.4, "vout": 3, "address": A},
            {"category": "immature", "amount": 0.0005, "vout": 0, "address": A}]});
        mark_tx(&mut c, &mut t).await;
        assert_eq!(t["details"][0]["label"], json!(crate::withdraw::REFUND_LABEL));
        assert_eq!(t["details"][1].get("label"), None, "the producer's output: a won block");
        assert_eq!(calls.lock().unwrap().len(), 3);

        // A send has nothing to look at, nor a won block alone.
        let mut s = json!({"txid": "b".repeat(64), "hex": "00", "details": [{"category": "send", "amount": -1.0, "vout": 0}]});
        mark_tx(&mut c, &mut s).await;
        let mut w = json!({"txid": "e".repeat(64), "hex": "00", "blockhash": "bb", "details": [
            {"category": "generate", "amount": 0.0005, "vout": 0}]});
        mark_tx(&mut c, &mut w).await;
        assert_eq!(calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn an_orphaned_coinbase_is_read_for_its_deposits_only() {
        // No block hash: the wallet gives one only while the block is in the chain.
        let txid = "d".repeat(64);
        let (mut c, calls) = stub::serve(move |m, _| match m {
            "decoderawtransaction" => Ok(json!({"vout": [pay(0, 0, B), pay(1, 199_999_000, A), data(2, &rec(A, 200_000_000)),
                pay(3, 40_000_000, A)]})),
            _ => Err((-32601, "Method not found".into())),
        });
        let mut t = json!({"txid": txid, "hex": "00", "details": [
            {"category": "orphan", "amount": 1.99999, "vout": 1}, {"category": "orphan", "amount": 0.4, "vout": 3}]});
        mark_tx(&mut c, &mut t).await;
        assert_eq!(t["details"][0]["label"], json!(DEPOSIT_LABEL));
        assert_eq!(t["details"][1].get("label"), None);
        assert_eq!((seen(&txid, 1), seen(&txid, 3), seen(&txid, 0)), (Some(Kind::Deposit), None, None), "a refund can't be told: not kept");
        assert_eq!(calls.lock().unwrap().iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(), vec!["decoderawtransaction"]);
    }

    /// A phone's door: the owner's wallet or a hosted one, each call recorded with the wallet it went to.
    struct Door2(Mutex<Vec<(Option<String>, String)>>);
    impl crate::phone::Rpc for Door2 {
        fn call<'a>(&'a self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, crate::phone::RpcFail>> {
            self.0.lock().unwrap().push((None, method.to_string()));
            Box::pin(async move { Ok(door_answer(method, &params)) })
        }
        fn call_in<'a>(&'a self, w: &'a str, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, crate::phone::RpcFail>> {
            self.0.lock().unwrap().push((Some(w.to_string()), method.to_string()));
            Box::pin(async move { Ok(door_answer(method, &params)) })
        }
    }
    fn door_answer(method: &str, _: &[Value]) -> Value {
        match method {
            "getblock" => json!({"confirmations": 1, "tx": [{"txid": "9".repeat(64), "vout": [
                pay(0, 0, B), pay(1, 199_999_000, A), data(2, &rec(A, 200_000_000)), pay(3, 40_000_000, A)]},
                request_tx("r", &held(5))]}),
            _ => json!({"refunddestination": A, "amount": 40_000_000}),
        }
    }

    #[tokio::test]
    async fn a_phones_history_is_labelled_through_its_door() {
        let rpc = Door2(Mutex::default());
        let cb = "9".repeat(64);
        let mut rows = vec![line(&cb, "immature", 1.99999, 1, None), line(&cb, "immature", 0.4, 3, None)];
        let mut door = crate::phone::Door { rpc: &rpc, wallet: Some("hosted-1") };
        mark_list(&mut door, &mut rows).await;
        assert_eq!(rows[0]["label"], json!(DEPOSIT_LABEL));
        assert_eq!(rows[1]["label"], json!(crate::withdraw::REFUND_LABEL));
        let calls = rpc.0.lock().unwrap().clone();
        assert_eq!(calls, vec![(Some("hosted-1".into()), "getblock".into()), (Some("hosted-1".into()), "getwithdrawal".into())]);
    }

    #[tokio::test]
    async fn a_node_that_cant_answer_leaves_the_line_and_asks_again() {
        let txid = "a".repeat(64);
        let (mut c, calls) = stub::serve(|_, _| Err((-5, "Block not found".into())));
        let mut rows = vec![line(&txid, "immature", 1.0, 1, None)];
        mark_list(&mut c, &mut rows).await;
        assert_eq!(rows[0].get("label"), None);
        mark_list(&mut c, &mut rows).await;
        assert_eq!(calls.lock().unwrap().len(), 2);
    }
}
