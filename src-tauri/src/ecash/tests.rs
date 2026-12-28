//! The eCash wallets against a stand-in eCash node (rpc::stub), which sees which wallet each call is for, and two
//! real-node tests (ignored). Since the security review (H1, H2): the node's wallets are watch-only, FreeBank checks and
//! signs every payment, and neither the passphrase nor a private key goes to the node.

use super::bmm::{self, Bids, Bmm, Coin, Did, Round};
use super::conn::Conn;
use super::keys::{Account, AccountKey, Root};
use super::sign::{self, Expect};
use super::wallet::{self, Quote};
use crate::rpc::stub;
use crate::seed::Chain;
use bitcoin::bip32::DerivationPath;
use bitcoin::consensus::encode;
use bitcoin::psbt::Psbt;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Txid, Witness};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::str::FromStr;

const WORDS: [u8; 32] = [7u8; 32];

fn keys(chain: Chain) -> (AccountKey, AccountKey) {
    let r = Root::from_words(&WORDS, chain).unwrap();
    (r.account(chain, Account::Main).unwrap(), r.account(chain, Account::Bids).unwrap())
}

fn conn_for(c: &crate::rpc::FreeBankClient) -> Conn {
    Conn::for_test(c.url().unwrap(), Chain::Regtest)
}

fn methods(calls: &stub::Calls) -> Vec<String> {
    calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
}

fn params_of(calls: &stub::Calls, method: &str) -> Vec<Value> {
    calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
}

fn h(fill: &str) -> String {
    fill.repeat(32)
}

// ---- Wallets ----

#[tokio::test]
async fn the_wallets_are_watch_only_and_get_only_public_keys() {
    let (main, _) = keys(Chain::Regtest);
    let first = main.public.address(0, 0).unwrap();
    let change = main.public.address(1, 0).unwrap();
    let imported = std::sync::Arc::new(std::sync::Mutex::new(false));
    let imp = imported.clone();
    let (c, calls) = stub::serve_paths(move |_, m, p| match m {
        "listwallets" => Ok(json!([])),
        "loadwallet" => Err((-18, "Path does not exist.".into())),
        "createwallet" => Ok(json!({"name": p[0]})),
        "importdescriptors" => {
            *imp.lock().unwrap() = true;
            Ok(json!([{"success": true}, {"success": true}]))
        }
        "getwalletinfo" => Ok(json!({"private_keys_enabled": false})),
        "getaddressinfo" => Ok(json!({"ismine": *imported.lock().unwrap() && (p[0] == first || p[0] == change)})),
        _ => Err((-32601, "Method not found".into())),
    });
    wallet::create(&conn_for(&c), "freebank-ecash-x", &main.public).await.unwrap();
    // name, disable_private_keys, blank, passphrase (none: it holds nothing secret), avoid_reuse, descriptors, load_on_startup
    assert_eq!(params_of(&calls, "createwallet")[0], json!(["freebank-ecash-x", true, true, "", false, true, true]));
    let req = &params_of(&calls, "/wallet/freebank-ecash-x importdescriptors")[0][0];
    for d in req.as_array().unwrap() {
        let desc = d["desc"].as_str().unwrap();
        assert!(desc.contains("tpub") && !desc.contains("prv"), "public keys only: {desc}");
    }
    assert!(!methods(&calls).iter().any(|m| m.contains("walletpassphrase") || m.contains("encryptwallet")), "no passphrase");
}

#[tokio::test]
async fn a_wallet_of_that_name_that_can_sign_or_has_other_keys_is_left_alone() {
    let (main, _) = keys(Chain::Regtest);
    let (c, calls) = stub::serve_paths(|_, m, _| match m {
        "listwallets" => Ok(json!(["freebank-ecash-x"])),
        // A wallet with private keys (a v0.2.6 build before the review, or anyone's) isn't ours.
        "getwalletinfo" => Ok(json!({"private_keys_enabled": true})),
        "getaddressinfo" => Ok(json!({"ismine": true})),
        _ => Err((-32601, "Method not found".into())),
    });
    let e = wallet::create(&conn_for(&c), "freebank-ecash-x", &main.public).await.unwrap_err();
    assert!(e.contains("isn't this one") && e.contains("won't change it"), "{e}");
    assert!(!methods(&calls).iter().any(|m| m.contains("createwallet") || m.contains("importdescriptors")));
}

/// A wallet of ours whose making stopped (no keys yet, or only the receive keys) gets its keys now, not refused for
/// good; a watch-only wallet with other keys is still left alone.
#[tokio::test]
async fn a_half_made_wallet_of_ours_is_finished() {
    let (main, _) = keys(Chain::Regtest);
    let first = main.public.address(0, 0).unwrap();
    let change = main.public.address(1, 0).unwrap();
    for (case, receive_before, descriptors) in [("blank", false, 0), ("receive only", true, 1), ("other keys", false, 2)] {
        let imported = std::sync::Arc::new(std::sync::Mutex::new(false));
        let imp = imported.clone();
        let (f, ch) = (first.clone(), change.clone());
        let (c, calls) = stub::serve_paths(move |_, m, p| match m {
            "listwallets" => Ok(json!(["freebank-ecash-x"])),
            "getwalletinfo" => Ok(json!({"private_keys_enabled": false})),
            "listdescriptors" => Ok(json!({"descriptors": vec![json!({"desc": "wpkh(x)"}); descriptors]})),
            "importdescriptors" => {
                *imp.lock().unwrap() = true;
                Ok(json!([{"success": true}, {"success": true}]))
            }
            "getaddressinfo" => {
                let done = *imported.lock().unwrap();
                Ok(json!({"ismine": (p[0] == f && (receive_before || done)) || (p[0] == ch && done)}))
            }
            _ => Err((-32601, "Method not found".into())),
        });
        let r = wallet::create(&conn_for(&c), "freebank-ecash-x", &main.public).await;
        assert!(!methods(&calls).iter().any(|m| m.contains("createwallet")), "{case}");
        if case == "other keys" {
            assert!(r.unwrap_err().contains("isn't this one"), "{case}");
            assert!(params_of(&calls, "/wallet/freebank-ecash-x importdescriptors").is_empty(), "{case}");
        } else {
            r.unwrap();
            assert_eq!(params_of(&calls, "/wallet/freebank-ecash-x importdescriptors").len(), 1, "{case}");
        }
    }
}

#[tokio::test]
async fn an_address_from_the_node_is_checked_against_the_key() {
    let (main, _) = keys(Chain::Regtest);
    let fp = main.public.fingerprint;
    let good = main.public.address(0, 5).unwrap();
    let good_desc = format!("wpkh([{}/84h/1h/0h/0/5]{})#x", fp, main.public.pubkey(0, 5).unwrap());
    let g = (good.clone(), good_desc.clone());
    let (c, _) = stub::serve_paths(move |_, m, p| match m {
        "getnewaddress" => Ok(json!(g.0)),
        "getaddressinfo" if p[0] == g.0 => Ok(json!({"desc": g.1})),
        _ => Err((-32601, "Method not found".into())),
    });
    assert_eq!(wallet::new_address(&conn_for(&c), "w", &main.public).await.unwrap(), good);
    // Someone gave the node other keys (review M3): its address doesn't match what the key gives for its place.
    let foreign = keys(Chain::Regtest).1.public.address(0, 5).unwrap();
    let f = (foreign.clone(), good_desc);
    let (c, _) = stub::serve_paths(move |_, m, p| match m {
        "getnewaddress" => Ok(json!(f.0)),
        "getaddressinfo" if p[0] == f.0 => Ok(json!({"desc": f.1})),
        _ => Err((-32601, "Method not found".into())),
    });
    let e = wallet::new_address(&conn_for(&c), "w", &main.public).await.unwrap_err();
    assert!(e.contains("isn't this wallet's"), "{e}");
}

// ---- Checking and signing a payment ----

/// A PSBT as a watch-only wallet would fund it: one coin of the account at (0, 3), to `to` for `sats`, change to (1, 2)
/// unless `change` says otherwise, `fee` left over.
fn parent(coin: TxOut) -> Transaction {
    Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint { txid: Txid::from_str(&h("ab")).unwrap(), vout: 0 },
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness: Witness::new(),
        }],
        output: vec![TxOut { value: Amount::from_sat(5_000), script_pubkey: ScriptBuf::new() }, coin],
    }
}

fn funded(acct: &AccountKey, to: ScriptBuf, sats: u64, fee: u64, change: Option<ScriptBuf>) -> String {
    let p = &acct.public;
    let coin_script = p.script(0, 3).unwrap();
    let value = 1_000_000u64;
    let change_script = change.unwrap_or_else(|| p.script(1, 2).unwrap());
    let prev = parent(TxOut { value: Amount::from_sat(value), script_pubkey: coin_script.clone() });
    let tx = Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::from_consensus(super::replay_locktime()),
        input: vec![TxIn {
            previous_output: OutPoint { txid: prev.compute_txid(), vout: 1 },
            script_sig: ScriptBuf::new(),
            sequence: Sequence(0xffff_fffd),
            witness: Witness::new(),
        }],
        output: vec![
            TxOut { value: Amount::from_sat(sats), script_pubkey: to },
            TxOut { value: Amount::from_sat(value - sats - fee), script_pubkey: change_script },
        ],
    };
    let mut psbt = Psbt::from_unsigned_tx(tx).unwrap();
    psbt.inputs[0].witness_utxo = Some(TxOut { value: Amount::from_sat(value), script_pubkey: coin_script });
    psbt.inputs[0].non_witness_utxo = Some(prev);
    let acct_n = p.account.index();
    let path = |b: u32, i: u32| DerivationPath::from_str(&format!("m/84'/1'/{}'/{}/{}", acct_n, b, i)).unwrap();
    psbt.inputs[0].bip32_derivation = BTreeMap::from([(p.pubkey(0, 3).unwrap().0, (p.fingerprint, path(0, 3)))]);
    psbt.outputs[1].bip32_derivation = BTreeMap::from([(p.pubkey(1, 2).unwrap().0, (p.fingerprint, path(1, 2)))]);
    use base64::{engine::general_purpose::STANDARD, Engine};
    STANDARD.encode(psbt.serialize())
}

#[test]
fn a_payment_is_signed_only_as_asked() {
    let (main, bids) = keys(Chain::Regtest);
    let to = bids.public.script(0, 0).unwrap();
    let expect = Expect { to: to.clone(), sats: 300_000, fee: 1_410, max_fee: wallet::MAX_FEE, max_rate: 11 };
    let psbt = funded(&main, to.clone(), 300_000, 1_410, None);
    let checked = sign::check(&psbt, &main.public, &expect).unwrap();
    assert_eq!((checked.fee, checked.spends.len(), checked.spends[0].place), (1_410, 1, (0, 3)));
    // Signed here: one witness of two items, the second the coin's key.
    let hex = sign::sign(checked.tx, &checked.spends, &main).unwrap();
    let tx: Transaction = encode::deserialize_hex(&hex).unwrap();
    assert_eq!(tx.input[0].witness.len(), 2);
    assert_eq!(tx.input[0].witness.nth(1).unwrap(), &main.public.pubkey(0, 3).unwrap().to_bytes()[..]);
    assert_eq!(tx.lock_time.to_consensus_u32(), 499_999_999);
    // Its ceiling is just above its own rate.
    let ceiling: f64 = sign::max_fee_rate(&hex, 1_410).unwrap().parse().unwrap();
    assert!(ceiling > 1_410.0 / tx.vsize() as f64 * 1e-5 && ceiling < 1e-3, "{ceiling}");
    assert_eq!(sign::max_fee_rate(&hex, 1_410).unwrap().split('.').nth(1).unwrap().len(), 8, "8 decimals, as Core takes");

    // Refused: change to someone else, another amount, another fee, a coin that isn't this account's.
    let foreign = bids.public.script(1, 0).unwrap();
    let bad = funded(&main, to.clone(), 300_000, 1_410, Some(foreign));
    assert!(sign::check(&bad, &main.public, &expect).unwrap_err().contains("pays somewhere it shouldn't"));
    let bad = funded(&main, to.clone(), 299_000, 2_410, None);
    assert!(sign::check(&bad, &main.public, &expect).unwrap_err().contains("isn't the amount"));
    let bad = funded(&main, to.clone(), 300_000, 50_000, None);
    assert!(sign::check(&bad, &main.public, &expect).unwrap_err().contains("another fee"));
    let theirs = funded(&bids, to.clone(), 300_000, 1_410, None);
    assert!(sign::check(&theirs, &main.public, &expect).unwrap_err().contains("isn't this wallet's"));
}

#[test]
fn a_payment_must_carry_the_replay_stamp_no_timelock_and_the_rate_asked() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let (main, bids) = keys(Chain::Regtest);
    let to = bids.public.script(0, 0).unwrap();
    let expect = Expect { to: to.clone(), sats: 300_000, fee: 1_410, max_fee: wallet::MAX_FEE, max_rate: 11 };
    let good = funded(&main, to.clone(), 300_000, 1_410, None);
    let altered = |f: &dyn Fn(&mut Psbt)| {
        let mut p = Psbt::deserialize(&STANDARD.decode(&good).unwrap()).unwrap();
        f(&mut p);
        STANDARD.encode(p.serialize())
    };
    // Re-review L-B: no replay stamp (replayable on Bitcoin), or a sequence that is final or a relative lock.
    let unstamped = altered(&|p| p.unsigned_tx.lock_time = bitcoin::absolute::LockTime::ZERO);
    assert!(sign::check(&unstamped, &main.public, &expect).unwrap_err().contains("replay stamp"));
    for seq in [0xffff_ffffu32, 0xffff_fffe, 10] {
        let held = altered(&|p| p.unsigned_tx.input[0].sequence = Sequence(seq));
        assert!(sign::check(&held, &main.public, &expect).unwrap_err().contains("timelock"), "{seq:x}");
    }
    // Re-review L-C: the rate is bounded here, from the transaction's size: 1,410 sats on ~141 vB is 10 sat/vB.
    let vsize = {
        let p = Psbt::deserialize(&STANDARD.decode(&good).unwrap()).unwrap();
        sign::signed_vsize(&p.unsigned_tx)
    };
    assert!((140..=142).contains(&vsize), "{vsize}");
    let tight = Expect { max_rate: 9, ..expect.clone() };
    assert!(sign::check(&good, &main.public, &tight).unwrap_err().contains("higher fee rate"));
    // A quote asks for its rate, and its payment may be no higher, plus one for rounding.
    let q = Quote { psbt: good.clone(), address: String::new(), sats: 300_000, fee: 1_410, rate: 10 };
    assert_eq!(q.expect(to.clone()).max_rate, 11);
    // With no change output, Core adds a leftover too small for change to the fee: that is allowed, up to a change
    // output at the rate and 1,000 sats for its spending and dust (on ~110 vB at 11 sat/vB: 1,210 + 341 + 1,000).
    let changeless = |sats: u64| {
        let mut p = Psbt::deserialize(&STANDARD.decode(&funded(&main, to.clone(), sats, 1_410, None)).unwrap()).unwrap();
        p.unsigned_tx.output.pop();
        p.outputs.pop();
        STANDARD.encode(p.serialize())
    };
    let leftover = changeless(1_000_000 - 1_410 - 600);
    let expect2 = Expect { sats: 1_000_000 - 1_410 - 600, fee: 2_010, ..expect.clone() };
    assert_eq!(sign::check(&leftover, &main.public, &expect2).unwrap().fee, 2_010);
    let too_much = changeless(1_000_000 - 1_410 - 1_200);
    let expect3 = Expect { sats: 1_000_000 - 1_410 - 1_200, fee: 2_610, ..expect.clone() };
    assert!(sign::check(&too_much, &main.public, &expect3).unwrap_err().contains("higher fee rate"));
    // With change, no margin: the rate alone.
    let with_change = funded(&main, to.clone(), 300_000, 1_600, None);
    let expect4 = Expect { fee: 1_600, ..expect.clone() };
    assert!(sign::check(&with_change, &main.public, &expect4).unwrap_err().contains("higher fee rate"));
}

#[test]
fn an_address_index_far_beyond_use_isnt_this_wallets() {
    // Re-review L-E: coins there would be stranded from a restore with any usual gap limit.
    let (main, _) = keys(Chain::Regtest);
    let p = &main.public;
    let path = |i: u32| DerivationPath::from_str(&format!("m/84'/1'/0'/0/{i}")).unwrap();
    assert_eq!(p.place(p.fingerprint, &path(super::keys::MAX_INDEX)), Some((0, super::keys::MAX_INDEX)));
    assert_eq!(p.place(p.fingerprint, &path(super::keys::MAX_INDEX + 1)), None);
    assert_eq!(p.place(p.fingerprint, &path(0x7fff_ffff)), None);
}

#[test]
fn an_ecash_address_is_host_and_port_only() {
    // Re-review L-D: reqwest reads "[::1]@" as a login and goes to the host after it.
    let at = |r: &str| super::conn::rpc_endpoint(&crate::node::Settings { l1_rpc: Some(r.into()), ..Default::default() });
    for bad in ["[::1]@evil.example:80", "[::1]:18302@evil.example", "127.0.0.1:1@evil.example", "u:p@127.0.0.1:22120",
                "127.0.0.1:22120/x", "127.0.0.1:22120?a=b", "127.0.0.1:22120#f", "https://127.0.0.1:1"] {
        assert!(at(bad).is_err(), "{bad}");
    }
    assert_eq!(at("127.0.0.1:22120").unwrap(), "127.0.0.1:22120");
    assert_eq!(at("http://127.0.0.1:22120/").unwrap(), "127.0.0.1:22120");
    assert_eq!(at("[::1]:8332").unwrap(), "[::1]:8332");
    assert_eq!(at("localhost").unwrap(), "localhost");
    assert!(super::conn::is_local(&at("[::1]:8332").unwrap()));
    assert!(!super::conn::is_local(&at("100.64.0.20:8332").unwrap()));
}

#[cfg(unix)]
#[test]
fn the_wallet_files_are_owner_only_and_a_loose_key_file_is_said() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("fb-ecash-perm-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("wallet")).unwrap();
    let r = Root::from_words(&[7u8; 32], Chain::Regtest).unwrap();
    let (main, bids) = (r.account(Chain::Regtest, Account::Main).unwrap(), r.account(Chain::Regtest, Account::Bids).unwrap());
    let fp = r.fingerprint().to_string();
    let (mn, bn) = wallet::names(&fp);
    let rec = wallet::Record {
        key_id: "k".into(),
        chain: "regtest".into(),
        fingerprint: fp,
        main_name: mn,
        bids_name: bn,
        main_xpub: main.public.to_record().0,
        bids_xpub: bids.public.to_record().0,
    };
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    wallet::write_record(&dir, &rec).unwrap();
    assert_eq!(mode(&wallet::record_path(&dir)), 0o600);
    bmm::save(&dir, &Bmm::default()).unwrap();
    assert_eq!(mode(&bmm::path(&dir)), 0o600);
    wallet::write_bids_key(&dir, &bids).unwrap();
    let key = wallet::bids_key_path(&dir);
    assert_eq!(mode(&key), 0o600);
    assert!(wallet::read_bids_key(&dir, &rec).is_ok());
    assert_eq!(wallet::key_warning(&dir), None);
    // Readable by others: made private again, and the key still read (the move back uses it); its warning stands
    // until it is read, however many times the key is read meanwhile.
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(wallet::read_bids_key(&dir, &rec).is_ok());
    assert_eq!(mode(&key), 0o600);
    assert!(wallet::read_bids_key(&dir, &rec).is_ok());
    let warning = wallet::key_warning(&dir).expect("the warning stands");
    assert!(warning.contains("made it private again") && warning.contains("its key may have been copied"));
    assert_eq!(mode(&wallet::key_warning_path(&dir)), 0o600);
    let _ = std::fs::remove_dir_all(&dir);
}

/// While the bidding key file's warning stands, bidding is off whatever was kept (the loop's next look turns it off),
/// and turning it on says the warning instead; "I've read this" takes it away, and bidding may be turned on again.
#[cfg(unix)]
#[tokio::test]
async fn a_key_file_found_readable_keeps_bidding_off_until_its_warning_is_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("fb-ecash-keywarn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("wallet")).unwrap();
    let r = Root::from_words(&[7u8; 32], Chain::Regtest).unwrap();
    let (main, bids) = (r.account(Chain::Regtest, Account::Main).unwrap(), r.account(Chain::Regtest, Account::Bids).unwrap());
    let fp = r.fingerprint().to_string();
    let (mn, bn) = wallet::names(&fp);
    let rec = wallet::Record {
        key_id: "k".into(),
        chain: "regtest".into(),
        fingerprint: fp,
        main_name: mn,
        bids_name: bn,
        main_xpub: main.public.to_record().0,
        bids_xpub: bids.public.to_record().0,
    };
    bmm::save(&dir, &Bmm { on: true, bid: 1_000, daily_cap: 10_000, ..Bmm::default() }).unwrap();
    wallet::write_bids_key(&dir, &bids).unwrap();
    std::fs::set_permissions(wallet::bids_key_path(&dir), std::fs::Permissions::from_mode(0o644)).unwrap();
    wallet::read_bids_key(&dir, &rec).unwrap();
    let runner = bmm::Runner::new();
    let b = runner.get(&dir).await.unwrap();
    assert!(!b.on, "bidding is off");
    assert!(!bmm::load(&dir).unwrap().on, "and kept off");
    assert_eq!(runner.set(&dir, true, 1_000, 10_000).await.unwrap_err(), wallet::key_warning(&dir).unwrap());
    // Off may still be saved (a new bid or cap), and it says nothing.
    assert!(runner.set(&dir, false, 2_000, 10_000).await.is_ok());
    wallet::key_warning_read(&dir).unwrap();
    assert_eq!(wallet::key_warning(&dir), None);
    assert!(runner.set(&dir, true, 2_000, 10_000).await.unwrap().on);
    assert!(runner.get(&dir).await.unwrap().on);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_coins_value_is_checked_against_its_parent_transaction() {
    // Re-review M-A: a segwit v0 signature commits only to its own input's value, so a lie about a coin's value must
    // be caught from the coin's parent transaction, which its txid vouches for.
    use base64::{engine::general_purpose::STANDARD, Engine};
    let (main, bids) = keys(Chain::Regtest);
    let to = bids.public.script(0, 0).unwrap();
    let expect = Expect { to: to.clone(), sats: 300_000, fee: 1_410, max_fee: wallet::MAX_FEE, max_rate: 11 };
    let good = funded(&main, to.clone(), 300_000, 1_410, None);
    let mut p = Psbt::deserialize(&STANDARD.decode(&good).unwrap()).unwrap();
    // The value lied about (higher than the parent's output): refused.
    p.inputs[0].witness_utxo.as_mut().unwrap().value = Amount::from_sat(2_000_000);
    let lied = STANDARD.encode(p.serialize());
    assert!(sign::check(&lied, &main.public, &expect).is_err());
    // No parent transaction at all: refused.
    let mut p = Psbt::deserialize(&STANDARD.decode(&good).unwrap()).unwrap();
    p.inputs[0].non_witness_utxo = None;
    let bare = STANDARD.encode(p.serialize());
    assert!(sign::check(&bare, &main.public, &expect).unwrap_err().contains("history"));
    // Another parent than the one the input names: refused.
    let mut p = Psbt::deserialize(&STANDARD.decode(&good).unwrap()).unwrap();
    p.inputs[0].non_witness_utxo = Some(parent(TxOut { value: Amount::from_sat(1_000_000), script_pubkey: ScriptBuf::new() }));
    let other = STANDARD.encode(p.serialize());
    assert!(sign::check(&other, &main.public, &expect).unwrap_err().contains("wrongly"));

    // Re-review M-A's own shape: value moved from one coin to the other, so the fee and everything else add up; only
    // the parents' values show the lie.
    let a = main.public.clone();
    let path = |b: u32, i: u32| DerivationPath::from_str(&format!("m/84'/1'/{}'/{}/{}", a.account.index(), b, i)).unwrap();
    let parents = [
        parent(TxOut { value: Amount::from_sat(600_000), script_pubkey: a.script(0, 3).unwrap() }),
        parent(TxOut { value: Amount::from_sat(400_000), script_pubkey: a.script(0, 4).unwrap() }),
    ];
    let tx = Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::from_consensus(super::replay_locktime()),
        input: parents
            .iter()
            .map(|p| TxIn {
                previous_output: OutPoint { txid: p.compute_txid(), vout: 1 },
                script_sig: ScriptBuf::new(),
                sequence: Sequence(0xffff_fffd),
                witness: Witness::new(),
            })
            .collect(),
        output: vec![
            TxOut { value: Amount::from_sat(300_000), script_pubkey: to.clone() },
            TxOut { value: Amount::from_sat(1_000_000 - 300_000 - 1_410), script_pubkey: a.script(1, 2).unwrap() },
        ],
    };
    let mut p = Psbt::from_unsigned_tx(tx).unwrap();
    for (n, (prev, i)) in parents.iter().zip([3u32, 4]).enumerate() {
        p.inputs[n].witness_utxo = Some(prev.output[1].clone());
        p.inputs[n].non_witness_utxo = Some(prev.clone());
        p.inputs[n].bip32_derivation = BTreeMap::from([(a.pubkey(0, i).unwrap().0, (a.fingerprint, path(0, i)))]);
    }
    p.outputs[1].bip32_derivation = BTreeMap::from([(a.pubkey(1, 2).unwrap().0, (a.fingerprint, path(1, 2)))]);
    assert!(sign::check(&STANDARD.encode(p.serialize()), &main.public, &expect).is_ok(), "told truly, it passes");
    p.inputs[0].witness_utxo.as_mut().unwrap().value = Amount::from_sat(700_000);
    p.inputs[1].witness_utxo.as_mut().unwrap().value = Amount::from_sat(300_000);
    let shifted = STANDARD.encode(p.serialize());
    assert!(sign::check(&shifted, &main.public, &expect).unwrap_err().contains("wrongly"));
}

#[tokio::test]
async fn a_send_goes_out_signed_here_with_a_fee_ceiling() {
    let (main, bids) = keys(Chain::Regtest);
    let to_addr = bids.public.address(0, 0).unwrap();
    let psbt = funded(&main, bids.public.script(0, 0).unwrap(), 300_000, 1_410, None);
    // The node answers with the payment's own txid.
    let unsigned_txid = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        Psbt::deserialize(&STANDARD.decode(&psbt).unwrap()).unwrap().unsigned_tx.compute_txid().to_string()
    };
    let answer = unsigned_txid.clone();
    let (c, calls) = stub::serve_paths(move |_, m, _| match m {
        "gettxout" => Ok(json!({"value": 0.01})),
        "sendrawtransaction" => Ok(json!(answer)),
        _ => Err((-32601, "Method not found".into())),
    });
    let q = Quote { psbt: psbt.clone(), address: to_addr.clone(), sats: 300_000, fee: 1_410, rate: 10 };
    let txid = wallet::sign_and_send(&conn_for(&c), &q, &main, None).await.unwrap();
    assert_eq!(txid, unsigned_txid);
    // Nothing but its coin's check and the finished transaction: no walletpassphrase, no walletprocesspsbt.
    assert_eq!(methods(&calls), ["gettxout", "sendrawtransaction"]);
    let p = &params_of(&calls, "sendrawtransaction")[0];
    assert!(p[1].as_str().unwrap().parse::<f64>().unwrap() > 0.0, "a fee-rate ceiling, not 0");

    // Re-review M-B: the node takes the signed payment but answers with an error. It may have gone out: said so,
    // with its coins, so the caller keeps it counted and a retry must spend one of them.
    let (c, _) = stub::serve_paths(|_, m, _| match m {
        "gettxout" => Ok(json!({"value": 0.01})),
        "sendrawtransaction" => Err((-26, "bad-txns".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    let f = wallet::sign_and_send(&conn_for(&c), &q, &main, None).await.unwrap_err();
    assert!(f.sent && f.message.contains("may have gone out") && f.inputs.len() == 1, "{f:?}");
    // A retry that doesn't spend one of those coins is refused before signing.
    let other = bitcoin::OutPoint { txid: Txid::from_str(&h("cd")).unwrap(), vout: 0 };
    let f2 = wallet::sign_and_send(&conn_for(&c), &q, &main, Some(&[other])).await.unwrap_err();
    assert!(!f2.sent && f2.message.contains("may still go out"), "{f2:?}");
    // One that does goes on to the node.
    let f3 = wallet::sign_and_send(&conn_for(&c), &q, &main, Some(&f.inputs)).await.unwrap_err();
    assert!(f3.sent, "{f3:?}");
}

/// A coin spent since the payment was prepared (by a bid, another payment, anything) stops it before it is signed:
/// nothing goes to the node, so nothing may have gone out. No answer about a coin stops it too.
#[tokio::test]
async fn a_coin_spent_since_the_payment_was_prepared_stops_it() {
    let (main, bids) = keys(Chain::Regtest);
    let psbt = funded(&main, bids.public.script(0, 0).unwrap(), 300_000, 1_410, None);
    let coin = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        Psbt::deserialize(&STANDARD.decode(&psbt).unwrap()).unwrap().unsigned_tx.input[0].previous_output
    };
    let q = Quote { psbt, address: bids.public.address(0, 0).unwrap(), sats: 300_000, fee: 1_410, rate: 10 };
    let cases: [(Result<Value, (i64, String)>, &str); 2] = [
        (Ok(Value::Null), wallet::SPENT),
        (Err((-28, "Loading block index...".into())), "The eCash node: Loading block index..."),
    ];
    for (answer, want) in cases {
        let (c, calls) = stub::serve_paths(move |_, m, _| match m {
            "gettxout" => answer.clone(),
            "sendrawtransaction" => Ok(json!(h("aa"))),
            _ => Err((-32601, "Method not found".into())),
        });
        let f = wallet::sign_and_send(&conn_for(&c), &q, &main, None).await.unwrap_err();
        assert_eq!((f.sent, f.message.as_str()), (false, want));
        assert!(params_of(&calls, "sendrawtransaction").is_empty(), "{want}");
        // The coin itself, the mempool's spends included.
        assert_eq!(params_of(&calls, "gettxout")[0], json!([coin.txid.to_string(), coin.vout, true]));
    }
    assert!(wallet::SPENT.starts_with("A coin this payment spends has been spent since it was prepared, so nothing was sent."));
}

/// A funded payment as `funded` gives it, its change moved to (1, `index`).
fn with_change_at(acct: &AccountKey, psbt: &str, index: u32) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let mut p = Psbt::deserialize(&STANDARD.decode(psbt).unwrap()).unwrap();
    let a = &acct.public;
    p.unsigned_tx.output[1].script_pubkey = a.script(1, index).unwrap();
    let path = DerivationPath::from_str(&format!("m/84'/1'/{}'/1/{}", a.account.index(), index)).unwrap();
    p.outputs[1].bip32_derivation = BTreeMap::from([(a.pubkey(1, index).unwrap().0, (a.fingerprint, path))]);
    STANDARD.encode(p.serialize())
}

/// A new address from the node may be at most reach::STEP past the furthest this wallet has taken on its branch (the
/// first one seen sets it): one further is where a restore from the words might not look. Each branch and account
/// keeps its own.
#[tokio::test]
async fn a_new_address_far_past_the_ones_taken_is_refused() {
    let d = std::env::temp_dir().join(format!("fb-ecash-reach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (main, bids) = keys(Chain::Regtest);
    let next = std::sync::Arc::new(std::sync::Mutex::new((0u32, 5u32)));
    let (n, m) = (next.clone(), main.public.clone());
    let (c, _) = stub::serve_paths(move |_, method, p| {
        let (b, i) = *n.lock().unwrap();
        let addr = m.address(b, i).unwrap();
        match method {
            "getnewaddress" | "getrawchangeaddress" => Ok(json!(addr)),
            "getaddressinfo" if p[0] == addr => {
                Ok(json!({"desc": format!("wpkh([{}/84h/1h/0h/{}/{}]{})#x", m.fingerprint, b, i, m.pubkey(b, i).unwrap())}))
            }
            _ => Err((-32601, "Method not found".into())),
        }
    });
    let conn = conn_for(&c).with_app_dir(&d);
    for (place, ok) in [((0, 5), true), ((0, 106), false), ((0, 105), true), ((0, 50), true), ((0, 206), false), ((0, 205), true)] {
        *next.lock().unwrap() = place;
        let r = wallet::new_address(&conn, "mw", &main.public).await;
        assert_eq!(r.is_ok(), ok, "{place:?}: {r:?}");
        if !ok {
            assert_eq!(r.unwrap_err(), super::reach::FAR);
        }
    }
    // The change branch keeps its own: the first one seen sets it.
    *next.lock().unwrap() = (1, 3_000);
    wallet::change_address(&conn, "mw", &main.public).await.unwrap();
    *next.lock().unwrap() = (1, 3_101);
    assert_eq!(wallet::change_address(&conn, "mw", &main.public).await.unwrap_err(), super::reach::FAR);
    // So does another account: the bidding wallet's first address isn't held to the main one's.
    assert!(super::reach::take(&d, &bids.public, (0, 900)).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(super::reach::path(&d)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A payment whose change the node put far past the change addresses this wallet has taken is refused before it is
/// signed, at its prepare's check and at the send.
#[tokio::test]
async fn a_payment_with_its_change_far_past_is_refused() {
    let d = std::env::temp_dir().join(format!("fb-ecash-reach-change-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (main, bids) = keys(Chain::Regtest);
    let near = funded(&main, bids.public.script(0, 0).unwrap(), 300_000, 1_410, None); // change at (1, 2)
    let far = with_change_at(&main, &near, 103);
    let (c, calls) = stub::serve_paths(|_, m, a| match m {
        "gettxout" => Ok(json!({"value": 0.01})),
        "sendrawtransaction" => {
            let tx: Transaction = encode::deserialize_hex(a[0].as_str().unwrap()).unwrap();
            Ok(json!(tx.compute_txid().to_string()))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c).with_app_dir(&d);
    let q = |psbt: &str| Quote { psbt: psbt.into(), address: bids.public.address(0, 0).unwrap(), sats: 300_000, fee: 1_410, rate: 10 };
    wallet::sign_and_send(&conn, &q(&near), &main, None).await.unwrap();
    let f = wallet::sign_and_send(&conn, &q(&far), &main, None).await.unwrap_err();
    assert_eq!((f.sent, f.message.as_str()), (false, super::reach::FAR));
    assert_eq!(params_of(&calls, "sendrawtransaction").len(), 1, "only the first went out");
    // Within the step it goes.
    wallet::sign_and_send(&conn, &q(&with_change_at(&main, &near, 102)), &main, None).await.unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Buying from the changer with eCash: the payment is funded with the quote (so the quote shows its fee), and the
/// payment signed is that same one, without funding another. Never once the quote's life is up, nor once a coin it
/// spends is spent; and a change address far past the ones taken stops the quote.
#[tokio::test]
async fn the_changers_ecash_payment_is_funded_with_the_quote_and_signed_as_funded() {
    let d = std::env::temp_dir().join(format!("fb-ecash-changer-in-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (main, bids) = keys(Chain::Regtest);
    let r = wallet::Record {
        key_id: "00".into(),
        chain: "regtest".into(),
        fingerprint: main.public.fingerprint.to_string(),
        main_name: "mw".into(),
        bids_name: "bw".into(),
        main_xpub: main.public.to_record().0,
        bids_xpub: bids.public.to_record().0,
    };
    // The changer's pay-in address: not this wallet's main account.
    let pay_in = bids.public.address(0, 7).unwrap();
    let psbt = funded(&main, bids.public.script(0, 7).unwrap(), 300_000, 1_410, None);
    let funded_txid = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        Psbt::deserialize(&STANDARD.decode(&psbt).unwrap()).unwrap().unsigned_tx.compute_txid().to_string()
    };
    let spent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answer = std::sync::Arc::new(std::sync::Mutex::new(psbt.clone()));
    let (s, a) = (spent.clone(), answer.clone());
    let (c, calls) = stub::serve_paths(move |_, m, _| match m {
        "validateaddress" => Ok(json!({"isvalid": true})),
        "estimatesmartfee" => Ok(json!({"feerate": 0.0001, "blocks": 6})),
        "walletcreatefundedpsbt" => Ok(json!({"psbt": *a.lock().unwrap(), "fee": 0.0000141, "changepos": 1})),
        "gettxout" if s.load(std::sync::atomic::Ordering::SeqCst) => Ok(Value::Null),
        "gettxout" => Ok(json!({"value": 0.01})),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c).with_app_dir(&d);
    let held = crate::changer::fund_in(&conn, &r, &pay_in, 300_000).await.unwrap();
    assert_eq!(held.fee, 1_410, "the quote shows the payment's own fee");
    let (txid, hex, fee, inputs) = crate::changer::sign_in(&conn, &main, &held, std::time::Instant::now()).await.unwrap();
    assert_eq!((txid.as_str(), fee), (funded_txid.as_str(), 1_410), "the payment funded is the one signed");
    let tx: Transaction = encode::deserialize_hex(&hex).unwrap();
    assert_eq!(tx.input.iter().map(|i| i.previous_output).collect::<Vec<_>>(), inputs);
    assert_eq!(params_of(&calls, "/wallet/mw walletcreatefundedpsbt").len(), 1, "funded once, at the quote");
    // A quote older than its 5 minutes: never signed.
    let old = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(301)).unwrap();
    assert!(crate::changer::sign_in(&conn, &main, &held, old).await.unwrap_err().contains("too old"));
    // A coin it spends spent since: never signed.
    spent.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(crate::changer::sign_in(&conn, &main, &held, std::time::Instant::now()).await.unwrap_err(), wallet::SPENT);
    // Change far past the change addresses taken (the first one above set the reach at 2): no quote.
    *answer.lock().unwrap() = with_change_at(&main, &psbt, 103);
    assert_eq!(crate::changer::fund_in(&conn, &r, &pay_in, 300_000).await.unwrap_err(), super::reach::FAR);
    let _ = std::fs::remove_dir_all(&d);
}

/// A record found not to be the words' own on a passphrase path is marked: until set-up keeps the words' own record,
/// no address of the record's is given out (Receive, Move it all back, an own-address withdrawal, a changer payout, a
/// Bring in all take theirs there). Set-up sets the record it replaces aside first, keeping the two newest copies.
#[tokio::test]
async fn a_record_not_the_words_own_gives_no_address_until_set_up_again() {
    let d = std::env::temp_dir().join(format!("fb-ecash-mismatch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let root = Root::from_words(&[7u8; 32], Chain::Regtest).unwrap();
    let (main, bids) = (root.account(Chain::Regtest, Account::Main).unwrap(), root.account(Chain::Regtest, Account::Bids).unwrap());
    let other = Root::from_words(&[9u8; 32], Chain::Regtest).unwrap().account(Chain::Regtest, Account::Main).unwrap();
    let record = |main_xpub: String| wallet::Record {
        key_id: "00".into(),
        chain: "regtest".into(),
        fingerprint: root.fingerprint().to_string(),
        main_name: "mw".into(),
        bids_name: "bw".into(),
        main_xpub,
        bids_xpub: bids.public.to_record().0,
    };
    let (good, swapped) = (record(main.public.to_record().0), record(other.public.xpub.to_string()));
    let m = main.public.clone();
    let (c, calls) = stub::serve_paths(move |_, method, p| {
        let addr = m.address(0, 5).unwrap();
        match method {
            "getnewaddress" => Ok(json!(addr)),
            "getaddressinfo" if p[0] == addr => {
                Ok(json!({"desc": format!("wpkh([{}/84h/1h/0h/0/5]{})#x", m.fingerprint, m.pubkey(0, 5).unwrap())}))
            }
            _ => Err((-32601, "Method not found".into())),
        }
    });
    let conn = conn_for(&c).with_app_dir(&d);
    wallet::write_record(&d, &good).unwrap();
    assert!(wallet::record_is_words(&d, &good, &root, Chain::Regtest).unwrap());
    assert!(!wallet::mismatched(&d));
    wallet::new_address(&conn, "mw", &main.public).await.unwrap();
    // Swapped in: the next passphrase path finds it, and the mark stands.
    wallet::write_record(&d, &swapped).unwrap();
    assert!(!wallet::record_is_words(&d, &swapped, &root, Chain::Regtest).unwrap());
    assert!(wallet::mismatched(&d));
    let asked = methods(&calls).len();
    assert_eq!(wallet::new_address(&conn, "mw", &main.public).await.unwrap_err(), wallet::MISMATCH);
    assert_eq!(super::commands::prepare_move_back(&conn, &swapped, None).await.unwrap_err(), wallet::MISMATCH);
    // Still there even when the words' own record is back: only set-up takes the mark away.
    wallet::write_record(&d, &good).unwrap();
    assert_eq!(wallet::new_address(&conn, "mw", &main.public).await.unwrap_err(), wallet::MISMATCH);
    assert_eq!(methods(&calls).len(), asked, "the node isn't asked for an address meanwhile");
    // Set-up: the record it replaces is set aside, and the mark goes.
    wallet::write_record(&d, &swapped).unwrap();
    wallet::keep_record(&d, &good).unwrap();
    assert!(!wallet::mismatched(&d));
    assert_eq!(wallet::read_record(&d), Some(good.clone()));
    let aside = |d: &std::path::Path| {
        std::fs::read_dir(d.join("wallet"))
            .unwrap()
            .filter(|e| e.as_ref().is_ok_and(|e| e.file_name().to_string_lossy().starts_with("ecash.json.mismatch-")))
            .count()
    };
    assert_eq!(aside(&d), 1);
    let kept = std::fs::read_dir(d.join("wallet")).unwrap().filter_map(|e| e.ok()).find(|e| {
        e.file_name().to_str().is_some_and(|n| n.starts_with("ecash.json.mismatch-"))
    });
    let kept = kept.unwrap().path();
    assert_eq!(serde_json::from_slice::<wallet::Record>(&std::fs::read(&kept).unwrap()).unwrap(), swapped);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777, 0o600);
    }
    wallet::new_address(&conn, "mw", &main.public).await.unwrap();
    // The same record again sets nothing aside; others do, and only the two newest copies stay.
    wallet::keep_record(&d, &good).unwrap();
    assert_eq!(aside(&d), 1);
    for _ in 0..3 {
        wallet::write_record(&d, &swapped).unwrap();
        wallet::keep_record(&d, &good).unwrap();
    }
    assert_eq!(aside(&d), 2);
    let _ = std::fs::remove_dir_all(&d);
}

/// An eCash node still syncing below the network's pinned block is said to be catching up, not to be on another chain;
/// one past it without the pinned block is on another chain.
#[tokio::test]
async fn a_node_still_catching_up_isnt_called_another_chain() {
    let net = crate::network::current();
    let pin = net.pin_hash.to_string();
    let other = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let o = other.clone();
    let (c, _) = stub::serve(move |m, _| match m {
        "getblockhash" if o.load(std::sync::atomic::Ordering::SeqCst) => Ok(json!(h("99"))),
        "getblockhash" => Ok(json!(pin)),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    let behind = super::conn::on_pinned_chain(&conn, "127.0.0.1:1", &json!({"blocks": net.pin_height - 1}), net).await.unwrap_err();
    assert!(behind.contains("still catching up") && behind.contains(&format!("of at least {}", net.pin_height)), "{behind}");
    assert!(super::conn::on_pinned_chain(&conn, "127.0.0.1:1", &json!({"blocks": net.pin_height}), net).await.is_ok());
    other.store(true, std::sync::atomic::Ordering::SeqCst);
    let off = super::conn::on_pinned_chain(&conn, "127.0.0.1:1", &json!({"blocks": net.pin_height + 5}), net).await.unwrap_err();
    assert!(off.contains("isn't on"), "{off}");
}

/// The treasury output gone from the eCash node's view: spent in its mempool is a deposit waiting; not in its chain at
/// all is the node and the enforcer disagreeing, said as such.
#[tokio::test]
async fn a_treasury_missing_from_the_node_isnt_called_a_deposit_waiting() {
    let in_chain = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let i = in_chain.clone();
    let (c, _) = stub::serve(move |m, p| match m {
        "gettxout" if p[2] == json!(true) => Ok(Value::Null),
        "gettxout" if i.load(std::sync::atomic::Ordering::SeqCst) => Ok(json!({"value": 1.0, "confirmations": 3})),
        "gettxout" => Ok(Value::Null),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    let txid = Txid::from_str(&h("77")).unwrap();
    assert!(super::deposit::treasury_out(&conn, &txid, 0).await.unwrap_err().contains("already waiting"));
    in_chain.store(false, std::sync::atomic::Ordering::SeqCst);
    let off = super::deposit::treasury_out(&conn, &txid, 0).await.unwrap_err();
    assert!(off.contains("doesn't show FreeBank's treasury where the enforcer says it is"), "{off}");
}

/// Bring in's move: "didn't take" only when the node refused it; no answer, a dropped connection or a strange answer
/// may have let it out, and says so.
#[test]
fn a_bring_in_move_says_didnt_take_only_when_refused() {
    use crate::rpc::RpcError;
    let t = h("aa");
    assert_eq!(super::other::move_answer(Ok(json!(t)), &t), Ok(t.clone()));
    let refused = super::other::move_answer(Err(RpcError::Rpc { code: -26, message: "bad-txns".into() }), &t).unwrap_err();
    assert!(refused.starts_with("The eCash node didn't take the payment"), "{refused}");
    for e in [RpcError::Busy, RpcError::Unreachable("reset".into()), RpcError::Http(500)] {
        assert!(super::other::move_answer(Err(e), &t).unwrap_err().contains("may have gone out"));
    }
    assert!(super::other::move_answer(Ok(json!(h("bb"))), &t).unwrap_err().contains("may have gone out"));
}

/// Bring in's prepared move pays only this wallet's words' own main address at the place booked when the coins were
/// found: a destination from a record swapped in for the find, and put back before the move, is refused.
#[test]
fn a_bring_in_move_pays_only_the_words_own_address() {
    let (main, _) = keys(Chain::Regtest);
    let other = Root::from_words(&[9u8; 32], Chain::Regtest).unwrap().account(Chain::Regtest, Account::Main).unwrap();
    let coin = super::other::Coin {
        outpoint: OutPoint { txid: Txid::from_str(&h("e1")).unwrap(), vout: 0 },
        value: 500_000,
        place: (0, 0),
        script: other.public.script(0, 0).unwrap(),
        height: 1,
    };
    for (to, words_own) in [(main.public.script(0, 5).unwrap(), true), (other.public.script(0, 5).unwrap(), false)] {
        let m = super::other::sweep(std::slice::from_ref(&coin), to, 2.0).unwrap();
        assert_eq!(super::other::pays_only(&m.tx, &main.public, (0, 5)), words_own);
    }
    assert!(!super::other::pays_only(
        &super::other::sweep(std::slice::from_ref(&coin), main.public.script(0, 5).unwrap(), 2.0).unwrap().tx,
        &main.public,
        (0, 6)
    ));
}

/// A move into the bidding wallet is checked at its confirm against the words' own bidding key, at the place booked when
/// it was prepared: an address from an ecash.json swapped in for the prepare, and put back before the confirm, is
/// refused.
#[tokio::test]
async fn a_move_into_the_bidding_wallet_pays_only_the_words_own_address() {
    let (main, bids) = keys(Chain::Regtest);
    // Another key, written into the file as the bidding xpub under the words' own fingerprint (a descriptor's origin is
    // only a label, so the node's wallet for it can carry that fingerprint too).
    let other = Root::from_words(&[9u8; 32], Chain::Regtest).unwrap().account(Chain::Regtest, Account::Bids).unwrap();
    let fp = main.public.fingerprint;
    for (xpub, words_own) in [(&bids.public.xpub, true), (&other.public.xpub, false)] {
        let r = wallet::Record {
            key_id: "00".into(),
            chain: "regtest".into(),
            fingerprint: fp.to_string(),
            main_name: "mw".into(),
            bids_name: "bw".into(),
            main_xpub: main.public.to_record().0,
            bids_xpub: xpub.to_string(),
        };
        let acct = r.public(Account::Bids).unwrap();
        let to = acct.address(0, 5).unwrap();
        let to_desc = format!("wpkh([{}/84h/1h/1h/0/5]{})#x", fp, acct.pubkey(0, 5).unwrap());
        let psbt = funded(&main, acct.script(0, 5).unwrap(), 300_000, 1_410, None);
        let t = to.clone();
        let (c, _) = stub::serve_paths(move |_, m, a| match m {
            "getnewaddress" => Ok(json!(t)),
            "getaddressinfo" if a[0] == t => Ok(json!({"desc": to_desc})),
            "validateaddress" => Ok(json!({"isvalid": true})),
            "estimatesmartfee" => Ok(json!({"feerate": 0.0001, "blocks": 6})),
            "walletcreatefundedpsbt" => Ok(json!({"psbt": psbt, "fee": 0.0000141, "changepos": 1})),
            _ => Err((-32601, "Method not found".into())),
        });
        let view = super::commands::prepare_send(&conn_for(&c), &r, "", Some(300_000), true).await.unwrap();
        assert_eq!(view.address, to);
        assert_eq!(super::commands::booked_to_words_bids(&view.id, &bids.public), Some(words_own), "words' own: {words_own}");
    }
}

/// A prepared move back holds its coins from the bidding loop for as long as the move is good: a bid takes another
/// coin, and once the move is done or stale the coin bids again.
#[tokio::test]
async fn a_prepared_move_back_holds_its_coins_from_the_bidding_loop() {
    let (main, bids) = keys(Chain::Regtest);
    let p = bids.public.clone();
    let coin = |i: u32, txid: &str, amount: f64| {
        json!({"txid": txid, "vout": 1, "amount": amount,
               "desc": format!("wpkh([{}/84h/1h/1h/0/{}]{})#x", p.fingerprint, i, p.pubkey(0, i).unwrap()),
               "scriptPubKey": p.script(0, i).unwrap().to_hex_string()})
    };
    let unspent = json!([coin(1, &h("a7"), 0.001), coin(2, &h("a8"), 0.002)]);
    let change = p.address(1, 4).unwrap();
    let change_desc = format!("wpkh([{}/84h/1h/1h/1/4]{})#x", p.fingerprint, p.pubkey(1, 4).unwrap());
    let to = main.public.address(0, 5).unwrap();
    let to_desc = format!("wpkh([{}/84h/1h/0h/0/5]{})#x", main.public.fingerprint, main.public.pubkey(0, 5).unwrap());
    let moving = funded(&bids, main.public.script(0, 5).unwrap(), 300_000, 1_410, None);
    let moving_coin = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        Psbt::deserialize(&STANDARD.decode(&moving).unwrap()).unwrap().unsigned_tx.input[0].previous_output
    };
    let (tip, t) = (h("0b"), h("0b"));
    let (e, ecalls) = stub::serve_paths(move |_, m, a| match m {
        "getbestblockhash" => Ok(json!(t)),
        "listunspent" => Ok(unspent.clone()),
        "getrawchangeaddress" => Ok(json!(change)),
        "getaddressinfo" if a[0] == change => Ok(json!({"desc": change_desc})),
        "getnewaddress" => Ok(json!(to)),
        "getaddressinfo" if a[0] == to => Ok(json!({"desc": to_desc})),
        "validateaddress" => Ok(json!({"isvalid": true})),
        "estimatesmartfee" => Ok(json!({"feerate": 0.0001, "blocks": 6})),
        "walletcreatefundedpsbt" => Ok(json!({"psbt": moving, "fee": 0.0000141, "changepos": 1})),
        "sendrawtransaction" => {
            let tx: Transaction = encode::deserialize_hex(a[0].as_str().unwrap()).unwrap();
            Ok(json!(tx.compute_txid().to_string()))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&e);
    let record = wallet::Record {
        key_id: "00".into(),
        chain: "regtest".into(),
        fingerprint: main.public.fingerprint.to_string(),
        main_name: "mw".into(),
        bids_name: "bw".into(),
        main_xpub: main.public.to_record().0,
        bids_xpub: bids.public.to_record().0,
    };
    // Preparing the move holds the coin it spends.
    let view = super::commands::prepare_move_back(&conn, &record, Some(300_000)).await.unwrap();
    assert!(bmm::held_coins().contains(&moving_coin));
    // A coin the bid loop would take, held by a move: the bid takes the next.
    let held = OutPoint { txid: Txid::from_str(&h("a7")).unwrap(), vout: 1 };
    bmm::hold("test-held-a7", vec![held]);
    let (fb, _) = freebank_template(tip.clone());
    let bw = Bids { name: "bw", key: &bids };
    let mut b = Bmm { on: true, ..Bmm::default() };
    assert!(matches!(bmm::tick(&mut b, &conn, &fb, &bw, 1_000_000, &no_stop, &no_keep).await.unwrap(), Did::Bid { .. }));
    let sent: Transaction = encode::deserialize_hex(params_of(&ecalls, "sendrawtransaction")[0][0].as_str().unwrap()).unwrap();
    assert_eq!(sent.input[0].previous_output.txid.to_string(), h("a8"));
    // Released (the move done or given up), it bids again.
    bmm::release("test-held-a7");
    super::commands::release_move_back(&view.id);
    assert!(!bmm::held_coins().contains(&held) && !bmm::held_coins().contains(&moving_coin));
    let mut b = Bmm { on: true, ..Bmm::default() };
    bmm::tick(&mut b, &conn, &fb, &bw, 1_000_000, &no_stop, &no_keep).await.unwrap();
    let sent: Transaction = encode::deserialize_hex(params_of(&ecalls, "sendrawtransaction")[1][0].as_str().unwrap()).unwrap();
    assert_eq!(sent.input[0].previous_output.txid.to_string(), h("a7"));
    // A hold lapses with the prepared move's life.
    bmm::hold_since("test-stale", vec![held], std::time::Instant::now() - std::time::Duration::from_secs(301));
    assert!(!bmm::held_coins().contains(&held));
    bmm::release("test-stale");
}

#[tokio::test]
async fn everything_means_the_balance_less_the_fee() {
    let (c, calls) = stub::serve_paths(|_, m, p| match m {
        "validateaddress" => Ok(json!({"isvalid": p[0] != "nonsense"})),
        "getbalances" => Ok(json!({"mine": {"trusted": 1.0, "untrusted_pending": 0.5, "immature": 0}})),
        "estimatesmartfee" => Ok(json!({"errors": ["Insufficient data or no feerate found"], "blocks": 6})),
        "walletcreatefundedpsbt" => Ok(json!({"psbt": "cHNidP8=", "fee": 0.0000141, "changepos": -1})),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    let q = wallet::quote(&conn, "w", "bcrt1qexample", None).await.unwrap();
    assert_eq!((q.sats, q.fee), (100_000_000 - 1410, 1410));
    let p = &params_of(&calls, "/wallet/w walletcreatefundedpsbt")[0];
    assert_eq!(p[0], json!([]), "the node chooses the coins");
    assert_eq!(p[1], json!([{"bcrt1qexample": "1.00000000"}]));
    assert_eq!(p[2], json!(499_999_999));
    assert_eq!(p[3], json!({"fee_rate": 2.0, "replaceable": true, "subtractFeeFromOutputs": [0]}));
    // With the key paths in, so the payment can be checked here.
    assert_eq!(p[4], json!(true));
    // Transaction version 2 and PSBT version 0: a Core 32 node otherwise answers with version 2, which can't be read.
    assert_eq!((&p[5], &p[6]), (&json!(2), &json!(0)));
    assert_eq!(wallet::quote(&conn, "w", "nonsense", Some(1)).await.unwrap_err(), "That isn't an eCash address.");
}

/// From the bidding wallet only confirmed coins go, named as the inputs: a lost bid's change (the wallet's own, in the
/// mempool, so in the trusted balance) can't confirm before the bid, and would be abandoned with it.
#[tokio::test]
async fn the_bidding_wallet_pays_from_confirmed_coins_only() {
    let (c, calls) = stub::serve_paths(|_, m, p| match m {
        "validateaddress" => Ok(json!({"isvalid": true})),
        "getbalances" => Ok(json!({"mine": {"trusted": 1.5, "untrusted_pending": 0, "immature": 0}})),
        "listunspent" if p[0] == json!(1) => Ok(json!([{"txid": h("a1"), "vout": 0, "amount": 0.4}, {"txid": h("a2"), "vout": 3, "amount": 0.6}])),
        "estimatesmartfee" => Ok(json!({"feerate": 0.00001, "blocks": 6})),
        "walletcreatefundedpsbt" => Ok(json!({"psbt": "cHNidP8=", "fee": 0.0000141, "changepos": -1})),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    let q = wallet::quote_from(&conn, "bw", "bcrt1qexample", None, true).await.unwrap();
    assert_eq!((q.sats, q.fee), (100_000_000 - 1410, 1410), "everything confirmed, not the trusted 1.5");
    let p = &params_of(&calls, "/wallet/bw walletcreatefundedpsbt")[0];
    assert_eq!(p[0], json!([{"txid": h("a1"), "vout": 0}, {"txid": h("a2"), "vout": 3}]));
    assert_eq!(p[1], json!([{"bcrt1qexample": "1.00000000"}]));
    wallet::quote_from(&conn, "bw", "bcrt1qexample", Some(50_000), true).await.unwrap();
    assert_eq!(params_of(&calls, "/wallet/bw walletcreatefundedpsbt")[1][0], p[0]);
    // Nothing confirmed: nothing to send, never the node's own choice.
    let (c, calls) = stub::serve_paths(|_, m, _| match m {
        "validateaddress" => Ok(json!({"isvalid": true})),
        "listunspent" => Ok(json!([])),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    assert_eq!(wallet::quote_from(&conn, "bw", "bcrt1qexample", None, true).await.unwrap_err(), "There is nothing to send yet.");
    assert_eq!(
        wallet::quote_from(&conn, "bw", "bcrt1qexample", Some(50_000), true).await.unwrap_err(),
        "There isn't enough ECX for that and its fee."
    );
    assert!(params_of(&calls, "/wallet/bw walletcreatefundedpsbt").is_empty());
}

#[tokio::test]
async fn an_older_node_is_asked_again_without_the_psbt_version() {
    // A node before Core 32 doesn't take the last two arguments: it answers with its help text, code -1.
    let (c, calls) = stub::serve_paths(|_, m, p| match m {
        "validateaddress" => Ok(json!({"isvalid": true})),
        "estimatesmartfee" => Ok(json!({"feerate": 0.00001, "blocks": 6})),
        "walletcreatefundedpsbt" if p.as_array().map_or(0, |a| a.len()) > 5 => Err((-1, "walletcreatefundedpsbt ( [{\"txid\":\"hex\",...},...] ) ...".into())),
        "walletcreatefundedpsbt" => Ok(json!({"psbt": "cHNidP8=", "fee": 0.0000141, "changepos": 1})),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    let q = wallet::quote(&conn, "w", "bcrt1qexample", Some(50_000)).await.unwrap();
    assert_eq!((q.sats, q.fee, q.psbt.as_str()), (50_000, 1410, "cHNidP8="));
    let tries: Vec<Vec<Value>> =
        params_of(&calls, "/wallet/w walletcreatefundedpsbt").iter().map(|p| p.as_array().unwrap().clone()).collect();
    assert_eq!(tries.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![7, 5]);
    assert_eq!(tries[0][..5], tries[1][..]);
    // Any other refusal isn't retried.
    let (c, calls) = stub::serve_paths(|_, m, _| match m {
        "validateaddress" => Ok(json!({"isvalid": true})),
        "estimatesmartfee" => Ok(json!({"feerate": 0.00001, "blocks": 6})),
        "walletcreatefundedpsbt" => Err((-4, "Insufficient funds".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    let e = wallet::quote(&conn_for(&c), "w", "bcrt1qexample", Some(50_000)).await.unwrap_err();
    assert_eq!(e, "There isn't enough ECX for that and its fee.");
    assert_eq!(params_of(&calls, "/wallet/w walletcreatefundedpsbt").len(), 1);
}

#[test]
fn a_phone_is_told_what_leaves_and_where() {
    use super::commands::approve_text;
    assert_eq!(approve_text(false, 50_000_000, "bc1qxyz"), "Send 0.50000000 ECX to bc1qxyz");
    assert_eq!(approve_text(true, 1_000_000, "bc1qbid"), "Move 0.01000000 ECX into the bidding wallet (bc1qbid)");
}

// ---- Bidding ----

#[test]
fn the_m8_carries_the_tag_the_slot_h_star_and_the_tip_reversed() {
    let critical = format!("aa{}", "00".repeat(31));
    let tip = format!("{}ff", "00".repeat(31));
    let d = bmm::m8_data(&critical, &tip).unwrap();
    assert_eq!(d, format!("00bf0082{}ff{}", critical, "00".repeat(31)));
    assert_eq!(d.len() / 2, 0x44);
    assert!(bmm::m8_data("zz", &tip).is_err());
}

/// A bid whose fee rate passes 1 BTC/kvB (about 0.187 ECX on a bid's size) still goes out: the node is given no
/// ceiling to refuse it on, and the fee is the bid, checked against the cap here.
#[tokio::test]
async fn a_large_bid_goes_out() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0a");
    let (e, ecalls) = ecash_for_bid(tip.clone(), &bids);
    let (fb, _) = freebank_template(tip);
    let mut b = Bmm { on: true, bid: 20_000_000, daily_cap: 50_000_000, ..Bmm::default() };
    let bw = Bids { name: "bw", key: &bids };
    let did = bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_000, &no_stop, &no_keep).await.unwrap();
    assert!(matches!(did, Did::Bid { height: 9, .. }), "{did:?}");
    let sent = &params_of(&ecalls, "sendrawtransaction")[0];
    let tx: Transaction = encode::deserialize_hex(sent[0].as_str().unwrap()).unwrap();
    assert_eq!(tx.output[1].value.to_sat(), 50_000_000 - 20_000_000, "the bid is the fee");
}

/// A pass works on the settings as it read them; changed meanwhile (the bid or cap lowered, during a slow
/// connect_block), it doesn't bid at the old ones, and the next pass bids at the new.
#[tokio::test]
async fn a_bid_isnt_sent_at_settings_changed_since_the_pass_read_them() {
    let d = std::env::temp_dir().join(format!("fb-bmm-changed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let runner = bmm::Runner::new();
    runner.set(&d, true, 10_000, 500_000).await.unwrap();
    let (_, bids) = keys(Chain::Regtest);
    let bw = Bids { name: "bw", key: &bids };
    let (e, ecalls) = ecash_for_bid(h("0a"), &bids);
    let (fb, _) = freebank_template(h("0a"));
    let seen = runner.changes();
    let mut work = runner.get(&d).await.unwrap();
    runner.set(&d, true, 5_000, 200_000).await.unwrap();
    let still = || runner.unchanged_since(seen);
    assert_eq!(bmm::tick(&mut work, &conn_for(&e), &fb, &bw, 1_000_000, &still, &no_keep).await.unwrap(), Did::Nothing);
    assert!(params_of(&ecalls, "sendrawtransaction").is_empty(), "nothing went out at the old bid");
    // The next pass reads them again and bids at the new.
    let seen = runner.changes();
    let mut work = runner.get(&d).await.unwrap();
    let still = || runner.unchanged_since(seen);
    assert!(matches!(bmm::tick(&mut work, &conn_for(&e), &fb, &bw, 1_000_000, &still, &no_keep).await.unwrap(), Did::Bid { .. }));
    assert_eq!(work.rounds[0].fee, 5_000);
    let _ = std::fs::remove_dir_all(&d);
}

/// Settings or rounds that couldn't be saved aren't held either: they don't take effect anyway, and aren't shown or
/// saved later as if they had been.
#[tokio::test]
async fn settings_and_rounds_that_cant_be_saved_arent_held() {
    let d = std::env::temp_dir().join(format!("fb-bmm-unsaved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let runner = bmm::Runner::new();
    runner.set(&d, false, 10_000, 500_000).await.unwrap();
    // bmm.json made a folder with something in it: nothing can be saved over it (the runner holds what it read).
    let file = bmm::path(&d);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("x")).unwrap();
    assert!(runner.set(&d, true, 20_000, 600_000).await.is_err());
    assert!(runner.keep_rounds(&d, vec![round(&h("0a"), "live")]).await.is_err());
    std::fs::remove_dir_all(&file).unwrap();
    let b = runner.get(&d).await.unwrap();
    assert_eq!((b.on, b.bid, b.daily_cap), (false, 10_000, 500_000), "the change that couldn't be saved isn't held");
    assert!(b.rounds.is_empty(), "nor the rounds");
    assert!(!runner.unchanged_since(runner.changes()), "and bidding stays off");
    let _ = std::fs::remove_dir_all(&d);
}

fn no_keep(_: Vec<bmm::Round>) -> bmm::Kept {
    Box::pin(async { Ok(()) })
}

fn no_stop() -> bool {
    true
}

/// The eCash node for a bid: tip T, coins of the bidding wallet (one too small, one not its own), a change address;
/// it takes the bid (answering with its txid).
fn ecash_for_bid(tip: String, bids: &AccountKey) -> (crate::rpc::FreeBankClient, stub::Calls) {
    ecash_for_bid_sending(tip, bids, true)
}

/// As ecash_for_bid, the node answering the bid with its txid (`takes`) or an error.
fn ecash_for_bid_sending(tip: String, bids: &AccountKey, takes: bool) -> (crate::rpc::FreeBankClient, stub::Calls) {
    let p = bids.public.clone();
    let coin = |b: u32, i: u32, txid: &str, amount: f64| {
        json!({"txid": txid, "vout": 1, "amount": amount,
               "desc": format!("wpkh([{}/84h/1h/1h/{}/{}]{})#x", p.fingerprint, b, i, p.pubkey(b, i).unwrap()),
               "scriptPubKey": p.script(b, i).unwrap().to_hex_string()})
    };
    let mut foreign = coin(0, 9, &h("04"), 0.0005);
    foreign["scriptPubKey"] = json!(keys(Chain::Regtest).0.public.script(0, 9).unwrap().to_hex_string());
    let unspent = json!([coin(0, 1, &h("01"), 0.0000105), coin(0, 2, &h("02"), 0.001), coin(1, 0, &h("03"), 0.5), foreign]);
    let change = p.address(1, 4).unwrap();
    let change_desc = format!("wpkh([{}/84h/1h/1h/1/4]{})#x", p.fingerprint, p.pubkey(1, 4).unwrap());
    stub::serve_paths(move |_, m, a| match m {
        "getbestblockhash" => Ok(json!(tip)),
        "listunspent" => Ok(unspent.clone()),
        "getrawchangeaddress" => Ok(json!(change)),
        "getaddressinfo" if a[0] == change => Ok(json!({"desc": change_desc})),
        // As the node checks maxfeerate itself (Core 27+): 1 BTC/kvB or more is refused, whatever the payment.
        "sendrawtransaction" if a.get(1).and_then(|r| r.as_f64().or_else(|| r.as_str()?.parse().ok())).is_some_and(|r| r >= 1.0) => {
            Err((-8, "Fee rates larger than or equal to 1BTC/kvB are not accepted".into()))
        }
        "sendrawtransaction" if takes => {
            let tx: Transaction = encode::deserialize_hex(a[0].as_str().unwrap()).unwrap();
            Ok(json!(tx.compute_txid().to_string()))
        }
        "sendrawtransaction" => Err((-26, "bad-txns".into())),
        _ => Err((-32601, "Method not found".into())),
    })
}

fn freebank_template(tip: String) -> (crate::rpc::FreeBankClient, stub::Calls) {
    stub::serve(move |m, _| match m {
        "get_block_template" => Ok(json!({
            "critical_hash": h("cc"),
            "block": {"prev_main_hash": tip, "height": 9, "hex": "00"},
            "fees_sats": 0
        })),
        _ => Err((-32601, "Method not found".into())),
    })
}

#[tokio::test]
async fn a_bid_is_built_and_signed_here_from_the_smallest_own_coin_that_covers_it() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0a");
    let (e, ecalls) = ecash_for_bid(tip.clone(), &bids);
    let (fb, _) = freebank_template(tip.clone());
    let conn = conn_for(&e);
    let mut b = Bmm { on: true, ..Bmm::default() };
    let bw = Bids { name: "bw", key: &bids };
    let did = bmm::tick(&mut b, &conn, &fb, &bw, 1_000_000, &no_stop, &no_keep).await.unwrap();
    let sent = &params_of(&ecalls, "sendrawtransaction")[0];
    let tx: Transaction = encode::deserialize_hex(sent[0].as_str().unwrap()).unwrap();
    assert_eq!(did, Did::Bid { txid: tx.compute_txid().to_string(), height: 9 });
    // The 0.001 coin: the 1,050-sat one can't keep its change, the 0.0005 one isn't its own, the 0.5 one is bigger.
    assert_eq!(tx.input[0].previous_output.txid.to_string(), h("02"));
    assert_eq!(tx.input[0].witness.len(), 2, "signed here");
    // The M8 first, the change (the checked change address) after, the bid the fee, the replay stamp.
    let m8 = bmm::m8_data(&h("cc"), &tip).unwrap();
    assert_eq!(tx.output[0].script_pubkey.to_hex_string(), format!("6a44{}", m8));
    assert_eq!(tx.output[1].script_pubkey, bids.public.script(1, 4).unwrap());
    assert_eq!(tx.output[1].value.to_sat(), 100_000 - 10_000);
    assert_eq!(tx.lock_time.to_consensus_u32(), 499_999_999);
    assert_eq!(sent[1], json!(0), "no fee-rate ceiling at the node: the bid's fee is checked here");
    assert!(!methods(&ecalls).iter().any(|m| m.contains("signrawtransactionwithwallet") || m.contains("createrawtransaction")));
    let r = &b.rounds[0];
    assert_eq!((r.outcome.as_str(), r.fee, r.coin.as_ref().unwrap().value), ("live", 10_000, 100_000));
    // The same tip again: no second bid.
    assert_eq!(bmm::tick(&mut b, &conn, &fb, &bw, 1_000_010, &no_stop, &no_keep).await.unwrap(), Did::Nothing);
    // Switched off just before it would go out: it doesn't.
    let (e2, ecalls2) = ecash_for_bid(h("0b"), &bids);
    let (fb2, _) = freebank_template(h("0b"));
    let mut b2 = Bmm { on: true, ..Bmm::default() };
    assert_eq!(bmm::tick(&mut b2, &conn_for(&e2), &fb2, &bw, 1_000_000, &|| false, &no_keep).await.unwrap(), Did::Nothing);
    assert!(params_of(&ecalls2, "sendrawtransaction").is_empty());
}

fn round(tip: &str, outcome: &str) -> Round {
    Round {
        main_tip: tip.into(),
        critical: h("cc"),
        height: 9,
        block: json!({"prev_main_hash": tip, "height": 9, "hex": "00"}),
        txid: h("ee"),
        fee: 10_000,
        at: 1_000_000,
        outcome: outcome.into(),
        main_block: None,
        tries: 0,
        tried_tip: String::new(),
        misses: 0,
        last_tip: tip.into(),
        waits: 0,
        waited_tip: String::new(),
        paid: false,
        freed: false,
        coin: Some(Coin { txid: h("0f"), vout: 1, value: 100_000, branch: 0, index: 2 }),
    }
}

#[tokio::test]
async fn the_cap_counts_every_paid_bid() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0a");
    let (e, _) = ecash_for_bid(tip.clone(), &bids);
    let (fb, fcalls) = freebank_template(tip.clone());
    let conn = conn_for(&e);
    let bw = Bids { name: "bw", key: &bids };
    // A "lost" bid that was paid (seen confirmed) counts, as won and live ones do (review M2).
    let mut paid = round(&h("09"), "lost");
    paid.paid = true;
    paid.freed = true;
    paid.fee = 495_000;
    paid.at = 1_000_000 - 3600;
    let mut b = Bmm { on: true, rounds: vec![paid], ..Bmm::default() };
    match bmm::tick(&mut b, &conn, &fb, &bw, 1_000_000, &no_stop, &no_keep).await.unwrap() {
        Did::Waiting(w) => assert!(w.contains("reached your cap of 0.00500000"), "{w}"),
        d => panic!("{d:?}"),
    }
    // Off: no template asked for.
    let n = fcalls.lock().unwrap().len();
    let mut b = Bmm { on: false, ..Bmm::default() };
    assert_eq!(bmm::tick(&mut b, &conn, &fb, &bw, 2_000_000, &no_stop, &no_keep).await.unwrap(), Did::Nothing);
    assert_eq!(fcalls.lock().unwrap().len(), n);
}

#[test]
fn the_cap_counts_the_bids_on_one_coin_once_at_the_largest_fee() {
    // Re-review L-A: every bid of the last day counts, whatever the node says of it, but of bids on one coin only one
    // can confirm.
    let coin = |t: &str| Some(Coin { txid: h(t), vout: 1, value: 100_000, branch: 0, index: 2 });
    let at = |r: &mut Round, at: u64, fee: u64, c: &str| {
        r.at = at;
        r.fee = fee;
        r.coin = coin(c);
    };
    let (mut a, mut a2, mut b2, mut old) = (round(&h("0a"), "lost"), round(&h("0b"), "live"), round(&h("0c"), "lost"), round(&h("09"), "won"));
    at(&mut a, 1_000_000, 10_000, "0f");
    at(&mut a2, 1_000_100, 10_190, "0f"); // a's replacement: one coin
    at(&mut b2, 1_000_200, 10_000, "0e"); // another coin
    at(&mut old, 1_000_000 - 86_400, 400_000, "0d"); // more than a day before
    let b = Bmm { rounds: vec![old, a, a2, b2], ..Bmm::default() };
    assert_eq!(b.spent_today(1_000_300), 10_190 + 10_000);
}

#[test]
fn rounds_of_the_last_day_are_never_pruned() {
    let mut b = Bmm::default();
    for i in 0..250u64 {
        let mut r = round(&h("0a"), "lost");
        r.at = 1_000_000 + i;
        b.rounds.push(r);
    }
    b.prune(1_000_300);
    assert_eq!(b.rounds.len(), 250, "all within the day");
    for r in b.rounds.iter_mut().take(240) {
        r.at -= 86_400; // 240 older than a day, 10 newer
    }
    b.prune(1_000_300);
    assert_eq!(b.rounds.len(), 200);
    assert_eq!(b.rounds.iter().filter(|r| r.at + 86_400 > 1_000_300).count(), 10);
}

#[tokio::test]
async fn a_bid_is_recorded_before_it_goes_out_and_counts_if_the_node_errs() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0a");
    let (fb, _) = freebank_template(tip.clone());
    let bw = Bids { name: "bw", key: &bids };
    // The node gives an error for the bid: it may have gone out, so it stays recorded, live and counted.
    let (e, ecalls) = ecash_for_bid_sending(tip.clone(), &bids, false);
    let mut b = Bmm { on: true, ..Bmm::default() };
    let err = bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_000, &no_stop, &no_keep).await.unwrap_err();
    assert!(err.contains("may have gone out"), "{err}");
    assert_eq!(params_of(&ecalls, "sendrawtransaction").len(), 1);
    let sent: Transaction = encode::deserialize_hex(params_of(&ecalls, "sendrawtransaction")[0][0].as_str().unwrap()).unwrap();
    assert_eq!((b.rounds.len(), b.rounds[0].outcome.as_str()), (1, "live"));
    assert_eq!(b.rounds[0].txid, sent.compute_txid().to_string());
    assert_eq!(b.spent_today(1_000_000), 10_000);
    // The rounds can't be kept: nothing is sent, nothing recorded.
    let (e, ecalls) = ecash_for_bid(tip.clone(), &bids);
    let refuse = |_: Vec<Round>| -> bmm::Kept { Box::pin(async { Err("disk full".to_string()) }) };
    let mut b = Bmm { on: true, ..Bmm::default() };
    let err = bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_000, &no_stop, &refuse).await.unwrap_err();
    assert!(err.contains("wasn't sent") && err.contains("disk full"), "{err}");
    assert!(params_of(&ecalls, "sendrawtransaction").is_empty());
    assert!(b.rounds.is_empty());
    // Kept: the keeper sees the new round before the node does.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let s2 = seen.clone();
    let record = move |r: Vec<Round>| -> bmm::Kept {
        s2.lock().unwrap().push(r.len());
        Box::pin(async { Ok(()) })
    };
    let (e, _) = ecash_for_bid(tip.clone(), &bids);
    let mut b = Bmm { on: true, ..Bmm::default() };
    assert!(matches!(bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_000, &no_stop, &record).await.unwrap(), Did::Bid { .. }));
    assert_eq!(*seen.lock().unwrap(), vec![1]);
}

#[tokio::test]
async fn a_won_round_is_connected_with_the_block_that_carried_it() {
    let (_, bids) = keys(Chain::Regtest);
    let (e, _) = stub::serve_paths(|_, m, _| match m {
        "getbestblockhash" => Ok(json!(h("0b"))),
        // Won and confirmed: nothing more to watch.
        "gettransaction" => Ok(json!({"confirmations": 1, "blockhash": h("0b")})),
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, fcalls) = stub::serve(|m, _| match m {
        "get_bmm_inclusions" => Ok(json!([h("0b")])),
        "connect_block" => Ok(json!(true)),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "live")], ..Bmm::default() };
    bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    let r = &b.rounds[0];
    assert_eq!((r.outcome.as_str(), r.main_block.as_deref(), r.paid), ("won", Some(h("0b").as_str()), true));
    assert_eq!(r.block, Value::Null);
    assert_eq!(params_of(&fcalls, "connect_block")[0], json!([{"prev_main_hash": h("0a"), "height": 9, "hex": "00"}, h("0b")]));
}

#[tokio::test]
async fn no_inclusion_is_not_yet_until_three_new_tips() {
    let (_, bids) = keys(Chain::Regtest);
    let (fb, _) = stub::serve(|m, _| match m {
        "get_bmm_inclusions" => Ok(json!([])),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "live")], ..Bmm::default() };
    for (n, tip) in ["0b", "0c", "0d"].iter().enumerate() {
        let t = h(tip);
        let (e, _) = stub::serve_paths(move |_, m, _| match m {
            "getbestblockhash" => Ok(json!(t)),
            "gettransaction" => Ok(json!({"confirmations": 0, "details": [{"abandoned": false}]})),
            "getmempoolentry" => Ok(json!({"vsize": 190})),
            _ => Err((-32601, "Method not found".into())),
        });
        let bw = Bids { name: "bw", key: &bids };
        bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_600, &no_stop, &no_keep).await.unwrap();
        // The same tip again counts once.
        bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_601, &no_stop, &no_keep).await.unwrap();
        let want = if n < 2 { "live" } else { "lost" };
        assert_eq!(b.rounds[0].outcome, want, "after tip {}", n + 1);
    }
    assert_eq!(b.spent_today(1_000_600), 10_000, "a lost bid counts all the same (re-review L-A)");
}

#[tokio::test]
async fn a_round_whose_height_the_freebank_chain_has_is_lost_at_once() {
    // The walk-through's second run: after a rival won block 9, bidding waited three eCash blocks.
    let (_, bids) = keys(Chain::Regtest);
    let (fb, _) = stub::serve(|m, _| match m {
        "get_bmm_inclusions" => Ok(json!([])),
        "getblockcount" => Ok(json!(9)),
        _ => Err((-32601, "Method not found".into())),
    });
    let (e, _) = stub::serve_paths(|_, m, _| match m {
        "getbestblockhash" => Ok(json!(h("0b"))),
        "gettransaction" => Ok(json!({"confirmations": 0, "details": [{"abandoned": false}]})),
        "getmempoolentry" => Ok(json!({"vsize": 190})),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "live")], ..Bmm::default() };
    bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    assert_eq!(b.rounds[0].outcome, "lost");
}

#[tokio::test]
async fn a_lost_bid_that_confirms_after_all_is_paid_and_connected() {
    let (_, bids) = keys(Chain::Regtest);
    let (e, _) = stub::serve_paths(|_, m, _| match m {
        "getbestblockhash" => Ok(json!(h("0c"))),
        "gettransaction" => Ok(json!({"confirmations": 1, "blockhash": h("0b")})),
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, fcalls) = stub::serve(|m, _| match m {
        "connect_block" => Ok(json!(true)),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "lost")], ..Bmm::default() };
    bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    let r = &b.rounds[0];
    assert_eq!((r.outcome.as_str(), r.paid, r.freed), ("won", true, true));
    assert_eq!(params_of(&fcalls, "connect_block")[0][1], json!(h("0b")));
    assert_eq!(b.spent_today(1_000_600), 10_000);
}

#[tokio::test]
async fn a_lost_bid_out_of_the_mempool_is_abandoned_so_its_coin_bids_again() {
    let (_, bids) = keys(Chain::Regtest);
    let (e, ecalls) = stub::serve_paths(|_, m, _| match m {
        "getbestblockhash" => Ok(json!(h("0b"))),
        "getmempoolentry" => Err((-5, "Transaction not in mempool".into())),
        "gettransaction" => Ok(json!({"confirmations": 0, "details": [{"abandoned": false}]})),
        "abandontransaction" => Ok(Value::Null),
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, _) = stub::serve(|_, _| Err((-32601, "Method not found".into())));
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "lost")], ..Bmm::default() };
    bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    assert!(b.rounds[0].freed);
    assert_eq!(params_of(&ecalls, "/wallet/bw abandontransaction")[0], json!([h("ee")]));
}

#[tokio::test]
async fn a_lost_bid_still_held_by_the_ecash_node_is_replaced_from_its_recorded_coin() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0b");
    let p = bids.public.clone();
    let change = p.address(1, 4).unwrap();
    let change_desc = format!("wpkh([{}/84h/1h/1h/1/4]{})#x", p.fingerprint, p.pubkey(1, 4).unwrap());
    let t = tip.clone();
    let (e, ecalls) = stub::serve_paths(move |_, m, a| match m {
        "getbestblockhash" => Ok(json!(t)),
        // The lost bid: unconfirmed, still in the mempool.
        "gettransaction" => Ok(json!({"confirmations": 0, "details": []})),
        "getmempoolentry" => Ok(json!({"fees": {"base": 0.0002}, "vsize": 190})),
        "getrawchangeaddress" => Ok(json!(change)),
        "getaddressinfo" if a[0] == change => Ok(json!({"desc": change_desc})),
        "sendrawtransaction" => {
            let tx: Transaction = encode::deserialize_hex(a[0].as_str().unwrap()).unwrap();
            Ok(json!(tx.compute_txid().to_string()))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, _) = freebank_template(tip.clone());
    let mut lost = round(&h("09"), "lost");
    lost.fee = 20_000;
    let mut b = Bmm { on: true, bid: 20_000, rounds: vec![lost], ..Bmm::default() };
    bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_000, &no_stop, &no_keep).await.unwrap();
    let tx: Transaction = encode::deserialize_hex(params_of(&ecalls, "sendrawtransaction")[0][0].as_str().unwrap()).unwrap();
    // The recorded coin (not the node's figures), the fee 20,000 + 190 + 1 (BIP125), the change what's left.
    assert_eq!(tx.input[0].previous_output.txid.to_string(), h("0f"));
    assert_eq!(tx.output[1].value.to_sat(), 100_000 - 20_191);
    assert_eq!((b.rounds[0].outcome.as_str(), b.rounds[0].freed), ("replaced", true));
    assert_eq!((b.rounds[1].outcome.as_str(), b.rounds[1].fee), ("live", 20_191));
    // One coin: the two count once, at the larger fee.
    assert_eq!(b.spent_today(1_000_000), 20_191);
}

/// No answer from the FreeBank node is one try per new eCash tip, not per 10-second pass: a FreeBank node restarting for
/// a minute while a won round settles doesn't make it "failed".
#[tokio::test]
async fn no_answer_from_the_freebank_node_counts_once_a_tip() {
    let (_, bids) = keys(Chain::Regtest);
    let (fb, _) = stub::serve(|_, _| Err((-28, "Loading block index...".into())));
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "live")], ..Bmm::default() };
    for (n, tip) in ["0b", "0c", "0d", "0e", "1e"].iter().enumerate() {
        let t = h(tip);
        let (e, _) = stub::serve_paths(move |_, m, _| match m {
            "getbestblockhash" => Ok(json!(t)),
            "gettransaction" => Ok(json!({"confirmations": 0, "details": [{"abandoned": false}]})),
            "getmempoolentry" => Ok(json!({"vsize": 190})),
            _ => Err((-32601, "Method not found".into())),
        });
        let bw = Bids { name: "bw", key: &bids };
        for pass in 0..8 {
            bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_600 + pass, &no_stop, &no_keep).await.unwrap();
        }
        assert_eq!(b.rounds[0].tries, n as u32 + 1, "after tip {}", n + 1);
        assert_eq!(b.rounds[0].outcome, if n < 4 { "live" } else { "failed" }, "after tip {}", n + 1);
    }
}

/// A round's bid that confirmed keeps its block until the FreeBank node answers connect_block, as the node asks; it
/// goes when the node answers, or once the FreeBank chain has a block at its height.
#[tokio::test]
async fn a_confirmed_bids_block_is_kept_until_the_freebank_node_answers() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let (_, bids) = keys(Chain::Regtest);
    let (e, _) = stub::serve_paths(|_, m, _| match m {
        "getbestblockhash" => Ok(json!(h("0c"))),
        "gettransaction" => Ok(json!({"confirmations": 1, "blockhash": h("0b")})),
        _ => Err((-32601, "Method not found".into())),
    });
    let height = std::sync::Arc::new(AtomicU64::new(8));
    let hh = height.clone();
    let (fb, _) = stub::serve(move |m, _| match m {
        "connect_block" => Err((-1, "busy".into())),
        "getblockcount" => Ok(json!(hh.load(Ordering::SeqCst))),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "failed")], ..Bmm::default() };
    let bw = Bids { name: "bw", key: &bids };
    bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_600, &no_stop, &no_keep).await.unwrap();
    let r = &b.rounds[0];
    assert_eq!((r.outcome.as_str(), r.paid, r.freed, r.block.is_null()), ("failed", true, false, false));
    // The FreeBank chain has a block at its height now: nothing more to connect.
    height.store(9, Ordering::SeqCst);
    bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_610, &no_stop, &no_keep).await.unwrap();
    let r = &b.rounds[0];
    assert_eq!((r.outcome.as_str(), r.paid, r.freed, r.block.is_null()), ("failed", true, true, true));
    // An answer, even "no", settles it at once.
    let (fb, _) = stub::serve(|m, _| match m {
        "connect_block" => Ok(json!(false)),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "lost")], ..Bmm::default() };
    bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_600, &no_stop, &no_keep).await.unwrap();
    let r = &b.rounds[0];
    assert_eq!((r.outcome.as_str(), r.paid, r.freed, r.block.is_null()), ("lost", true, true, true));
}

/// Only the wallet's own "not a wallet transaction" frees a decided round; no answer leaves its bid watched (to be
/// replaced or abandoned), so its coin isn't stranded.
#[tokio::test]
async fn only_the_wallet_not_knowing_a_bid_frees_its_round() {
    let (_, bids) = keys(Chain::Regtest);
    let (fb, _) = stub::serve(|_, _| Err((-32601, "Method not found".into())));
    let bw = Bids { name: "bw", key: &bids };
    let mut b = Bmm { on: false, rounds: vec![round(&h("0a"), "lost")], ..Bmm::default() };
    for (code, freed) in [(-28i64, false), (-18, false), (-1, false), (-5, true)] {
        let (e, _) = stub::serve_paths(move |_, m, _| match m {
            "getbestblockhash" => Ok(json!(h("0b"))),
            "gettransaction" => Err((code, "no".into())),
            _ => Err((-32601, "Method not found".into())),
        });
        bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_600, &no_stop, &no_keep).await.unwrap();
        assert_eq!(b.rounds[0].freed, freed, "gettransaction {code}");
    }
}

/// A replacement the eCash node refuses leaves the old bid watched: it still holds its coin, to be replaced or abandoned
/// later. The two rounds spend one coin and count once.
#[tokio::test]
async fn a_refused_replacement_leaves_the_old_bid_watched() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0b");
    let p = bids.public.clone();
    let change = p.address(1, 4).unwrap();
    let change_desc = format!("wpkh([{}/84h/1h/1h/1/4]{})#x", p.fingerprint, p.pubkey(1, 4).unwrap());
    let t = tip.clone();
    let (e, _) = stub::serve_paths(move |_, m, a| match m {
        "getbestblockhash" => Ok(json!(t)),
        "gettransaction" => Ok(json!({"confirmations": 0, "details": []})),
        "getmempoolentry" => Ok(json!({"fees": {"base": 0.0002}, "vsize": 190})),
        "getrawchangeaddress" => Ok(json!(change)),
        "getaddressinfo" if a[0] == change => Ok(json!({"desc": change_desc})),
        "sendrawtransaction" => Err((-26, "insufficient fee".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, _) = freebank_template(tip.clone());
    let mut lost = round(&h("09"), "lost");
    lost.fee = 20_000;
    let mut b = Bmm { on: true, bid: 20_000, rounds: vec![lost], ..Bmm::default() };
    let err = bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_000, &no_stop, &no_keep).await.unwrap_err();
    assert!(err.contains("insufficient fee"), "{err}");
    assert_eq!((b.rounds[0].outcome.as_str(), b.rounds[0].freed), ("lost", false));
    assert_eq!((b.rounds[1].outcome.as_str(), b.rounds[1].fee), ("live", 20_191));
    assert_eq!(b.spent_today(1_000_000), 20_191);
}

/// A record of bids that can't be read is never taken for a fresh one: nothing bids, and the settings aren't saved over
/// it (the day's cap would start again). No record yet is the defaults.
#[tokio::test]
async fn an_unreadable_record_of_bids_is_never_replaced() {
    let d = std::env::temp_dir().join(format!("fb-bmm-unreadable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    assert_eq!(bmm::load(&d).unwrap(), Bmm::default());
    std::fs::create_dir_all(d.join("wallet")).unwrap();
    std::fs::write(bmm::path(&d), b"{\"on\": true, \"rounds\": [{\"main_tip\"").unwrap();
    let err = bmm::load(&d).unwrap_err();
    assert!(err.starts_with("FreeBank can't read its record of bids ("), "{err}");
    assert!(err.ends_with(". It won't bid, or change the bidding settings, until it can."), "{err}");
    let runner = bmm::Runner::new();
    assert!(runner.get(&d).await.is_err());
    assert!(runner.set(&d, true, 10_000, 500_000).await.is_err());
    assert_eq!(std::fs::read(bmm::path(&d)).unwrap(), b"{\"on\": true, \"rounds\": [{\"main_tip\"");
    // Put right, it is read.
    bmm::save(&d, &Bmm { daily_cap: 7, ..Bmm::default() }).unwrap();
    assert_eq!(runner.get(&d).await.unwrap().daily_cap, 7);
    let _ = std::fs::remove_dir_all(&d);
}

/// A round still open for the template's height (its block not connected, so the node offers the height again) gets no
/// second bid: one of the two would be paid for nothing.
#[tokio::test]
async fn no_second_bid_for_a_height_still_being_decided() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0b");
    let (e, ecalls) = ecash_for_bid(tip.clone(), &bids);
    let (fb, _) = stub::serve(move |m, _| match m {
        "get_bmm_inclusions" => Ok(json!([h("0a")])),
        "connect_block" => Err((-1, "busy".into())),
        "get_block_template" => Ok(json!({"critical_hash": h("cd"), "block": {"prev_main_hash": tip, "height": 9, "hex": "00"}})),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut b = Bmm { on: true, rounds: vec![round(&h("0a"), "live")], ..Bmm::default() };
    let did = bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    assert_eq!(did, Did::Waiting("Waiting for the bid on block 9 to be decided.".into()));
    assert!(params_of(&ecalls, "sendrawtransaction").is_empty());
    assert_eq!(b.rounds.len(), 1);
}

/// A one-coin bidding wallet whose coin is in a lost bid too dear to replace at this bid is told so, and what frees it.
#[tokio::test]
async fn a_coin_held_by_a_lost_bid_too_dear_to_replace_is_explained() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0b");
    let t = tip.clone();
    let (e, ecalls) = stub::serve_paths(move |_, m, _| match m {
        "getbestblockhash" => Ok(json!(t)),
        "gettransaction" => Ok(json!({"confirmations": 0, "details": []})),
        "getmempoolentry" => Ok(json!({"vsize": 190})),
        "listunspent" => Ok(json!([])),
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, _) = freebank_template(tip.clone());
    let mut lost = round(&h("09"), "lost");
    lost.height = 8;
    lost.fee = 19_900;
    let mut b = Bmm { on: true, bid: 10_000, rounds: vec![lost], ..Bmm::default() };
    let did = bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    assert_eq!(did, Did::Waiting(bmm::STALE_HOLDS.into()));
    assert!(bmm::STALE_HOLDS.starts_with("Your last bid still holds the bidding wallet's coin, and replacing it would cost more than twice your bid."));
    assert!(params_of(&ecalls, "sendrawtransaction").is_empty());
}

/// "A higher bid replaces it" only when one would: a lost bid whose coin can't pay a replacement (too small for its fee
/// and the change) leaves the line asking for a confirmed coin, which is what frees the bidding then.
#[tokio::test]
async fn a_coin_too_small_to_replace_its_lost_bid_asks_for_a_coin() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0b");
    let bw = Bids { name: "bw", key: &bids };
    // (the lost bid's fee, its coin): the replacement's fee (+191) is under twice the bid, but the coin can't keep its
    // change; then it is over twice the bid, and the coin can't pay even that.
    for (fee, value) in [(10_382u64, 11_500u64), (19_900, 20_500)] {
        let t = tip.clone();
        let (e, ecalls) = stub::serve_paths(move |_, m, _| match m {
            "getbestblockhash" => Ok(json!(t)),
            "gettransaction" => Ok(json!({"confirmations": 0, "details": []})),
            "getmempoolentry" => Ok(json!({"vsize": 190})),
            "listunspent" => Ok(json!([])),
            _ => Err((-32601, "Method not found".into())),
        });
        let (fb, _) = freebank_template(tip.clone());
        let mut lost = round(&h("09"), "lost");
        lost.height = 8;
        lost.fee = fee;
        lost.coin.as_mut().unwrap().value = value;
        let mut b = Bmm { on: true, bid: 10_000, rounds: vec![lost], ..Bmm::default() };
        let did = bmm::tick(&mut b, &conn_for(&e), &fb, &bw, 1_000_600, &no_stop, &no_keep).await.unwrap();
        assert_eq!(did, Did::Waiting("The bidding wallet needs a confirmed coin of at least 0.00011000 ECX.".into()), "fee {fee}, coin {value}");
        assert!(params_of(&ecalls, "sendrawtransaction").is_empty());
    }
}

/// A paid round whose block the FreeBank node keeps erring on holds back a second bid for its height, for 18 new eCash
/// tips, then bidding goes on: this may be the only bidder, and one block the node never takes mustn't stop it for good.
#[tokio::test]
async fn a_paid_block_still_to_connect_holds_its_height_for_a_while() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = std::sync::Arc::new(std::sync::Mutex::new(h("10")));
    let p = bids.public.clone();
    let coin = json!({"txid": h("02"), "vout": 1, "amount": 0.001,
                      "desc": format!("wpkh([{}/84h/1h/1h/0/2]{})#x", p.fingerprint, p.pubkey(0, 2).unwrap()),
                      "scriptPubKey": p.script(0, 2).unwrap().to_hex_string()});
    let change = p.address(1, 4).unwrap();
    let change_desc = format!("wpkh([{}/84h/1h/1h/1/4]{})#x", p.fingerprint, p.pubkey(1, 4).unwrap());
    let t = tip.clone();
    let (e, ecalls) = stub::serve_paths(move |_, m, a| match m {
        "getbestblockhash" => Ok(json!(*t.lock().unwrap())),
        // The round's bid is in a block: paid.
        "gettransaction" => Ok(json!({"confirmations": 3, "blockhash": h("0b")})),
        "listunspent" => Ok(json!([coin])),
        "getrawchangeaddress" => Ok(json!(change)),
        "getaddressinfo" if a[0] == change => Ok(json!({"desc": change_desc})),
        "sendrawtransaction" => {
            let tx: Transaction = encode::deserialize_hex(a[0].as_str().unwrap()).unwrap();
            Ok(json!(tx.compute_txid().to_string()))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    // The FreeBank node errs on connect_block, has no block 9 yet, and offers block 9 on each new tip.
    let t = tip.clone();
    let (fb, _) = stub::serve(move |m, _| match m {
        "connect_block" => Err((-40, "Block not connected; try again".into())),
        "getblockcount" => Ok(json!(8)),
        "get_block_template" => Ok(json!({"critical_hash": h("cd"), "block": {"prev_main_hash": *t.lock().unwrap(), "height": 9, "hex": "00"}})),
        _ => Err((-32601, "Method not found".into())),
    });
    let mut failed = round(&h("0a"), "failed");
    failed.paid = true;
    let mut b = Bmm { on: true, rounds: vec![failed], ..Bmm::default() };
    let conn = conn_for(&e);
    let bw = Bids { name: "bw", key: &bids };
    let waiting = Did::Waiting("Waiting for the bid on block 9 to be decided.".into());
    for n in 1..=18u32 {
        *tip.lock().unwrap() = format!("{:064x}", 0x100 + n);
        assert_eq!(bmm::tick(&mut b, &conn, &fb, &bw, 1_000_600, &no_stop, &no_keep).await.unwrap(), waiting, "tip {n}");
        // The same tip again counts once.
        assert_eq!(bmm::tick(&mut b, &conn, &fb, &bw, 1_000_610, &no_stop, &no_keep).await.unwrap(), waiting, "tip {n} again");
        assert_eq!(b.rounds[0].waits, n);
        assert!(!b.rounds[0].freed && !b.rounds[0].block.is_null(), "its block still kept for connect_block");
    }
    assert!(params_of(&ecalls, "sendrawtransaction").is_empty());
    *tip.lock().unwrap() = format!("{:064x}", 0x200);
    let did = bmm::tick(&mut b, &conn, &fb, &bw, 1_000_620, &no_stop, &no_keep).await.unwrap();
    assert!(matches!(did, Did::Bid { height: 9, .. }), "{did:?}");
    assert_eq!(params_of(&ecalls, "sendrawtransaction").len(), 1);
    // A bid not paid (still in the mempool, or gone) never holds the height: see the replacement tests.
}

/// The eCash files are written as the seed file is: nothing left beside them, owner-only.
#[test]
fn the_ecash_files_leave_nothing_beside_them() {
    let d = std::env::temp_dir().join(format!("fb-ecash-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    bmm::save(&d, &Bmm::default()).unwrap();
    bmm::save(&d, &Bmm { bid: 5, ..Bmm::default() }).unwrap();
    let names: Vec<String> = std::fs::read_dir(d.join("wallet")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["bmm.json"]);
    assert_eq!(bmm::load(&d).unwrap().bid, 5);
    let _ = std::fs::remove_dir_all(&d);
}

/// A replacement bid's coin counts once against the cap, at the larger fee: with a cap of a bid and a half, a lost bid
/// still held by the eCash node is replaced, not left for a day.
#[tokio::test]
async fn a_replacement_counts_its_coin_once_against_the_cap() {
    let (_, bids) = keys(Chain::Regtest);
    let tip = h("0b");
    let p = bids.public.clone();
    let change = p.address(1, 4).unwrap();
    let change_desc = format!("wpkh([{}/84h/1h/1h/1/4]{})#x", p.fingerprint, p.pubkey(1, 4).unwrap());
    let t = tip.clone();
    let (e, ecalls) = stub::serve_paths(move |_, m, a| match m {
        "getbestblockhash" => Ok(json!(t)),
        "gettransaction" => Ok(json!({"confirmations": 0, "details": []})),
        "getmempoolentry" => Ok(json!({"vsize": 190})),
        "getrawchangeaddress" => Ok(json!(change)),
        "getaddressinfo" if a[0] == change => Ok(json!({"desc": change_desc})),
        "sendrawtransaction" => {
            let tx: Transaction = encode::deserialize_hex(a[0].as_str().unwrap()).unwrap();
            Ok(json!(tx.compute_txid().to_string()))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    let (fb, _) = freebank_template(tip.clone());
    let mut lost = round(&h("09"), "lost");
    lost.height = 8;
    let mut b = Bmm { on: true, bid: 10_000, daily_cap: 15_000, rounds: vec![lost], ..Bmm::default() };
    let did = bmm::tick(&mut b, &conn_for(&e), &fb, &Bids { name: "bw", key: &bids }, 1_000_600, &no_stop, &no_keep).await.unwrap();
    assert!(matches!(did, Did::Bid { .. }), "{did:?}");
    assert_eq!(params_of(&ecalls, "sendrawtransaction").len(), 1);
    assert_eq!((b.rounds[0].outcome.as_str(), b.rounds[1].fee), ("replaced", 10_191));
    assert_eq!(b.spent_today(1_000_600), 10_191);
}

// ---- Real nodes (ignored) ----

/// Against a real eCash node on regtest (FB_ECASH_RPC=host:port, FB_ECASH_DIR=the folder with its .cookie): set up both
/// watch-only wallets, mine to the main one, move eCash into the bidding wallet (signed here) and back (signed with the
/// bidding key), and the node takes both. FB_ECASH_NETWORK=easynet (or mainnet) stamps as that network does, for its
/// node's build; run this test alone then, since the network is set once per process.
#[tokio::test]
#[ignore]
async fn ecash_real_node() {
    let (Ok(at), Ok(dir)) = (std::env::var("FB_ECASH_RPC"), std::env::var("FB_ECASH_DIR")) else {
        panic!("set FB_ECASH_RPC and FB_ECASH_DIR");
    };
    if let Ok(id) = std::env::var("FB_ECASH_NETWORK") {
        crate::network::set(crate::network::by_id(&id).expect("FB_ECASH_NETWORK: beta, easynet or mainnet"));
    }
    let s = crate::node::Settings { rest: at, l1_datadir: Some(dir), ..Default::default() };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let conn = super::conn::connect(&http, &s, None).await.unwrap();
    assert_eq!(conn.chain, Chain::Regtest);
    let (main, bids) = keys(Chain::Regtest);
    let fp = main.public.fingerprint.to_string();
    let (mname, bname) = wallet::names(&fp);
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    wallet::create(&conn, &bname, &bids.public).await.unwrap();
    // Again: watch-only and the account's, so used as they are.
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    let info = conn.wallet(&mname).call_typed("getwalletinfo", vec![]).await.unwrap();
    assert_eq!(info["private_keys_enabled"], json!(false), "{info}");

    let mine_to = |a: String, n: u64| {
        let node = conn.node();
        async move { node.call_typed("generatetoaddress", vec![json!(n), json!(a)]).await.unwrap() }
    };
    let main_addr = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    mine_to(main_addr.clone(), 101).await;
    assert!(wallet::balance(&conn, &mname).await.unwrap().trusted >= 50 * 100_000_000);

    let to = wallet::new_address(&conn, &bname, &bids.public).await.unwrap();
    let q = wallet::quote(&conn, &mname, &to, Some(100_000_000)).await.unwrap();
    // Core's walletcreatefundedpsbt gives each coin's parent transaction (re-review M-A needs it).
    {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let p = Psbt::deserialize(&STANDARD.decode(&q.psbt).unwrap()).unwrap();
        assert!(p.inputs.iter().all(|i| i.non_witness_utxo.is_some()), "non_witness_utxo on every input");
    }
    let txid = wallet::sign_and_send(&conn, &q, &main, None).await.unwrap();
    let tx = conn.node().call_typed("getrawtransaction", vec![json!(txid), json!(true)]).await.unwrap();
    assert_eq!(tx["locktime"], json!(crate::network::current().replay_locktime));
    mine_to(main_addr.clone(), 1).await;
    assert_eq!(wallet::balance(&conn, &bname).await.unwrap().trusted, 100_000_000);

    let back = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let q = wallet::quote_from(&conn, &bname, &back, None, true).await.unwrap();
    assert_eq!(q.sats + q.fee, 100_000_000);
    wallet::sign_and_send(&conn, &q, &bids, None).await.unwrap();
    mine_to(main_addr, 1).await;
    assert_eq!(wallet::balance(&conn, &bname).await.unwrap().trusted, 0);
    let r = wallet::Record {
        key_id: "k".into(),
        chain: "regtest".into(),
        fingerprint: fp,
        main_name: mname,
        bids_name: bname,
        main_xpub: main.public.to_record().0,
        bids_xpub: bids.public.to_record().0,
    };
    let h = wallet::history(&conn, &r).await.unwrap();
    assert!(h.iter().any(|t| t.wallet == "bids" && t.category == "receive" && t.sats == 100_000_000), "{h:?}");
}

/// Bidding end to end on freebankd's standing stack with a second node as rival (FB_BMM_L1, FB_BMM_FB, FB_BMM_RIVAL,
/// FB_BMM_ENFORCER, FB_GRPCURL; the stack's test login t/t): won; lost to the rival, replaced; a later bid won.
#[tokio::test]
#[ignore]
async fn bmm_real_stack() {
    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let (l1, fb_at, rival_at, enf, grpcurl) =
        (get("FB_BMM_L1"), get("FB_BMM_FB"), get("FB_BMM_RIVAL"), get("FB_BMM_ENFORCER"), get("FB_GRPCURL"));
    let dir = std::env::temp_dir().join(format!("fb-bmm-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bitcoin.conf"), "rpcuser=t\nrpcpassword=t\n").unwrap();
    let s = crate::node::Settings { rest: l1, l1_datadir: Some(dir.to_string_lossy().into_owned()), ..Default::default() };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let conn = super::conn::connect(&http, &s, None).await.unwrap();
    let r = Root::from_words(&[9u8; 32], Chain::Regtest).unwrap();
    let (main, bids) = (r.account(Chain::Regtest, Account::Main).unwrap(), r.account(Chain::Regtest, Account::Bids).unwrap());
    let (mname, bname) = wallet::names(&r.fingerprint().to_string());
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    wallet::create(&conn, &bname, &bids.public).await.unwrap();
    let mut fb = crate::rpc::FreeBankClient::with_http(http.clone()).with_timeout(std::time::Duration::from_secs(200));
    fb.configure(&format!("http://{}", fb_at), "t", "t");
    let mut rival = crate::rpc::FreeBankClient::with_http(http.clone());
    rival.configure(&format!("http://{}", rival_at), "t", "t");
    let l1_mine = |n: u64, to: String| {
        let (enf, grpcurl) = (enf.clone(), grpcurl.clone());
        async move {
            let out = std::process::Command::new(&grpcurl)
                .args(["-plaintext", "-d", &format!("{{\"blocks\":{},\"address\":\"{}\"}}", n, to), &enf])
                .arg("cusf.mainchain.v1.MiningService/GenerateToAddress")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    };
    let fb_height = || {
        let fb = &fb;
        async move { fb.call_typed("getblockcount", vec![]).await.unwrap().as_u64().unwrap() }
    };
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let bw = Bids { name: &bname, key: &bids };

    // Ten mature coins in the bidding wallet.
    let bids_addr = wallet::new_address(&conn, &bname, &bids.public).await.unwrap();
    let main_addr = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    l1_mine(110, bids_addr).await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let h0 = fb_height().await;
    let mut b = Bmm { on: true, bid: 20_000, daily_cap: 1_000_000, ..Bmm::default() };

    // Round 1: the bid goes out (signed here) and the eCash node takes it; a block carries it; won.
    let mut did = Did::Nothing;
    for _ in 0..20 {
        did = bmm::tick(&mut b, &conn, &fb, &bw, now(), &no_stop, &no_keep).await.unwrap();
        if matches!(did, Did::Bid { .. }) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    let Did::Bid { txid, .. } = did.clone() else { panic!("no bid: {did:?}") };
    let pooled = conn.node().call_typed("getmempoolentry", vec![json!(txid)]).await.unwrap();
    assert_eq!(pooled["fees"]["base"], json!(0.0002), "the whole bid is the fee");
    l1_mine(1, main_addr.clone()).await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    for _ in 0..20 {
        bmm::tick(&mut b, &conn, &fb, &bw, now(), &no_stop, &no_keep).await.unwrap();
        if b.rounds[0].outcome != "live" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    assert_eq!(b.rounds[0].outcome, "won", "{:?}", b.rounds[0]);
    assert_eq!(fb_height().await, h0 + 1);

    // Round 2 against a rival's 0.001 bid for its own block: ours isn't included. It stays live ("not yet") for three
    // tips; the rival connects its block meanwhile. Then it's lost, a later bid replaces it, and that one wins.
    let r2 = b.rounds.iter().position(|r| r.outcome == "live").expect("a second bid on the new tip");
    let rb = rival.call_typed("refreshbmm", vec![json!(0.001)]).await.unwrap();
    assert_ne!(rb["txid"].as_str().unwrap_or(""), "", "the rival bid: {rb}");
    l1_mine(1, main_addr.clone()).await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let _ = rival.call_typed("refreshbmm", vec![json!(0.001), json!(false)]).await;
    for _ in 0..20 {
        if fb_height().await == h0 + 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    for _ in 0..16 {
        bmm::tick(&mut b, &conn, &fb, &bw, now(), &no_stop, &no_keep).await.unwrap();
        if b.rounds[r2].outcome == "replaced" && b.rounds.iter().filter(|r| r.outcome == "won").count() >= 2 {
            break;
        }
        // Each pass with a live bid gets a block, so tips move on.
        if b.rounds.last().is_some_and(|r| r.outcome == "live") {
            l1_mine(1, main_addr.clone()).await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }
    eprintln!("rounds: {:?}", b.rounds.iter().map(|r| (r.height, r.outcome.clone(), r.paid, r.freed)).collect::<Vec<_>>());
    assert!(matches!(b.rounds[r2].outcome.as_str(), "replaced" | "lost"), "{:?}", b.rounds[r2]);
    assert!(b.rounds.iter().filter(|r| r.outcome == "won").count() >= 2, "a later bid won too");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Deposit at par end to end on freebankd's standing stack (FB_IO_L1, FB_IO_FB, FB_IO_ENFORCER, FB_GRPCURL,
/// FB_IO_BMM: a command that makes one FreeBank block; the stack's test login t/t; scripts/inout-real-chain.sh sets it
/// up): the app's main eCash wallet funded, a deposit built and signed here, the treasury grown by it, FreeBank credits
/// the address; then a second deposit on the new treasury output.
#[tokio::test]
#[ignore]
async fn deposit_real_stack() {
    use super::deposit;
    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let (l1, fb_at, enf, grpcurl, bmm) = (get("FB_IO_L1"), get("FB_IO_FB"), get("FB_IO_ENFORCER"), get("FB_GRPCURL"), get("FB_IO_BMM"));
    let dir = std::env::temp_dir().join(format!("fb-deposit-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bitcoin.conf"), "rpcuser=t\nrpcpassword=t\n").unwrap();
    let s = crate::node::Settings { rest: l1, l1_datadir: Some(dir.to_string_lossy().into_owned()), ..Default::default() };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let conn = super::conn::connect(&http, &s, None).await.unwrap();
    let r = Root::from_words(&[7u8; 32], Chain::Regtest).unwrap();
    let main = r.account(Chain::Regtest, Account::Main).unwrap();
    let (mname, _) = wallet::names(&r.fingerprint().to_string());
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    let mut fb = crate::rpc::FreeBankClient::with_http(http.clone()).with_timeout(std::time::Duration::from_secs(200));
    fb.configure(&format!("http://{}", fb_at), "t", "t");
    let l1_mine = |n: u64, to: String| {
        let (enf, grpcurl) = (enf.clone(), grpcurl.clone());
        async move {
            let out = std::process::Command::new(&grpcurl)
                .args(["-plaintext", "-d", &format!("{{\"blocks\":{},\"address\":\"{}\"}}", n, to), &enf])
                .arg("cusf.mainchain.v1.MiningService/GenerateToAddress")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    };
    let fb_block = || {
        let out = std::process::Command::new(&bmm).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    };
    let credited = |addr: String, sats: u64| {
        let fb = &fb;
        async move { deposit::credited_in(&fb.call_typed("listtransactions", vec![json!("*"), json!(1000)]).await.unwrap(), &addr, sats) }
    };

    // Coins for the main wallet: mined to it, then matured.
    let to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    l1_mine(101, to).await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let coins = deposit::coins(&conn, &mname, &main.public).await.unwrap();
    assert!(!coins.is_empty(), "the mined coins are the wallet's");

    for (round, sats) in [(1, 150_000_000u64), (2, 25_000_000)] {
        let ctip = deposit::treasury(&http, &enf, &conn).await.unwrap();
        let answer = fb.call_typed("getdepositaddress", vec![]).await.unwrap();
        let address = deposit::plain_deposit_address(answer.as_str().unwrap()).unwrap();
        let coins = deposit::coins(&conn, &mname, &main.public).await.unwrap();
        let (change_addr, _) = wallet::change_address(&conn, &mname, &main.public).await.unwrap();
        let change = conn.script_of(&change_addr).unwrap();
        let built = deposit::build(&ctip, &address, sats, &coins, 2, &change).unwrap();
        let txid = built.tx.compute_txid().to_string();
        let hex = sign::sign(built.tx.clone(), &built.spends, &main).unwrap();
        let ceiling = sign::max_fee_rate(&hex, built.fee).unwrap();
        let sent = conn.node().call_typed("sendrawtransaction", vec![json!(hex), json!(ceiling)]).await;
        assert_eq!(sent.unwrap().as_str(), Some(txid.as_str()), "round {round}: the eCash node took the deposit");
        // While it waits, the treasury output is spent in the mempool: no second deposit on it.
        let busy = deposit::treasury(&http, &enf, &conn).await.unwrap_err();
        assert!(busy.contains("already waiting"), "{busy}");
        // FreeBank blocks until it is credited.
        let mut done = false;
        for _ in 0..8 {
            fb_block();
            done = credited(address.clone(), sats).await;
            if done {
                break;
            }
        }
        assert!(done, "round {round}: FreeBank credited the deposit at par, less its fee");
        let after = deposit::treasury(&http, &enf, &conn).await.unwrap();
        assert_eq!(after.value, ctip.value + sats, "round {round}: the treasury grew by the deposit");
        assert_eq!(after.outpoint.txid.to_string(), txid);
        eprintln!("round {round}: {} ECX deposited, fee {} sats, treasury now {}", super::to_coins(sats), built.fee, after.value);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Withdraw at par on freebankd's standing stack (as deposit_real_stack): to a fresh address of the app's eCash wallet,
/// with createwithdrawal's arguments as the app gives them; it waits for a bundle ("Unspent"); cancelled, it is
/// refunded in the next FreeBank blocks.
#[tokio::test]
#[ignore]
async fn withdraw_real_stack() {
    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let (l1, fb_at, bmm) = (get("FB_IO_L1"), get("FB_IO_FB"), get("FB_IO_BMM"));
    let dir = std::env::temp_dir().join(format!("fb-withdraw-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bitcoin.conf"), "rpcuser=t\nrpcpassword=t\n").unwrap();
    let s = crate::node::Settings { rest: l1, l1_datadir: Some(dir.to_string_lossy().into_owned()), ..Default::default() };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let conn = super::conn::connect(&http, &s, None).await.unwrap();
    let r = Root::from_words(&[8u8; 32], Chain::Regtest).unwrap();
    let main = r.account(Chain::Regtest, Account::Main).unwrap();
    let (mname, _) = wallet::names(&r.fingerprint().to_string());
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    let mut fb = crate::rpc::FreeBankClient::with_http(http.clone()).with_timeout(std::time::Duration::from_secs(200));
    fb.configure(&format!("http://{}", fb_at), "t", "t");
    let fb_block = || {
        let out = std::process::Command::new(&bmm).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    };
    let status = |id: String| {
        let fb = &fb;
        async move { fb.call_typed("getwithdrawal", vec![json!(id)]).await.unwrap()["status"].as_str().unwrap().to_string() }
    };

    let to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let refund = fb.call_typed("getnewaddress", vec![json!(""), json!("legacy")]).await.unwrap().as_str().unwrap().to_string();
    let v = fb.call_typed("createwithdrawal", crate::withdraw::create_args(&to, &refund, 50_000_000, crate::withdraw::FREEBANK_FEE, 10_000)).await.unwrap();
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(v["destination"].as_str(), Some(to.as_str()), "freebankd takes the eCash wallet's bech32 address as it is");
    fb_block();
    assert_eq!(status(id.clone()).await, "Unspent");
    assert_eq!(crate::withdraw::state_of(Some("Unspent"), None, None), "waiting");
    let mine = fb.call_typed("listmywithdrawals", vec![]).await.unwrap();
    assert!(mine.as_array().unwrap().iter().any(|x| x["id"].as_str() == Some(id.as_str())));
    // What left the wallet: the amount and the eCash fee, plus the FreeBank fee.
    let t = fb.call_typed("gettransaction", vec![v["txid"].clone()]).await.unwrap();
    assert_eq!(super::sats_of(&json!(-t["amount"].as_f64().unwrap())).unwrap(), 50_010_000, "{t}");
    assert_eq!(super::sats_of(&json!(-t["fee"].as_f64().unwrap())).unwrap(), crate::withdraw::FREEBANK_FEE, "{t}");

    // Cancelled while it waits: refunded.
    fb.call_typed("createwithdrawalrefundrequest", vec![json!(id)]).await.unwrap();
    let mut refunded = false;
    for _ in 0..6 {
        fb_block();
        if status(id.clone()).await == "Spent" {
            refunded = true;
            break;
        }
    }
    assert!(refunded, "the cancel took");
    assert_eq!(crate::withdraw::state_of(Some("Spent"), Some(true), None), "refunded");
    // The refund: a coinbase output to the refund address, of the amount and the eCash fee.
    let list = fb.call_typed("listtransactions", vec![json!("*"), json!(1000)]).await.unwrap();
    assert!(super::deposit::credited_in(&list, &refund, 50_010_000), "the amount and the eCash fee came back");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The money changer end to end (scripts/changer-real-chain.sh: the stack, then the changer bot with wallets of its
/// own; FB_CHANGER_URL, FB_CHANGER_KEY besides deposit_real_stack's): sell 1 sECX for ECX, buy sECX with 0.5 ECX, and
/// a pay-in after the quote expired refunded. Every quote checked as the app checks it.
#[tokio::test]
#[ignore]
async fn changer_real_stack() {
    use crate::changer::{check, Asked, Quote};
    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let (l1, fb_at, enf, grpcurl, bmm) = (get("FB_IO_L1"), get("FB_IO_FB"), get("FB_IO_ENFORCER"), get("FB_GRPCURL"), get("FB_IO_BMM"));
    let (url, key) = (get("FB_CHANGER_URL"), get("FB_CHANGER_KEY"));
    let dir = std::env::temp_dir().join(format!("fb-changer-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bitcoin.conf"), "rpcuser=t\nrpcpassword=t\n").unwrap();
    let s = crate::node::Settings { rest: l1, l1_datadir: Some(dir.to_string_lossy().into_owned()), ..Default::default() };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let conn = super::conn::connect(&http, &s, None).await.unwrap();
    let r = Root::from_words(&[6u8; 32], Chain::Regtest).unwrap();
    let main = r.account(Chain::Regtest, Account::Main).unwrap();
    let (mname, _) = wallet::names(&r.fingerprint().to_string());
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    // The user's FreeBank wallet: the stack's first node (the changer has the second).
    let mut fb = crate::rpc::FreeBankClient::with_http(http.clone()).with_timeout(std::time::Duration::from_secs(200));
    fb.configure(&format!("http://{}", fb_at), "t", "t");
    let l1_mine = |n: u64, to: String| {
        let (enf, grpcurl) = (enf.clone(), grpcurl.clone());
        async move {
            let out = std::process::Command::new(&grpcurl)
                .args(["-plaintext", "-d", &format!("{{\"blocks\":{},\"address\":\"{}\"}}", n, to), &enf])
                .arg("cusf.mainchain.v1.MiningService/GenerateToAddress")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    };
    let fb_block = || {
        let out = std::process::Command::new(&bmm).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    };
    let fb_call = |m: &'static str, p: Vec<Value>| {
        let fb = &fb;
        async move { fb.call_typed(m, p).await.unwrap() }
    };
    let ask = |side: &'static str, amount: u64, payout_to: String, refund_to: String| {
        let (http, url) = (http.clone(), url.clone());
        async move {
            let v: Value = http
                .post(format!("{url}/v1/quote"))
                .json(&json!({"side": side, "amount": amount, "payout_to": payout_to, "refund_to": refund_to}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            serde_json::from_value::<Quote>(v.clone()).unwrap_or_else(|_| panic!("a quote: {v}"))
        }
    };
    let order_state = |id: String| {
        let (http, url) = (http.clone(), url.clone());
        async move { http.get(format!("{url}/v1/order/{id}")).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let genesis = fb_call("getblockhash", vec![json!(0)]).await.as_str().unwrap().to_string();

    // eCash for the app's wallet. 101 eCash blocks with no FreeBank block look like a BMM stall to the changer (it
    // stops quoting): a FreeBank block after them, and a pass of the changer's, as on a live chain.
    let to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    l1_mine(101, to).await;
    fb_block();
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;

    // OUT: sell 1 sECX for ECX.
    let payout_to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let refund_to = fb_call("getnewaddress", vec![json!(""), json!("legacy")]).await.as_str().unwrap().to_string();
    let q = ask("out", 100_000_000, payout_to.clone(), refund_to.clone()).await;
    let height = fb_call("getblockcount", vec![]).await.as_u64().unwrap();
    check(&q, &key, &Asked { side: "out", house: None, amount: 100_000_000, payout_to: &payout_to, refund_to: &refund_to, genesis: &genesis, height })
        .unwrap();
    assert_eq!(q.discount_bps, 100, "the beta default: 1% out");
    let v = fb_call("validateaddress", vec![json!(q.pay_in)]).await;
    assert!(v["isvalid"].as_bool().unwrap() && !v["ismine"].as_bool().unwrap_or(false));
    fb_call("sendtoaddress", vec![json!(q.pay_in), json!(super::to_coins(q.amount)), json!(format!("fb-changer {}", q.id))]).await;
    let mut paid = Value::Null;
    for _ in 0..15 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        paid = order_state(q.id.clone()).await;
        if paid["state"] == "paid" {
            break;
        }
    }
    assert_eq!(paid["state"], "paid", "the changer paid out: {paid}");
    l1_mine(1, payout_to.clone()).await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let got = super::sats_of(&conn.wallet(&mname).call_typed("getreceivedbyaddress", vec![json!(payout_to), json!(1)]).await.unwrap()).unwrap();
    assert_eq!(got, q.payout, "the eCash payout arrived");
    eprintln!("out: sold 1 sECX, got {} ECX ({} bps, fee {})", super::to_coins(got), q.discount_bps, q.fee);

    // IN: buy sECX with 0.5 ECX.
    let payout_to = fb_call("getnewaddress", vec![json!(""), json!("legacy")]).await.as_str().unwrap().to_string();
    let refund_to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let q = ask("in", 50_000_000, payout_to.clone(), refund_to.clone()).await;
    let height = conn.node().call_typed("getblockcount", vec![]).await.unwrap().as_u64().unwrap();
    check(&q, &key, &Asked { side: "in", house: None, amount: 50_000_000, payout_to: &payout_to, refund_to: &refund_to, genesis: &genesis, height })
        .unwrap();
    let ec_quote = wallet::quote(&conn, &mname, &q.pay_in, Some(q.amount)).await.unwrap();
    wallet::sign_and_send(&conn, &ec_quote, &main, None).await.unwrap();
    let mut paid = Value::Null;
    for _ in 0..15 {
        l1_mine(1, refund_to.clone()).await;
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        paid = order_state(q.id.clone()).await;
        if paid["state"] == "paid" {
            break;
        }
    }
    assert_eq!(paid["state"], "paid", "the changer paid out: {paid}");
    // The payout comes from the changer's node: blocks until it is in one.
    let mut got = 0;
    for _ in 0..6 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        got = super::sats_of(&fb_call("getreceivedbyaddress", vec![json!(payout_to), json!(1)]).await).unwrap();
        if got > 0 {
            break;
        }
    }
    assert_eq!(got, q.payout, "the FreeBank payout arrived");
    eprintln!("in: paid 0.5 ECX, got {} sECX ({} bps, fee {})", super::to_coins(got), q.discount_bps, q.fee);

    // LATE: a pay-in after the quote expired is refunded, less the refund's fee.
    let payout_to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let refund_to = fb_call("getnewaddress", vec![json!(""), json!("legacy")]).await.as_str().unwrap().to_string();
    let q = ask("out", 20_000_000, payout_to, refund_to.clone()).await;
    for _ in 0..7 {
        fb_block();
    }
    fb_call("sendtoaddress", vec![json!(q.pay_in), json!(super::to_coins(q.amount))]).await;
    let mut done = Value::Null;
    for _ in 0..15 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        done = order_state(q.id.clone()).await;
        if done["state"] == "refunded" {
            break;
        }
    }
    assert_eq!(done["state"], "refunded", "a late pay-in is refunded: {done}");
    // The refund comes from the changer's node: blocks until it is in one.
    let mut back = 0;
    for _ in 0..6 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        back = super::sats_of(&fb_call("getreceivedbyaddress", vec![json!(refund_to), json!(1)]).await).unwrap();
        if back > 0 {
            break;
        }
    }
    assert_eq!(back, q.amount - 20_000, "all of it back, less the refund's fee");
    eprintln!("late: refunded {}", super::to_coins(back));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The changer's notes end to end (v0.4.8; scripts/changer-notes-real-chain.sh: the stack, a house "nbank" on the first
/// node whose notes are minted to that node's wallet, and the changer on the second dealing in house 1 with a stock
/// target of 10,000,000 units): sell notes for ECX, buy notes with ECX, and the reflux, the stock above its target
/// demanded at the house, which pays par. Every quote checked as the app checks it.
#[tokio::test]
#[ignore]
async fn changer_notes_real_stack() {
    use crate::changer::{check, Asked, Quote};
    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let (l1, fb_at, enf, grpcurl, bmm) = (get("FB_IO_L1"), get("FB_IO_FB"), get("FB_IO_ENFORCER"), get("FB_GRPCURL"), get("FB_IO_BMM"));
    let (url, key) = (get("FB_CHANGER_URL"), get("FB_CHANGER_KEY"));
    let dir = std::env::temp_dir().join(format!("fb-changer-notes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bitcoin.conf"), "rpcuser=t\nrpcpassword=t\n").unwrap();
    let s = crate::node::Settings { rest: l1, l1_datadir: Some(dir.to_string_lossy().into_owned()), ..Default::default() };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let conn = super::conn::connect(&http, &s, None).await.unwrap();
    let r = Root::from_words(&[7u8; 32], Chain::Regtest).unwrap();
    let main = r.account(Chain::Regtest, Account::Main).unwrap();
    let (mname, _) = wallet::names(&r.fingerprint().to_string());
    wallet::create(&conn, &mname, &main.public).await.unwrap();
    let mut fb = crate::rpc::FreeBankClient::with_http(http.clone()).with_timeout(std::time::Duration::from_secs(200));
    fb.configure(&format!("http://{}", fb_at), "t", "t");
    let l1_mine = |n: u64, to: String| {
        let (enf, grpcurl) = (enf.clone(), grpcurl.clone());
        async move {
            let out = std::process::Command::new(&grpcurl)
                .args(["-plaintext", "-d", &format!("{{\"blocks\":{},\"address\":\"{}\"}}", n, to), &enf])
                .arg("cusf.mainchain.v1.MiningService/GenerateToAddress")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    };
    let fb_block = || {
        let out = std::process::Command::new(&bmm).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    };
    let fb_call = |m: &'static str, p: Vec<Value>| {
        let fb = &fb;
        async move { fb.call_typed(m, p).await.unwrap_or_else(|e| panic!("{m}: {e:?}")) }
    };
    let ask = |side: &'static str, amount: u64, payout_to: String, refund_to: String| {
        let (http, url) = (http.clone(), url.clone());
        async move {
            let v: Value = http
                .post(format!("{url}/v1/quote"))
                .json(&json!({"side": side, "house": 1, "amount": amount, "payout_to": payout_to, "refund_to": refund_to}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            serde_json::from_value::<Quote>(v.clone()).unwrap_or_else(|_| panic!("a quote: {v}"))
        }
    };
    let info = || {
        let (http, url) = (http.clone(), url.clone());
        async move { http.get(format!("{url}/v1/info")).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let order_state = |id: String| {
        let (http, url) = (http.clone(), url.clone());
        async move { http.get(format!("{url}/v1/order/{id}")).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let units_at = |address: String| {
        let fb = &fb;
        async move {
            let coins = fb.call_typed("listnotecoins", vec![json!(1)]).await.unwrap();
            coins
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["address"].as_str() == Some(address.as_str()) && c["confirmations"].as_u64().unwrap_or(0) >= 1)
                .filter_map(|c| c["units"].as_u64())
                .sum::<u64>()
        }
    };
    let genesis = fb_call("getblockhash", vec![json!(0)]).await.as_str().unwrap().to_string();

    let to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    l1_mine(101, to).await;
    fb_block();
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;

    // The changer deals in house 1, and it is fit.
    let i = info().await;
    assert_eq!(i["notes"][0]["house"], 1, "{i}");
    assert_eq!(i["notes"][0]["classid"], "nbank", "{i}");
    assert!(i["notes"][0]["paused"].is_null(), "the house is fit: {i}");

    // SELL 0.2 sECX of notes (20,000,000 units) for ECX: paid in with a note transfer.
    let payout_to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let refund_to = fb_call("getnewaddress", vec![json!(""), json!("legacy")]).await.as_str().unwrap().to_string();
    let q = ask("out", 20_000_000, payout_to.clone(), refund_to.clone()).await;
    let height = fb_call("getblockcount", vec![]).await.as_u64().unwrap();
    check(&q, &key, &Asked { side: "out", house: Some(1), amount: 20_000_000, payout_to: &payout_to, refund_to: &refund_to, genesis: &genesis, height })
        .unwrap();
    assert_eq!(q.asset.as_ref().map(|a| a.classid.as_str()), Some("nbank"));
    assert_eq!(q.discount_bps, 200, "the beta default for selling notes: 2%");
    fb_call("transfernote", vec![json!(1), json!(q.amount), json!("0.001"), json!(q.pay_in)]).await;
    let mut paid = Value::Null;
    for _ in 0..15 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        paid = order_state(q.id.clone()).await;
        if paid["state"] == "paid" {
            break;
        }
    }
    assert_eq!(paid["state"], "paid", "the changer paid ECX for the notes: {paid}");
    l1_mine(1, payout_to.clone()).await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let got = super::sats_of(&conn.wallet(&mname).call_typed("getreceivedbyaddress", vec![json!(payout_to), json!(1)]).await.unwrap()).unwrap();
    assert_eq!(got, q.payout, "the eCash payout arrived");
    eprintln!("sell: 0.2 sECX of nbank notes for {} ECX ({} bps, fee {})", super::to_coins(got), q.discount_bps, q.fee);

    // The notes join the changer's stock (swept to its stock address): it now sells them.
    let mut stock = 0;
    for _ in 0..12 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        stock = info().await["notes"][0]["sides"]["in"]["most_per_order"].as_u64().unwrap_or(0);
        if stock > 0 {
            break;
        }
    }
    assert!(stock > 0, "the changer sells the notes it bought");

    // BUY notes with 0.01 ECX: paid out with a note transfer from the stock.
    let payout_to = fb_call("getnewaddress", vec![json!(""), json!("legacy")]).await.as_str().unwrap().to_string();
    let refund_to = wallet::new_address(&conn, &mname, &main.public).await.unwrap();
    let q = ask("in", 1_000_000, payout_to.clone(), refund_to.clone()).await;
    let height = conn.node().call_typed("getblockcount", vec![]).await.unwrap().as_u64().unwrap();
    check(&q, &key, &Asked { side: "in", house: Some(1), amount: 1_000_000, payout_to: &payout_to, refund_to: &refund_to, genesis: &genesis, height })
        .unwrap();
    assert_eq!(q.payout, 1_000_000 * 10_000 / 9_900 - 100_000, "1% below par, less the transfer's fee in units");
    let ec_quote = wallet::quote(&conn, &mname, &q.pay_in, Some(q.amount)).await.unwrap();
    wallet::sign_and_send(&conn, &ec_quote, &main, None).await.unwrap();
    let mut paid = Value::Null;
    for _ in 0..15 {
        l1_mine(1, refund_to.clone()).await;
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        paid = order_state(q.id.clone()).await;
        if paid["state"] == "paid" {
            break;
        }
    }
    assert_eq!(paid["state"], "paid", "the changer paid the notes: {paid}");
    let mut got = 0;
    for _ in 0..6 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        got = units_at(payout_to.clone()).await;
        if got >= q.payout {
            break;
        }
    }
    assert_eq!(got, q.payout, "the notes arrived");
    eprintln!("buy: 0.01 ECX for {} units of nbank notes", got);

    // REFLUX: the stock above its target goes back to the house, demanded; the house pays par.
    let minted = |v: Value| v["mintedunits"].as_u64().unwrap();
    let before = minted(fb_call("gethouse", vec![json!(1)]).await);
    let mut after = before;
    for _ in 0..25 {
        fb_block();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        // The house pays its oldest demand (nothing to pay is refused: fine).
        let _ = fb.call_typed("dischargedemands", vec![json!(1), json!("0.001")]).await;
        after = minted(fb_call("gethouse", vec![json!(1)]).await);
        if after < before {
            break;
        }
    }
    assert!(after < before, "the house paid the changer's demand at par: minted {before} -> {after}");
    eprintln!("reflux: {} units back to the house at par", before - after);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- The eCash node's login ----

/// A fresh app folder, and a manager for it.
fn login_mgr(tag: &str) -> (std::path::PathBuf, crate::node::NodeManager) {
    let d = std::env::temp_dir().join(format!("fb-ecash-login-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mgr = crate::node::NodeManager::new(d.join("app"));
    (d, mgr)
}

/// The logins the app would offer the eCash node it points at now.
async fn offered(mgr: &crate::node::NodeManager) -> Vec<(String, String, bool)> {
    let s = mgr.settings.lock().await.clone();
    let at = super::conn::rpc_endpoint(&s).unwrap();
    super::conn::candidates(&s, Some(&mgr.app_dir), &at)
}

/// A login typed for one eCash node is never offered to another host: saving another address with the password box left
/// empty forgets it, the password file too.
#[tokio::test]
async fn another_address_never_gets_the_saved_login() {
    use super::commands::save_login;
    let (d, mgr) = login_mgr("set");
    save_login(&mgr, "10.0.0.1:8332".into(), String::new(), "u".into(), Some("pw".into())).await.unwrap();
    assert_eq!(offered(&mgr).await, [("u".to_string(), "pw".to_string(), false)]);
    save_login(&mgr, "10.0.0.2:8332".into(), String::new(), "u".into(), None).await.unwrap();
    assert!(!super::conn::password_path(&mgr.app_dir).exists(), "the password file is gone");
    assert!(offered(&mgr).await.is_empty(), "the new host gets no login");
    std::fs::remove_dir_all(&d).unwrap();
}

/// The same host keeps its login whatever the port or the letters' case; a new password typed with a new address is kept
/// for it; any save that moves the app's eCash wallet to another host (setup's address, another computer's node, the
/// app's own) forgets the login.
#[tokio::test]
async fn only_the_host_a_login_was_typed_for_keeps_it() {
    use super::commands::save_login;
    let (d, mgr) = login_mgr("class");
    let pw = || std::fs::read_to_string(super::conn::password_path(&mgr.app_dir)).ok();
    save_login(&mgr, "Box-A:8332".into(), String::new(), "u".into(), Some("pw".into())).await.unwrap();
    save_login(&mgr, "box-a:18332".into(), String::new(), "u".into(), None).await.unwrap();
    assert_eq!(offered(&mgr).await, [("u".to_string(), "pw".to_string(), false)], "the same host keeps it");
    save_login(&mgr, "box-b:8332".into(), String::new(), "v".into(), Some("pw2".into())).await.unwrap();
    assert_eq!(offered(&mgr).await, [("v".to_string(), "pw2".to_string(), false)], "typed with the new address, kept");
    // Some("") forgets it, on the same host too.
    save_login(&mgr, "box-b:8332".into(), String::new(), "v".into(), Some(String::new())).await.unwrap();
    assert_eq!(pw(), None);
    save_login(&mgr, "box-b:8332".into(), String::new(), "v".into(), Some("pw2".into())).await.unwrap();
    // Setup's address, with no address under Settings, eCash: the wallet goes with it.
    let mut s = mgr.settings.lock().await.clone();
    s.l1_rpc = None;
    s.rest = "box-b:18303".into();
    mgr.save_settings(s).await.unwrap();
    assert_eq!((pw().as_deref(), mgr.settings.lock().await.l1_user.as_deref()), (Some("pw2"), Some("v")), "same host");
    let mut s = mgr.settings.lock().await.clone();
    s.rest = "box-c:18303".into();
    mgr.save_settings(s).await.unwrap();
    assert_eq!((pw(), mgr.settings.lock().await.l1_user.clone()), (None, None), "another host forgets it");
    // An address under Settings, eCash decides, whatever setup's says.
    save_login(&mgr, "box-d:8332".into(), String::new(), "w".into(), Some("pw3".into())).await.unwrap();
    let mut s = mgr.settings.lock().await.clone();
    s.rest = "box-e:18303".into();
    mgr.save_settings(s).await.unwrap();
    assert_eq!(offered(&mgr).await, [("w".to_string(), "pw3".to_string(), false)]);
    std::fs::remove_dir_all(&d).unwrap();
}

// ---- Fee rates ----

/// Core reads fee_rate with at most 3 decimals and answers -3 "Invalid amount" to more. An estimate of 0.00007 BTC/kvB
/// times 100,000 is 6.999999999999999 as a float.
#[tokio::test]
async fn a_fee_rate_goes_out_as_core_reads_it() {
    let (c, calls) = stub::serve_paths(|_, m, p| match m {
        "validateaddress" => Ok(json!({"isvalid": true})),
        "estimatesmartfee" => Ok(json!({"feerate": 0.00007, "blocks": 6})),
        "walletcreatefundedpsbt" => {
            let text = serde_json::to_string(&p[3]["fee_rate"]).unwrap();
            if text.split_once('.').is_some_and(|(_, d)| d.len() > 3) {
                return Err((-3, "Invalid amount".into()));
            }
            Ok(json!({"psbt": "cHNidP8=", "fee": 0.0000141, "changepos": 1}))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    let q = wallet::quote(&conn_for(&c), "w", "bcrt1qexample", Some(50_000)).await.unwrap();
    assert_eq!(q.rate, 7);
    assert_eq!(params_of(&calls, "/wallet/w walletcreatefundedpsbt")[0][3]["fee_rate"], json!(7.0));
}

// ---- A payment that may have gone out ----

/// A payment that may have gone out still guards the next one after a restart: that one is refused unless it spends one
/// of its coins.
#[tokio::test]
async fn a_payment_that_may_have_gone_out_is_remembered_across_a_restart() {
    use super::uncertain::{after_send, forget_this_run, must_spend, path};
    let d = std::env::temp_dir().join(format!("fb-ecash-uncertain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (main, bids) = keys(Chain::Regtest);
    let psbt = funded(&main, bids.public.script(0, 0).unwrap(), 300_000, 1_410, None);
    let q = Quote { psbt, address: bids.public.address(0, 0).unwrap(), sats: 300_000, fee: 1_410, rate: 10 };
    // The node takes nothing and doesn't show the earlier payment.
    let (c, _) = stub::serve_paths(|_, m, _| match m {
        "gettxout" => Ok(json!({"value": 0.01})),
        "sendrawtransaction" => Err((-26, "bad-txns".into())),
        "gettransaction" => Err((-5, "Invalid or non-wallet transaction id".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    let f = wallet::sign_and_send(&conn, &q, &main, None).await.unwrap_err();
    assert!(f.sent);
    let ours = f.inputs.clone();
    let other = OutPoint::from_str(&format!("{}:0", h("cd"))).unwrap();

    // One recorded that spent another coin: after a restart the next payment, spending its own, is refused.
    let app = d.join("a");
    let earlier = wallet::SendFail { sent: true, message: String::new(), txid: Some(h("ef")), inputs: vec![other] };
    after_send(&app, "w-main", &Err(earlier), &None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(path(&app)).unwrap().permissions().mode() & 0o777, 0o600, "this user's only");
    }
    forget_this_run();
    let must = must_spend(&conn, &app, "w-main").await;
    assert_eq!(must, Some(vec![other]), "the next payment must spend one of its coins");
    let refused = wallet::sign_and_send(&conn, &q, &main, must.as_deref()).await.unwrap_err();
    assert!(!refused.sent && refused.message.contains("may still go out"), "{refused:?}");
    assert_eq!(must_spend(&conn, &app, "w-bids").await, None, "another wallet isn't held back");

    // One recorded that spent the same coin: the next payment goes on to the node.
    let app = d.join("b");
    after_send(&app, "w-main", &Err(f), &None);
    forget_this_run();
    let must = must_spend(&conn, &app, "w-main").await;
    assert_eq!(must.as_deref(), Some(&ours[..]));
    assert!(wallet::sign_and_send(&conn, &q, &main, must.as_deref()).await.unwrap_err().sent);
    let _ = std::fs::remove_dir_all(&d);
}

/// How an entry is cleared: when it shows, when it can no longer go out (conflicted), when a payment held against it
/// goes through, after half an hour; two held back at once need a coin both spent; a record that can't be read holds
/// every payment back for half an hour.
#[tokio::test]
async fn a_payment_that_may_have_gone_out_is_cleared_when_it_can_no_longer_double() {
    use super::uncertain::{after_send, forget_this_run, must_spend, path, Entry, LIFE};
    let d = std::env::temp_dir().join(format!("fb-ecash-uncertain-clear-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let coin = |n: &str| OutPoint::from_str(&format!("{}:0", h(n))).unwrap();
    let fail = |txid: &str, coins: Vec<OutPoint>| -> Result<String, wallet::SendFail> {
        Err(wallet::SendFail { sent: true, message: String::new(), txid: Some(h(txid)), inputs: coins })
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    // The node shows payment "11" confirmed, and no other.
    let (c, _) = stub::serve_paths(|_, m, p| match m {
        "gettransaction" if p[0] == json!(h("11")) => Ok(json!({"confirmations": 1})),
        "gettransaction" if p[0] == json!(h("12")) => Ok(json!({"confirmations": -3})),
        "gettransaction" => Err((-5, "Invalid or non-wallet transaction id".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);

    // It shows: cleared, and the file goes.
    let app = d.join("shows");
    after_send(&app, "w", &fail("11", vec![coin("a1")]), &None);
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, None);
    assert!(!path(&app).exists());

    // It can't go out: a payment spending one of its coins is in a block (conflicted). Cleared.
    let app = d.join("conflicted");
    after_send(&app, "w", &fail("12", vec![coin("a1")]), &None);
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, None);

    // A payment held against it went through: cleared.
    let app = d.join("through");
    after_send(&app, "w", &fail("22", vec![coin("a1")]), &None);
    let must = must_spend(&conn, &app, "w").await;
    after_send(&app, "w", &Ok(h("33")), &must);
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, None);

    // Half an hour on: cleared. Just short of it: still held.
    let app = d.join("old");
    let entry = |txid: &str, at: u64| Entry { wallet: "w".into(), txid: h(txid), inputs: vec![format!("{}:0", h("a1"))], at };
    crate::seed::write_private(&path(&app), &serde_json::to_vec(&[entry("44", now - LIFE.as_secs() - 1), entry("55", now - 60)]).unwrap()).unwrap();
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, Some(vec![coin("a1")]));
    let kept: Vec<Entry> = serde_json::from_slice(&std::fs::read(path(&app)).unwrap()).unwrap();
    assert_eq!(kept.iter().map(|e| e.txid.clone()).collect::<Vec<_>>(), [h("55")], "only the old one goes");

    // Two held back at once: the next payment must spend a coin both spent; with none in common, nothing will do.
    let app = d.join("two");
    after_send(&app, "w", &fail("66", vec![coin("a1"), coin("b1")]), &None);
    after_send(&app, "w", &fail("77", vec![coin("b1"), coin("c1")]), &None);
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, Some(vec![coin("b1")]));
    after_send(&app, "w", &fail("88", vec![coin("d1")]), &None);
    assert_eq!(must_spend(&conn, &app, "w").await, Some(vec![]));

    // A record that can't be read holds every payment back, until half an hour after it was written; then it goes.
    let app = d.join("unreadable");
    crate::seed::write_private(&path(&app), b"not a record").unwrap();
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, Some(vec![]));
    after_send(&app, "w", &fail("99", vec![coin("e1")]), &None);
    assert_eq!(std::fs::read(path(&app)).unwrap(), b"not a record", "left as it is");
    let long_ago = std::time::SystemTime::now() - LIFE - std::time::Duration::from_secs(1);
    std::fs::File::options().write(true).open(path(&app)).unwrap().set_modified(long_ago).unwrap();
    forget_this_run();
    assert_eq!(must_spend(&conn, &app, "w").await, None);
    assert!(!path(&app).exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// Two payments ending together, from different wallets, keep both their records: a payment from one wallet, asking the
/// node about that wallet's earlier payment, doesn't write back a list that misses the other wallet's new entry.
#[tokio::test]
async fn a_payment_recorded_while_another_wallet_asks_the_node_is_kept() {
    use super::uncertain::{after_send, must_spend, path, Entry};
    let d = std::env::temp_dir().join(format!("fb-ecash-uncertain-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let app = d.join("app");
    let coin = |n: &str| OutPoint::from_str(&format!("{}:0", h(n))).unwrap();
    let fail = |txid: &str, coins: Vec<OutPoint>| -> Result<String, wallet::SendFail> {
        Err(wallet::SendFail { sent: true, message: String::new(), txid: Some(h(txid)), inputs: coins })
    };
    // main's earlier payment "11" shows, but the node takes its time to say so: until the test lets it answer.
    let (asked_tx, mut asked) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let (c, _) = stub::serve_paths(move |_, m, p| match m {
        "gettransaction" if p[0] == json!(h("11")) => {
            let _ = asked_tx.send(());
            let _ = wait.lock().unwrap().recv();
            Ok(json!({"confirmations": 1}))
        }
        "gettransaction" => Err((-5, "Invalid or non-wallet transaction id".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    let conn = conn_for(&c);
    after_send(&app, "main", &fail("11", vec![coin("a1")]), &None);
    let (main_must, _) = tokio::join!(must_spend(&conn, &app, "main"), async {
        asked.recv().await.unwrap();
        // Meanwhile a withdrawal from the bids wallet may have gone out.
        after_send(&app, "bids", &fail("22", vec![coin("b1")]), &None);
        go.send(()).unwrap();
    });
    assert_eq!(main_must, None, "main's own payment showed");
    let kept: Vec<Entry> = serde_json::from_slice(&std::fs::read(path(&app)).unwrap()).unwrap();
    assert_eq!(kept.iter().map(|e| (e.wallet.as_str(), e.txid.clone())).collect::<Vec<_>>(), [("bids", h("22"))]);
    assert_eq!(must_spend(&conn, &app, "bids").await, Some(vec![coin("b1")]), "a retry of the withdrawal is held");
    let _ = std::fs::remove_dir_all(&d);
}

/// Every estimate gives a rate Core reads: at most 3 decimals as sent, between 1 and 500, and within a thousandth of the
/// estimate. Core's estimates have 8 decimals (whole sats per kvB); a node that answers with more is read the same way.
#[test]
fn every_estimate_gives_a_rate_core_reads() {
    let core = (0..2_000_000u64).step_by(7).chain([u64::MAX / 4]).map(|sat_per_kvb| sat_per_kvb as f64 / 1e8);
    let finer = (0..20_000_000u64).step_by(1_009).map(|n| n as f64 / 1e11);
    for btc_per_kvb in core.chain(finer) {
        let r = wallet::rate_of(Some(btc_per_kvb));
        let text = serde_json::to_string(&json!(r)).unwrap();
        assert!(text.split_once('.').map_or(true, |(_, d)| d.len() <= 3), "{btc_per_kvb} gave {text}");
        assert!((1.0..=500.0).contains(&r));
        let want = (btc_per_kvb * 100_000.0).clamp(1.0, 500.0);
        assert!((r - want).abs() <= 0.0005 + 1e-9, "{btc_per_kvb} gave {r}");
    }
    assert_eq!(wallet::rate_of(None), 2.0);
    assert_eq!(wallet::rate_of(Some(f64::NAN)), 2.0);
}
