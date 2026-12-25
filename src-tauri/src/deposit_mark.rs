//! Which coinbase credits are deposits from eCash when the wallet can't say. The screens tell a deposit from a won block
//! by its address's label, "sidechain", which getdepositaddress gives the address; a wallet restored from its words has
//! the keys but not the labels, so its deposits read as won blocks. The node says so in the coinbase itself: a deposit's
//! payout output is followed straight away by the deposit's record, an OP_RETURN holding the deposit serialized, which
//! names the address it pays and the amount deposited. A cancelled withdrawal's refund has no such record.
//! Home's list, History, a receipt and a phone's history all go through here. The label is the app's view only: nothing
//! is written to the wallet.

use crate::phone::BoxFuture;
use crate::rpc::FreeBankClient;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

/// The label getdepositaddress gives a deposit address, which the screens go by (receipts.ts coinKind).
pub const DEPOSIT_LABEL: &str = "sidechain";

/// A deposit record's script: OP_RETURN, the node's four marker bytes, then the deposit serialized, its op 'D' first.
const RECORD: &str = "6aacdcf66f44";

/// The node, for the calls this makes: the desktop's client, or a phone's door to it (phone::Door).
pub trait Ask: Send {
    fn ask<'a>(&'a mut self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, String>>;
}

impl Ask for FreeBankClient {
    fn ask<'a>(&'a mut self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(self.call_ui(method, params))
    }
}

/// Outputs looked at already, by txid:vout: whether each pays a deposit. A coinbase is read whole, so each of its outputs
/// gets its answer at once; a transaction never changes, so an answer holds. Past CACHE_MAX the cache starts again.
static SEEN: LazyLock<Mutex<HashMap<(String, u32), bool>>> = LazyLock::new(Mutex::default);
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

/// A line (listtransactions, or a gettransaction detail) the screens would call a won block for want of a label: a
/// coinbase credit whose address has no label (none at all, or the empty one).
fn unlabelled_credit(e: &Value) -> bool {
    matches!(e["category"].as_str(), Some("generate" | "immature" | "orphan"))
        && e["amount"].as_f64().unwrap_or(0.0) > 0.0
        && e["label"].as_str().unwrap_or("").is_empty()
}

fn vout_of(e: &Value) -> Option<u32> {
    u32::try_from(e["vout"].as_u64()?).ok()
}

/// The cache's answer for txid:vout, if it has one.
fn seen(txid: &str, vout: u32) -> Option<bool> {
    SEEN.lock().unwrap().get(&(txid.to_string(), vout)).copied()
}

/// Read a coinbase (gettransaction's hex, if not given) and note for each of its outputs whether it pays a deposit.
/// False: it couldn't be read now, and is looked at again next time.
async fn read(c: &mut impl Ask, txid: &str, hex: Option<String>) -> bool {
    let hex = match hex {
        Some(h) => h,
        None => match c.ask("gettransaction", vec![json!(txid)]).await {
            Ok(t) => match t["hex"].as_str() {
                Some(h) => h.to_string(),
                None => return false,
            },
            Err(_) => return false,
        },
    };
    let Ok(tx) = c.ask("decoderawtransaction", vec![json!(hex)]).await else { return false };
    let deposits = deposit_vouts(&tx);
    let outs: Vec<u32> = tx["vout"].as_array().into_iter().flatten().filter_map(|o| u32::try_from(o["n"].as_u64()?).ok()).collect();
    let mut seen = SEEN.lock().unwrap();
    if seen.len() + outs.len() > CACHE_MAX {
        seen.clear();
    }
    for n in outs {
        seen.insert((txid.to_string(), n), deposits.contains(&n));
    }
    true
}

/// Give the deposit label, in this answer only, to the unlabelled lines the cache says pay a deposit.
fn label(lines: &mut [Value], txid_of: impl Fn(&Value) -> Option<String>) {
    for e in lines.iter_mut().filter(|e| unlabelled_credit(e)) {
        let (Some(txid), Some(vout)) = (txid_of(e), vout_of(e)) else { continue };
        if seen(&txid, vout) == Some(true) {
            e["label"] = json!(DEPOSIT_LABEL);
        }
    }
}

/// listtransactions' lines, with the deposits among the unlabelled coinbase credits labelled as getdepositaddress
/// would have.
pub async fn mark_list(c: &mut impl Ask, rows: &mut [Value]) {
    let mut tried = HashSet::new();
    for e in rows.iter().filter(|e| unlabelled_credit(e)) {
        let (Some(txid), Some(vout)) = (e["txid"].as_str(), vout_of(e)) else { continue };
        if seen(txid, vout).is_none() && tried.insert(txid.to_string()) {
            read(c, txid, None).await;
        }
    }
    label(rows, |e| e["txid"].as_str().map(String::from));
}

/// gettransaction's answer, the same for its details.
pub async fn mark_tx(c: &mut impl Ask, t: &mut Value) {
    let Some(txid) = t["txid"].as_str().map(String::from) else { return };
    let details = t["details"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let unknown = details.iter().filter(|e| unlabelled_credit(e)).any(|e| vout_of(e).is_some_and(|v| seen(&txid, v).is_none()));
    if unknown {
        let hex = t["hex"].as_str().map(String::from);
        read(c, &txid, hex).await;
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
        let mut e = json!({"txid": txid, "category": category, "amount": amount, "vout": vout});
        if let Some(l) = label {
            e["label"] = json!(l);
        }
        e
    }

    #[tokio::test]
    async fn labels_a_restored_wallets_deposits() {
        let (dep, won, sent) = ("d".repeat(64), "e".repeat(64), "f".repeat(64));
        let coinbase = |txid: &str| -> Value {
            if txid.starts_with('d') {
                json!({"vout": [pay(0, 0, B), pay(1, 199_999_000, A), data(2, &rec(A, 200_000_000))]})
            } else {
                json!({"vout": [pay(0, 50_000, B)]})
            }
        };
        let (mut c, calls) = stub::serve(move |m, p| match m {
            "gettransaction" => Ok(json!({"txid": p[0], "hex": format!("hex-{}", p[0].as_str().unwrap())})),
            "decoderawtransaction" => Ok(coinbase(p[0].as_str().unwrap().trim_start_matches("hex-"))),
            _ => Err((-32601, "Method not found".into())),
        });
        let mut rows = vec![
            line(&dep, "immature", 1.99999, 1, None),
            line(&won, "generate", 0.0005, 0, Some("")),
            line(&sent, "send", -1.0, 0, None),
            line(&dep, "immature", 1.99999, 1, Some(crate::withdraw::REFUND_LABEL)), // labelled already: kept
            line(&"7".repeat(64), "generate", 0.5, 0, Some("pool payout")), // a label of its own: not looked at
        ];
        mark_list(&mut c, &mut rows).await;
        assert_eq!(rows[0]["label"], json!(DEPOSIT_LABEL));
        assert_eq!(rows[1]["label"], json!(""));
        assert_eq!(rows[2].get("label"), None);
        assert_eq!(rows[3]["label"], json!(crate::withdraw::REFUND_LABEL));
        assert_eq!(rows[4]["label"], json!("pool payout"));
        let asked = calls.lock().unwrap().len();
        assert_eq!(asked, 4, "each coinbase read once"); // gettransaction and decoderawtransaction for each
        assert!(calls.lock().unwrap().iter().all(|(m, _)| m == "gettransaction" || m == "decoderawtransaction"), "reads only");
        // Cached by txid:vout, every output of a coinbase read: the deposit's payout, and the outputs around it.
        assert_eq!((seen(&dep, 1), seen(&dep, 0), seen(&dep, 2), seen(&won, 0)), (Some(true), Some(false), Some(false), Some(false)));

        // Looked at once: the next list asks nothing more.
        let mut again = vec![line(&dep, "generate", 1.99999, 1, None)];
        mark_list(&mut c, &mut again).await;
        assert_eq!(again[0]["label"], json!(DEPOSIT_LABEL));
        assert_eq!(calls.lock().unwrap().len(), asked);
    }

    #[tokio::test]
    async fn labels_a_receipts_details() {
        let txid = "c".repeat(64);
        let (mut c, calls) = stub::serve(move |m, _| match m {
            "decoderawtransaction" => {
                Ok(json!({"vout": [pay(0, 0, B), pay(1, 199_999_000, A), data(2, &rec(A, 200_000_000))]}))
            }
            _ => Err((-32601, "Method not found".into())),
        });
        let mut t = json!({"txid": txid, "hex": "00", "details": [
            {"category": "immature", "amount": 1.99999, "vout": 1, "address": A}]});
        mark_tx(&mut c, &mut t).await;
        assert_eq!(t["details"][0]["label"], json!(DEPOSIT_LABEL));
        assert_eq!(calls.lock().unwrap().len(), 1, "the hex it came with, decoded");

        // A send has nothing to look at.
        let mut s = json!({"txid": "b".repeat(64), "hex": "00", "details": [{"category": "send", "amount": -1.0, "vout": 0}]});
        mark_tx(&mut c, &mut s).await;
        assert_eq!(calls.lock().unwrap().len(), 1);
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
            "gettransaction" => json!({"hex": "00"}),
            _ => json!({"vout": [pay(0, 0, B), pay(1, 199_999_000, A), data(2, &rec(A, 200_000_000))]}),
        }
    }

    #[tokio::test]
    async fn a_phones_history_is_labelled_through_its_door() {
        let rpc = Door2(Mutex::default());
        let mut rows = vec![line(&"9".repeat(64), "immature", 1.99999, 1, None)];
        let mut door = crate::phone::Door { rpc: &rpc, wallet: Some("hosted-1") };
        mark_list(&mut door, &mut rows).await;
        assert_eq!(rows[0]["label"], json!(DEPOSIT_LABEL));
        let calls = rpc.0.lock().unwrap().clone();
        assert_eq!(calls, vec![(Some("hosted-1".into()), "gettransaction".into()), (Some("hosted-1".into()), "decoderawtransaction".into())]);
    }

    #[tokio::test]
    async fn a_node_that_cant_answer_leaves_the_line_and_asks_again() {
        let txid = "a".repeat(64);
        let (mut c, calls) = stub::serve(|_, _| Err((-5, "Invalid or non-wallet transaction id".into())));
        let mut rows = vec![line(&txid, "immature", 1.0, 1, None)];
        mark_list(&mut c, &mut rows).await;
        assert_eq!(rows[0].get("label"), None);
        mark_list(&mut c, &mut rows).await;
        assert_eq!(calls.lock().unwrap().len(), 2);
    }
}
