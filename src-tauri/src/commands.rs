//! Tauri command handlers - bridge between frontend and Rust backend

use crate::rpc::FreeBankClient;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::State;
use tokio::sync::Mutex;

pub(crate) type ClientState = Arc<Mutex<FreeBankClient>>;

#[derive(Debug, Serialize, Deserialize)]
pub struct Transaction {
    pub txid: String,
    pub amount: f64,
    pub confirmations: i64,
    pub time: i64,
    pub address: Option<String>,
    pub category: String, // "send", "receive", or for a block this wallet won "generate" / "immature" / "orphan"
    /// The block it is in, when confirmed.
    pub blockheight: Option<i64>,
    /// The address's label (send.rs HistoryItem `label`).
    pub label: Option<String>,
    /// A send's fee, sats.
    pub fee: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BlockchainInfo {
    pub chain: String,
    pub blocks: i64,
    pub headers: i64,
    pub bestblockhash: String,
    pub difficulty: f64,
    pub verification_progress: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

/// Connect to a freebankd node
#[tauri::command]
pub async fn connect_node(
    client: State<'_, ClientState>,
    config: ConnectionConfig,
) -> Result<bool, String> {
    let mut c = client.lock().await;
    c.configure(
        &format!("http://{}:{}", config.host, config.port),
        &config.user,
        &config.password,
    );

    // Test connection
    match c.call_fresh("getblockchaininfo", vec![]).await {
        Ok(_) => Ok(true),
        Err(e) => Err(format!("Connection failed: {}", e)),
    }
}

/// Check if connected to node
#[tauri::command]
pub async fn get_connection_status(client: State<'_, ClientState>) -> Result<bool, String> {
    let mut c = client.lock().await;
    if !c.is_configured() {
        return Ok(false);
    }

    match c.call_fresh("getblockchaininfo", vec![]).await {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// Get blockchain info
#[tauri::command]
pub async fn get_blockchain_info(
    client: State<'_, ClientState>,
) -> Result<BlockchainInfo, String> {
    let mut c = client.lock().await;
    let result = c.call_ui("getblockchaininfo", vec![]).await?;

    Ok(BlockchainInfo {
        chain: result["chain"].as_str().unwrap_or("unknown").to_string(),
        blocks: result["blocks"].as_i64().unwrap_or(0),
        headers: result["headers"].as_i64().unwrap_or(0),
        bestblockhash: result["bestblockhash"].as_str().unwrap_or("").to_string(),
        difficulty: result["difficulty"].as_f64().unwrap_or(0.0),
        verification_progress: result["verificationprogress"].as_f64().unwrap_or(0.0),
    })
}

/// Get wallet balance
#[tauri::command]
pub async fn get_balance(client: State<'_, ClientState>) -> Result<f64, String> {
    let mut c = client.lock().await;
    let result = c.call_ui("getbalance", vec![]).await?;
    result.as_f64().ok_or_else(|| "Invalid balance response".to_string())
}

/// Generate a new receiving address, kept in the list of addresses given out (v0.6.8, `given`).
#[tauri::command]
pub async fn get_new_address(client: State<'_, ClientState>, mgr: State<'_, Arc<crate::node::NodeManager>>) -> Result<String, String> {
    let mut c = client.lock().await;
    let result = c
        .call_ui(
            "getnewaddress",
            vec![serde_json::json!(""), serde_json::json!("legacy")],
        )
        .await?;
    let a = result
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| "Invalid address response".to_string())?;
    let wallet = c.wallet().map(String::from);
    drop(c);
    crate::given::record(&mgr.app_dir, "freebank", &a, wallet.as_deref(), "app");
    Ok(a)
}

/// The screens' wallet's member addresses (v0.2.8): one per members-only or redeem-only house where it is a member,
/// for being paid in that house's notes (a new address wouldn't be a member).
#[tauri::command]
pub async fn member_addresses(client: State<'_, ClientState>) -> Result<Vec<serde_json::Value>, String> {
    let c = client.inner().clone();
    Ok(crate::phone::hosted::member_addresses(move |m, p| {
        let c = c.clone();
        async move { c.lock().await.call_ui(m, p).await }
    })
    .await)
}

/// Get recent transactions
#[tauri::command]
pub async fn get_transactions(
    client: State<'_, ClientState>,
    count: Option<i32>,
) -> Result<Vec<Transaction>, String> {
    let mut c = client.lock().await;
    let count = count.unwrap_or(20);

    let result = c
        .call_ui("listtransactions", vec![serde_json::json!("*"), serde_json::json!(count)])
        .await?;

    let mut rows = result.as_array().cloned().unwrap_or_default();
    // A wallet restored from its words has no labels: its deposits are told from the coinbase (deposit_mark).
    crate::deposit_mark::mark_list(&mut *c, &mut rows).await;
    let txs: Vec<Transaction> = rows
        .iter()
        .filter(|tx| !crate::node::restart::from_old_chain(tx))
        .map(|tx| Transaction {
            txid: tx["txid"].as_str().unwrap_or("").to_string(),
            amount: tx["amount"].as_f64().unwrap_or(0.0),
            confirmations: tx["confirmations"].as_i64().unwrap_or(0),
            time: tx["time"].as_i64().unwrap_or(0),
            address: tx["address"].as_str().map(|s| s.to_string()),
            category: tx["category"].as_str().unwrap_or("unknown").to_string(),
            blockheight: tx["blockheight"].as_i64(),
            label: tx["label"].as_str().map(|s| s.to_string()),
            fee: tx["fee"].as_f64().map(|f| (f.abs() * 100_000_000.0).round() as i64),
        })
        .collect();

    Ok(txs)
}

/// One of the wallet's transactions (gettransaction), its coinbase deposits labelled as in the lists (deposit_mark), so
/// a receipt says what its row says.
#[tauri::command]
pub async fn get_transaction(client: State<'_, ClientState>, txid: String) -> Result<serde_json::Value, String> {
    let mut c = client.lock().await;
    let mut t = c.call_ui("gettransaction", vec![serde_json::json!(txid)]).await?;
    crate::deposit_mark::mark_tx(&mut *c, &mut t).await;
    Ok(t)
}

/// Generic JSON-RPC passthrough for FreeBank-specific methods (notes / houses /
/// pools / bills) so the frontend doesn't need a typed Rust command per RPC.
/// Only the calls on security.rs's allowlist go through: the screens' own calls and read-only ones.
/// The wallet-sensitive calls have their own commands, so a script injected into the page can't
/// reach them this way.
///
/// The credit tabs' payments go through "Approve sends on my phone" (security review M1): counted against the day's
/// amount, or over it a phone's approval first, asked without holding the node client. A locked wallet is said first,
/// so the unlock prompt comes before the phone is asked, and asked once.
#[tauri::command]
pub async fn rpc_call(
    client: State<'_, ClientState>,
    mgr: State<'_, std::sync::Arc<crate::node::NodeManager>>,
    phone: State<'_, crate::phone::commands::PhoneState>,
    method: String,
    params: Vec<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    crate::security::allow_rpc(&method)?;
    guarded_call(client.inner(), mgr.inner(), phone.inner(), &method, params).await
}

/// Send `units` (mg) of gold token `token` to `address` (gram nodes). A send, so it has its own command rather than the
/// screens' generic path (whose allowlist keeps every send out), and goes through "Approve sends on my phone" at the
/// token's worth at the payout price.
#[tauri::command]
pub async fn send_token(
    client: State<'_, ClientState>,
    mgr: State<'_, std::sync::Arc<crate::node::NodeManager>>,
    phone: State<'_, crate::phone::commands::PhoneState>,
    token: String,
    units: u64,
    address: String,
) -> Result<serde_json::Value, String> {
    let params = send_token_params(&token, units, &address)?;
    guarded_call(client.inner(), mgr.inner(), phone.inner(), "sendissued", params).await
}

/// sendissued's arguments, once they're a token id, an amount and an address.
fn send_token_params(token: &str, units: u64, address: &str) -> Result<Vec<serde_json::Value>, String> {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("That isn't a gold token's id.".into());
    }
    if units == 0 {
        return Err("Enter how much to send, above zero.".into());
    }
    let address = address.trim();
    if address.is_empty() || address.len() > 120 || !address.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("That isn't a FreeBank address. Check it and try again.".into());
    }
    Ok(vec![serde_json::json!(token), serde_json::json!(units), serde_json::json!(address)])
}

/// What a credit payment's cost is read with, from the node: a bill's amount, and on a gram node the price its notes or
/// bill count at (Gold B, node v1.2.0: the house's highest ask in the last 30 days, `phone::rate_of`; a bill's is its
/// reference house's) and a token's pool and ticker. A failed look leaves the fact out, so the cost can't be read and a
/// phone is asked.
async fn credit_facts(c: &mut FreeBankClient, method: &str, params: &[serde_json::Value]) -> Result<crate::phone::CreditFacts, String> {
    let mut f = crate::phone::CreditFacts::default();
    f.grams = c.call_ui("getblockchaininfo", vec![]).await?["note_unit"].as_str() == Some("mg");
    let bill = match (method, params.first()) {
        ("endorsebill" | "retirebill", Some(id)) => c.call_ui("getbill", vec![id.clone()]).await.ok(),
        _ => None,
    };
    f.bill = bill.as_ref().and_then(crate::phone::bill_face);
    if f.grams {
        // The house whose rate counts: a note call names it first; a bill pays at its reference house's.
        let house = match method {
            "transfernote" | "mintnote" | "redeemnote" | "demandnote" => params.first().and_then(|v| v.as_u64()),
            "endorsebill" | "retirebill" => bill.as_ref().and_then(|b| b["ref_house_id"].as_u64()),
            _ => None,
        };
        if let Some(h) = house {
            if let Ok(cap) = c.call_ui("gethousecapital", vec![serde_json::json!(h)]).await {
                f.price = crate::phone::rate_of(&cap).1;
            }
        }
    }
    if matches!(method, "swaptoken" | "addtokenliquidity" | "removetokenliquidity" | "sendissued") {
        if let Some(t) = params.first() {
            if let Ok(l) = c.call_ui("listtokenpools", vec![]).await {
                if let Some(pool) = l["pools"].as_array().and_then(|a| a.iter().find(|p| p["token_id"] == *t)) {
                    f.pool = pool["units"].as_u64().zip(pool["sats"].as_u64());
                    f.ticker = pool["ticker"].as_str().map(String::from);
                }
            }
            if let Ok(tok) = c.call_ui("getissuedtoken", vec![t.clone()]).await {
                f.ticker = tok["ticker"].as_str().map(String::from).or(f.ticker.take());
            }
        }
    }
    Ok(f)
}

/// A screen's call to the node, a credit payment first through "Approve sends on my phone" when that's on.
async fn guarded_call(
    client: &ClientState,
    mgr: &std::sync::Arc<crate::node::NodeManager>,
    phone: &crate::phone::commands::PhoneState,
    method: &str,
    params: Vec<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let guard = if crate::phone::CREDIT_PAYMENTS.contains(&method) {
        phone.guard(&mgr.app_dir)?.filter(|p| p.approve_over().is_some())
    } else {
        None
    };
    let cleared = match guard {
        Some(p) => {
            let facts = {
                let mut c = client.lock().await;
                if c.call_ui("getwalletinfo", vec![]).await?["unlocked_until"].as_u64() == Some(0) {
                    return Err(crate::send::LOCKED.into());
                }
                credit_facts(&mut c, method, &params).await?
            };
            let (cost, what) = crate::phone::credit_payment_with(method, &params, &facts).expect("a credit payment");
            Some((p, p.clear_desktop(cost, what).await?))
        }
        None => None,
    };
    let mut c = client.lock().await;
    let r = screen_call(&mut c, method, params).await;
    drop(c);
    r.map_err(|(e, give_back)| {
        if let (true, Some((p, cl))) = (give_back, cleared) {
            p.uncount(cl);
        }
        e
    })
}

/// A screen's call. On failure, also whether a payment counted for it is given back: only when the node surely did
/// nothing. A credit payment handed to the node with no answer of its own may have gone out, so it keeps its count and
/// the screen doesn't read "try again" (v0.2.7).
pub(crate) async fn screen_call(
    c: &mut FreeBankClient,
    method: &str,
    params: Vec<serde_json::Value>,
) -> Result<serde_json::Value, (String, bool)> {
    match c.call_fresh_typed(method, params).await {
        Ok(v) => Ok(v),
        Err(e) if e.did_nothing() => Err((e.for_ui(), true)),
        // A payout that cleared a bill first (node v1.2.8): its answer says what went out, and the count stays.
        Err(e) if e.sent_first() => Err((e.for_ui(), false)),
        Err(_) if crate::phone::CREDIT_PAYMENTS.contains(&method) => Err((CREDIT_MAY_HAVE_GONE.into(), false)),
        Err(e) => Err((e.for_ui(), false)),
    }
}

/// A credit payment handed to the node with no answer of its own (a timeout, a dropped connection).
pub(crate) const CREDIT_MAY_HAVE_GONE: &str =
    "Your FreeBank node didn't answer after FreeBank handed it this payment, so it may have gone out. Check your notes and History before trying again.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::stub;
    use serde_json::json;

    #[test]
    fn a_token_send_takes_only_an_id_an_amount_and_an_address() {
        let t = "b7d5ee5160e1f5a76944ac3e0cee8fd0ba6b5275bf06610524ae11d8d87d2d75";
        assert_eq!(send_token_params(t, 5_000, " fbaddr1 ").unwrap(), vec![json!(t), json!(5_000), json!("fbaddr1")]);
        assert!(send_token_params(&t[..63], 5_000, "fbaddr1").is_err());
        assert!(send_token_params(&format!("{}g", &t[..63]), 5_000, "fbaddr1").is_err());
        assert!(send_token_params(t, 0, "fbaddr1").is_err());
        assert!(send_token_params(t, 5_000, "").is_err());
        assert!(send_token_params(t, 5_000, "fb addr").is_err());
        assert!(send_token_params(t, 5_000, "fbaddr\"; rm").is_err());
    }

    #[tokio::test]
    async fn a_credit_payment_the_node_took_without_answering_keeps_its_count() {
        let (mut c, calls) = stub::serve(|m, _| match m {
            "transfernote" => Err((stub::HANG_UP, String::new())),
            "redeemnote" => Err((-4, "no single holder's coins sum exactly to the amount".into())),
            "listhouses" => Err((stub::HANG_UP, String::new())),
            _ => Ok(json!({"txid": "t"})),
        });
        // The node took it and the line dropped: it may have gone out, and its count stays.
        let e = screen_call(&mut c, "transfernote", vec![json!(1), json!(5), json!(0.0001), json!("X")]).await.unwrap_err();
        assert_eq!(e, (CREDIT_MAY_HAVE_GONE.to_string(), false));
        // The node's own refusal: nothing went out, the count comes back, and the screen gets the code.
        let e = screen_call(&mut c, "redeemnote", vec![json!(1), json!(5), json!(0.0001)]).await.unwrap_err();
        assert_eq!(e, ("RPC error -4: no single holder's coins sum exactly to the amount".to_string(), true));
        // A read that drops says what happened, as before (nothing was counted for it).
        let e = screen_call(&mut c, "listhouses", vec![]).await.unwrap_err();
        assert!(!e.1 && e.0 != CREDIT_MAY_HAVE_GONE, "{e:?}");
        assert_eq!(screen_call(&mut c, "issuebill", vec![]).await.unwrap(), json!({"txid": "t"}));
        assert_eq!(calls.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn a_claim_that_cleared_a_bill_first_keeps_its_count_and_one_that_sent_nothing_gives_it_back() {
        // Node v1.2.8 (TG-2), HousePayoutReady's answers as the node words them.
        const CLEARED: &str = "Bill 7 was still in the failed house's loan book: this wallet moved its bond into the house's \
            escrow first (claimbillescrow, abcd). Run the payout again after that confirms, so it counts the bond!";
        const READY: &str = "Bill 7 is ready to clear from the failed house's loan book; clearbills=false, so nothing was \
            sent. Clear it with claimbillescrow 7, then run the payout again after that confirms!";
        let (mut c, _calls) = stub::serve(|m, p| match (m, p.get(3).and_then(|v| v.as_bool())) {
            ("claimnote", Some(false)) => Err((-1, READY.into())),
            ("claimnote", _) => Err((-1, CLEARED.into())),
            _ => Ok(json!({"txid": "t"})),
        });
        let e = screen_call(&mut c, "claimnote", vec![json!(1), json!(5), json!(0.001)]).await.unwrap_err();
        assert_eq!(e, (format!("RPC error -1: {CLEARED}"), false), "the op 11 went out with the claim's fee");
        let e = screen_call(&mut c, "claimnote", vec![json!(1), json!(5), json!(0.001), json!(false)]).await.unwrap_err();
        assert_eq!(e, (format!("RPC error -1: {READY}"), true), "nothing went out");
    }

    #[tokio::test]
    async fn a_collect_of_registered_claims_waits_on_the_loan_book_as_a_claim_did() {
        // Node v1.2.12, the family rules: the payout is the collect (HousePayoutReady), the claim only registers.
        const READY: &str = "Bill 7 is ready to clear from the failed house's loan book; clearbills=false, so nothing was \
            sent. Clear it with claimbillescrow 7, then run the payout again after that confirms!";
        const CLEARED: &str = "Bill 7 was still in the failed house's loan book: this wallet moved its bond into the house's \
            escrow first (claimbillescrow, abcd). Run the payout again after that confirms, so it counts the bond!";
        let (mut c, _calls) = stub::serve(|m, p| match (m, p.get(3).and_then(|v| v.as_bool())) {
            ("collectclaims", Some(false)) => Err((-1, READY.into())),
            ("collectclaims", _) => Err((-1, CLEARED.into())),
            _ => Ok(json!({"txid": "t"})),
        });
        let e = screen_call(&mut c, "collectclaims", vec![json!(1), json!(["ab:0"]), json!(0.001), json!(false)]).await.unwrap_err();
        assert_eq!(e, (format!("RPC error -1: {READY}"), true), "nothing went out");
        let e = screen_call(&mut c, "collectclaims", vec![json!(1), json!(["ab:0"]), json!(0.001)]).await.unwrap_err();
        assert_eq!(e, (format!("RPC error -1: {CLEARED}"), false), "the op 11 went out with the collect's fee");
    }
}
