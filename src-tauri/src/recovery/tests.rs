//! Tests for the wallet flows: a stub node for the logic here, and (ignored unless a freebankd is
//! given) the same code against a real node, in real_node.rs.

use super::job::{rescan, rescan_renewing, set_seed, unlock, Report, UNLOCK_SECS, WRONG_PASSPHRASE};
use crate::wallet::RelockGuard;
use super::ops::{self, change_passphrase, move_coins, move_plan, open_saved};
use super::*;
use crate::rpc::stub;
use crate::seed::{Chain, Kdf};
use serde_json::json;
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fbrecovery-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const QUICK: Kdf = Kdf { m_kib: 64, t: 1, p: 1 };

/// A seed file for fresh words, sealed under `pass`; returns the entropy and the HD seed's key id.
fn saved_words(app_dir: &Path, pass: &str, kdf: Kdf) -> (seed::Entropy, [u8; 20]) {
    let e = seed::new_entropy();
    let id = seed::key_id(&seed::freebank_hd_seed(&e).unwrap()).unwrap();
    seed::write_private(&seed::seed_path(app_dir), &seed::seal(&e, &id, pass, kdf).unwrap()).unwrap();
    (e, id)
}

#[test]
fn amounts() {
    assert_eq!(ecx(150_000_000), "1.50000000");
    assert_eq!(ecx(1), "0.00000001");
    assert_eq!(ecx(0), "0.00000000");
    assert_eq!(ecx(-2_500), "-0.00002500");
    assert_eq!(ecx(2_100_000_012_345_678), "21000000.12345678");
    assert_eq!(sats(&json!(1.5)), 150_000_000);
    assert_eq!(sats(&json!(0.00000001)), 1);
    assert_eq!(sats(&json!(21000000.12345678)), 2_100_000_012_345_678);
    assert_eq!(sats(&json!(0.1)), 10_000_000);
    assert_eq!(sats(&json!(null)), 0);
}

#[test]
fn the_wallet_folder_follows_core() {
    let d = temp("walletdir");
    assert_eq!(default_wallet(&d), d.join("wallet.dat"));
    std::fs::create_dir_all(d.join("wallets")).unwrap();
    assert_eq!(default_wallet(&d), d.join("wallets/wallet.dat"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn protection_reads_the_wallet_and_the_seed_file() {
    let d = temp("protection");
    let plain = json!({"walletname": "wallet.dat", "txcount": 0, "hdmasterkeyid": "aa"});
    let p = protection_from(&plain, &d, true);
    assert!(!p.encrypted && !p.protected && p.new_wallet && p.node_is_ours && p.backup_due);
    assert_eq!(p.app_seed, AppSeed::None);

    // Words saved, and the wallet's HD seed is theirs: protected once it has a passphrase.
    let (_, id) = saved_words(&d, "pass", QUICK);
    let hd = seed::key_id_hex(&id);
    let enc = json!({"txcount": 3, "hdmasterkeyid": hd, "unlocked_until": 0});
    let p = protection_from(&enc, &d, false);
    assert!(p.encrypted && p.protected && !p.new_wallet && !p.node_is_ours);
    assert_eq!(p.app_seed, AppSeed::Matches);
    assert!(!p.words_confirmed, "nothing recorded yet");
    let unenc = json!({"txcount": 3, "hdmasterkeyid": hd});
    assert!(!protection_from(&unenc, &d, true).protected, "no passphrase: not protected");

    // The words belong to another seed (a restored file, or sethdseed by hand).
    let other = json!({"txcount": 3, "hdmasterkeyid": "bb", "unlocked_until": 0});
    let p = protection_from(&other, &d, true);
    assert_eq!(p.app_seed, AppSeed::Other);
    assert!(!p.protected);

    // What the app recorded counts only for the seed it recorded it for.
    Record {
        seed_id: Some(hd.clone()),
        seed_set_at: Some(10),
        words_confirmed_at: Some(20),
        backup_at: Some(30),
        backup_seed_id: Some(hd.clone()),
        backup_path: Some("/b".into()),
        wallet_key_at: Some(25),
        key_seed_id: None,
        same_pass: vec![],
        words_key_at: Default::default(),
        unscanned_since: None,
    }
    .save(&d)
    .unwrap();
    let p = protection_from(&enc, &d, true);
    assert!(p.words_confirmed && !p.backup_due && !p.backup_old_lock, "backed up after the wallet moved to the words' key");
    let mut r = Record::load(&d);
    r.wallet_key_at = Some(40);
    r.save(&d).unwrap();
    let p = protection_from(&enc, &d, true);
    assert!(p.backup_due && p.backup_old_lock, "the last backup is from before the move");
    r.wallet_key_at = Some(25);
    r.save(&d).unwrap();
    let p = protection_from(&enc, &d, true);
    assert_eq!((p.seed_set_at, p.backup_at), (Some(10), Some(30)));
    let p = protection_from(&other, &d, true);
    assert!(!p.words_confirmed && p.backup_due && p.seed_set_at.is_none());

    // A seed file that can't be read counts as none, and says why.
    std::fs::write(seed::seed_path(&d), b"garbage").unwrap();
    let p = protection_from(&enc, &d, true);
    assert_eq!(p.app_seed, AppSeed::None);
    assert!(p.seed_file_problem.unwrap().contains("isn't a FreeBank seed file"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn addresses_wait_for_a_new_wallet_only() {
    let d = temp("held");
    // New and unprotected: held, with or without a passphrase.
    assert!(addresses_held(&json!({"txcount": 0, "hdmasterkeyid": "aa"}), &d));
    assert!(addresses_held(&json!({"txcount": 0, "hdmasterkeyid": "aa", "unlocked_until": 0}), &d));
    // An older wallet (it has transactions): its addresses show, and its banner asks for the passphrase.
    assert!(!addresses_held(&json!({"txcount": 2, "hdmasterkeyid": "aa"}), &d));
    // Protected: a passphrase, and FreeBank's words give its seed.
    let (_, id) = saved_words(&d, "pass", QUICK);
    let hd = seed::key_id_hex(&id);
    assert!(!addresses_held(&json!({"txcount": 0, "hdmasterkeyid": hd, "unlocked_until": 0}), &d));
    assert!(addresses_held(&json!({"txcount": 0, "hdmasterkeyid": hd}), &d), "no passphrase yet");
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn a_restores_folder_is_recorded_like_setups() {
    let d = temp("recordaside");
    let mgr = crate::node::NodeManager::new(d.join("app"));
    let aside = d.join(".freebank.old-1790700000");
    job::record_moved_aside(&mgr, &aside).await.unwrap();
    job::record_moved_aside(&mgr, &aside).await.unwrap();
    let want = vec![aside.to_string_lossy().into_owned()];
    assert_eq!(mgr.settings.lock().await.moved_aside, want, "once");
    // Written to settings.json, as setup's records are.
    assert_eq!(crate::node::NodeManager::new(d.join("app")).settings.lock().await.moved_aside, want);
    job::forget_moved_aside(&mgr, &aside).await.unwrap();
    assert!(mgr.settings.lock().await.moved_aside.is_empty());
    assert!(crate::node::NodeManager::new(d.join("app")).settings.lock().await.moved_aside.is_empty());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_record_is_private() {
    let d = temp("record");
    assert_eq!(Record::load(&d), Record::default());
    let r = Record { backup_at: Some(5), ..Default::default() };
    r.save(&d).unwrap();
    assert_eq!(Record::load(&d), r);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(Record::path(&d)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    std::fs::remove_dir_all(&d).unwrap();
}

/// A node whose HD seed sethdseed changes, with getaddressinfo answering for the seed's first
/// address. `twist` makes it derive something else.
fn seed_node(twist: bool) -> (FreeBankClient, stub::Calls, Arc<Mutex<Option<String>>>) {
    let current: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(Some("0000".into())));
    let hd_first: Arc<Mutex<Option<(String, String)>>> = Arc::default();
    let cur = current.clone();
    let (c, calls) = stub::serve(move |m, p| match m {
        "getwalletinfo" => Ok(json!({"hdmasterkeyid": cur.lock().unwrap().clone(), "unlocked_until": 99})),
        "sethdseed" => {
            let wif = p[1].as_str().unwrap();
            let raw = bitcoin::base58::decode_check(wif).unwrap();
            let hd: [u8; 32] = raw[1..33].try_into().unwrap();
            if raw[0] != 128 || raw[33] != 1 || p[0] != json!(true) {
                return Err((-5, "Invalid private key encoding".into()));
            }
            let id = seed::key_id_hex(&seed::key_id(&hd).unwrap());
            if cur.lock().unwrap().as_deref() == Some("seen-before") {
                return Err((-5, "Already have this key (either as an HD seed or as a loose private key)".into()));
            }
            *cur.lock().unwrap() = Some(id.clone());
            *hd_first.lock().unwrap() = Some((seed::address(&hd, false, 0).unwrap(), id));
            Ok(Value::Null)
        }
        "getaddressinfo" => {
            let (addr, id) = hd_first.lock().unwrap().clone().unwrap();
            if p[0] != json!(addr) {
                return Ok(json!({"ismine": false}));
            }
            let path = if twist { "m/0'/0'/1'" } else { "m/0'/0'/0'" };
            Ok(json!({"ismine": true, "hdkeypath": path, "hdmasterkeyid": id}))
        }
        _ => Err((-32601, "Method not found".into())),
    });
    (c, calls, current)
}

#[tokio::test]
async fn the_seed_is_set_and_checked() {
    let (mut c, calls, current) = seed_node(false);
    let e = seed::new_entropy();
    let want = seed::key_id(&seed::freebank_hd_seed(&e).unwrap()).unwrap();
    assert_eq!(set_seed(&mut c, &e, Chain::Main).await.unwrap(), want);
    assert_eq!(current.lock().unwrap().clone(), Some(seed::key_id_hex(&want)));
    // Set again with the same words: nothing to do, and no second sethdseed.
    set_seed(&mut c, &e, Chain::Main).await.unwrap();
    assert_eq!(calls.lock().unwrap().iter().filter(|(m, _)| m == "sethdseed").count(), 1);

    // A node that derives another address from the seed: stop.
    let (mut c, _, _) = seed_node(true);
    assert!(set_seed(&mut c, &seed::new_entropy(), Chain::Main).await.unwrap_err().contains("different addresses"));
    // A seed the wallet had before.
    let (mut c, _, current) = seed_node(false);
    *current.lock().unwrap() = Some("seen-before".into());
    let err = set_seed(&mut c, &e, Chain::Main).await.unwrap_err();
    assert!(err.contains("can't go back to an earlier seed"), "{}", err);
}

#[tokio::test]
async fn the_scan_covers_every_block_once() {
    let ranges: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
    let unlocks: Arc<Mutex<u32>> = Arc::default();
    let (r, u) = (ranges.clone(), unlocks.clone());
    let tip = Arc::new(Mutex::new(12_345u64));
    let t = tip.clone();
    let (mut c, _) = stub::serve(move |m, p| match m {
        "getblockcount" => {
            let h = *t.lock().unwrap();
            // A block arrives during the scan: the second question sees it.
            *t.lock().unwrap() = 12_347;
            Ok(json!(h))
        }
        "rescanblockchain" => {
            r.lock().unwrap().push((p[0].as_u64().unwrap(), p[1].as_u64().unwrap()));
            Ok(json!({"start_height": p[0], "stop_height": p[1]}))
        }
        "walletpassphrase" => {
            assert_eq!(p[1], json!(UNLOCK_SECS), "the longest unlock the app asks for");
            *u.lock().unwrap() += 1;
            Ok(Value::Null)
        }
        "getwalletinfo" => Ok(json!({"unlocked_until": 99})),
        _ => Err((-32601, "Method not found".into())),
    });
    let report = Report::default();
    let guard = RelockGuard::default();
    rescan(&mut c, Some(("pass", &guard)), &report).await.unwrap();
    let got = ranges.lock().unwrap().clone();
    let mut next = 0;
    for (a, b) in &got {
        assert_eq!(*a, next, "{:?}", got);
        assert!(b >= a);
        next = b + 1;
    }
    assert_eq!(next, 12_348, "every block up to the new tip, once");
    assert!(got.len() > 2 && got.len() < 40, "chunked: {} calls", got.len());
    assert_eq!(*unlocks.lock().unwrap(), 1, "unlocked once, through the guard, before the first chunk");
    let p = report.get();
    assert_eq!((p.scan_at, p.scan_to), (Some(12_347), Some(12_347)));

    // Without a passphrase (a wallet without one) it never unlocks.
    let (mut c, calls) = stub::serve(|m, p| match m {
        "getwalletinfo" => Ok(json!({"txcount": 0})),
        "getblockcount" => Ok(json!(10)),
        "rescanblockchain" => Ok(json!({"start_height": p[0], "stop_height": p[1]})),
        _ => Err((-32601, "Method not found".into())),
    });
    rescan(&mut c, None, &Report::default()).await.unwrap();
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m != "walletpassphrase"));
}

#[tokio::test]
async fn a_long_scan_unlocks_again_only_when_due() {
    let unlocks: Arc<Mutex<u32>> = Arc::default();
    let u = unlocks.clone();
    let (mut c, calls) = stub::serve(move |m, p| match m {
        "getblockcount" => Ok(json!(3_000)),
        "rescanblockchain" => Ok(json!({"start_height": p[0], "stop_height": p[1]})),
        "walletpassphrase" => {
            *u.lock().unwrap() += 1;
            Ok(Value::Null)
        }
        "getwalletinfo" => Ok(json!({"unlocked_until": 99})),
        _ => Err((-32601, "Method not found".into())),
    });
    // Renewing at once: an unlock before every chunk, and every one of them for 300 s.
    rescan_renewing(&mut c, Some(("pass", &RelockGuard::default())), &Report::default(), Duration::ZERO).await.unwrap();
    let chunks = calls.lock().unwrap().iter().filter(|(m, _)| m == "rescanblockchain").count();
    assert_eq!(*unlocks.lock().unwrap() as usize, chunks);
    assert!(calls.lock().unwrap().iter().filter(|(m, _)| m == "walletpassphrase").all(|(_, p)| p[1] == json!(300)));
}

/// A restored wallet's "not scanned" mark: kept in the wallet record across restarts, read by Home through the
/// protection state, and an older record (before the mark) reads as scanned.
#[test]
fn the_not_scanned_mark_is_kept_and_shown() {
    let d = temp("unscanned");
    let info = json!({"txcount": 3, "hdmasterkeyid": "aa", "unlocked_until": 0});
    assert!(!crate::recovery::protection_from(&info, &d, true).unscanned);
    crate::recovery::note_unscanned(&d, Some(1_700_000_000)).unwrap();
    assert_eq!(crate::recovery::Record::load(&d).unscanned_since, Some(1_700_000_000), "read back from the file");
    assert!(crate::recovery::protection_from(&info, &d, true).unscanned);
    crate::recovery::note_unscanned(&d, None).unwrap();
    assert!(!crate::recovery::protection_from(&info, &d, true).unscanned);
    std::fs::write(crate::recovery::Record::path(&d), br#"{"seed_id": "aa"}"#).unwrap();
    assert_eq!(crate::recovery::Record::load(&d).seed_id.as_deref(), Some("aa"));
    assert!(crate::recovery::Record::load(&d).unscanned_since.is_none());
    std::fs::remove_dir_all(&d).unwrap();
}

/// An unlock that runs out part way through a chunk (a dense stretch outlasting it): the chunk again, smaller, unlocked
/// afresh, so no block is scanned locked. A wallet that keeps locking stops the scan with an error, not "done".
#[tokio::test]
async fn a_chunk_the_unlock_ran_out_in_is_scanned_again() {
    // The node locks during the second chunk only.
    let chunks: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
    let (r, open) = (chunks.clone(), Arc::new(Mutex::new(false)));
    let o = open.clone();
    let (mut c, calls) = stub::serve(move |m, p| match m {
        "getblockcount" => Ok(json!(3_000)),
        "rescanblockchain" => {
            let mut r = r.lock().unwrap();
            r.push((p[0].as_u64().unwrap(), p[1].as_u64().unwrap()));
            if r.len() == 2 {
                *o.lock().unwrap() = false;
            }
            Ok(json!({"start_height": p[0], "stop_height": p[1]}))
        }
        "walletpassphrase" => {
            *o.lock().unwrap() = true;
            Ok(Value::Null)
        }
        "getwalletinfo" => Ok(json!({"unlocked_until": if *o.lock().unwrap() { 99 } else { 0 }})),
        _ => Err((-32601, "Method not found".into())),
    });
    rescan(&mut c, Some(("pass", &RelockGuard::default())), &Report::default()).await.unwrap();
    let got = chunks.lock().unwrap().clone();
    assert_eq!(got[2].0, got[1].0, "the second chunk again: {got:?}");
    assert!(got[2].1 < got[1].1, "smaller: {got:?}");
    let calls = calls.lock().unwrap().clone();
    let scans: Vec<usize> = calls.iter().enumerate().filter(|(_, (m, _))| m == "rescanblockchain").map(|(i, _)| i).collect();
    assert!(calls[scans[1]..scans[2]].iter().any(|(m, _)| m == "walletpassphrase"), "unlocked again before it");
    let mut next = 0;
    for (a, b) in &got {
        assert!(*a <= next);
        next = next.max(b + 1);
    }
    assert_eq!(next, 3_001, "every block, unlocked");

    // Someone else's unlock during the second chunk (house watch's, the phone's): still unlocked at its end, but on
    // a relock time of its own, which may have locked it part way. The chunk again.
    let chunks: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
    let (r, relock) = (chunks.clone(), Arc::new(Mutex::new(0u64)));
    let rl = relock.clone();
    let (mut c, _) = stub::serve(move |m, p| match m {
        "getblockcount" => Ok(json!(3_000)),
        "rescanblockchain" => {
            let mut r = r.lock().unwrap();
            r.push((p[0].as_u64().unwrap(), p[1].as_u64().unwrap()));
            if r.len() == 2 {
                *rl.lock().unwrap() = 1_015;
            }
            Ok(json!({"start_height": p[0], "stop_height": p[1]}))
        }
        "walletpassphrase" => {
            *rl.lock().unwrap() = 1_300;
            Ok(Value::Null)
        }
        "getwalletinfo" => Ok(json!({"unlocked_until": *rl.lock().unwrap()})),
        _ => Err((-32601, "Method not found".into())),
    });
    rescan(&mut c, Some(("pass", &RelockGuard::default())), &Report::default()).await.unwrap();
    let got = chunks.lock().unwrap().clone();
    assert_eq!(got[2].0, got[1].0, "the second chunk again: {got:?}");

    // A wallet that locks during every chunk.
    let (mut c, _) = stub::serve(|m, p| match m {
        "getblockcount" => Ok(json!(3_000)),
        "rescanblockchain" => Ok(json!({"start_height": p[0], "stop_height": p[1]})),
        "walletpassphrase" => Ok(Value::Null),
        "getwalletinfo" => Ok(json!({"unlocked_until": 0})),
        _ => Err((-32601, "Method not found".into())),
    });
    let e = rescan(&mut c, Some(("pass", &RelockGuard::default())), &Report::default()).await.unwrap_err();
    assert_eq!(e, super::job::SCAN_KEPT_LOCKING);
}

/// A node still catching up: blocks keep arriving while the wallet scans. They're scanned the same way, in chunks
/// with the unlock kept up, until a fresh look finds nothing new.
#[tokio::test]
async fn blocks_that_arrive_during_the_scan_are_scanned_the_same_way() {
    // Each look at the tip sees the next height; the last one stays.
    let tips = Arc::new(Mutex::new(vec![1_000u64, 150_000, 260_000]));
    let t = tips.clone();
    let report = Report::default();
    // What the screen's progress line says at each chunk.
    let shown: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
    let (r, sh) = (report.clone(), shown.clone());
    let (mut c, calls) = stub::serve(move |m, p| match m {
        "getblockcount" => {
            let mut t = t.lock().unwrap();
            let h = t[0];
            if t.len() > 1 {
                t.remove(0);
            }
            Ok(json!(h))
        }
        "rescanblockchain" => {
            let g = r.get();
            sh.lock().unwrap().push((g.scan_at.unwrap(), g.scan_to.unwrap()));
            Ok(json!({"start_height": p[0], "stop_height": p[1]}))
        }
        "walletpassphrase" => Ok(Value::Null),
        "getwalletinfo" => Ok(json!({"unlocked_until": 99})),
        _ => Err((-32601, "Method not found".into())),
    });
    // Renewing at once: every chunk, the late ones too, has an unlock just before it.
    rescan_renewing(&mut c, Some(("pass", &RelockGuard::default())), &report, Duration::ZERO).await.unwrap();
    let calls = calls.lock().unwrap().clone();
    let mut next = 0;
    let mut last = "";
    for (m, p) in calls.iter().filter(|(m, _)| m != "getwalletinfo") {
        if m == "rescanblockchain" {
            assert_eq!(last, "walletpassphrase", "unlocked just before each chunk");
            let (a, b) = (p[0].as_u64().unwrap(), p[1].as_u64().unwrap());
            assert_eq!(a, next, "every block once, in order");
            assert!(b >= a && b - a < 50_000, "no chunk bigger than the largest: {}..{}", a, b);
            next = b + 1;
        }
        last = m;
    }
    assert_eq!(next, 260_001, "up to the tip it found last");
    let p = report.get();
    assert_eq!((p.scan_at, p.scan_to), (Some(260_000), Some(260_000)));
    // The progress line keeps moving while it follows the node: the block reached only rises, chunk by chunk, and the
    // last block follows the tip.
    let shown = shown.lock().unwrap().clone();
    assert!(shown.windows(2).all(|w| w[1].0 > w[0].0), "{:?}", shown);
    assert!(shown.iter().filter(|(at, _)| *at > 1_000).count() >= 3, "it moves on past the first tip: {:?}", shown);
    assert!(shown.iter().any(|&(at, to)| to == 150_000 && at > 1_000 && at < 150_000), "{:?}", shown);
    assert!(shown.iter().any(|&(at, to)| to == 260_000 && at > 150_000 && at < 260_000), "{:?}", shown);
}

#[tokio::test]
async fn unlocks_go_through_the_guard_and_say_a_wrong_passphrase_plainly() {
    let (mut c, calls) = stub::serve(|m, p| match m {
        "walletpassphrase" if p[0] == json!("right") => Ok(Value::Null),
        "walletpassphrase" => Err((-14, "Error: The wallet passphrase entered was incorrect.".into())),
        "getwalletinfo" => Ok(json!({"unlocked_until": 99})),
        _ => Err((-32601, "Method not found".into())),
    });
    let guard = RelockGuard::default();
    assert_eq!(unlock(&mut c, &guard, None, "wrong", UNLOCK_SECS).await.unwrap_err(), WRONG_PASSPHRASE);
    unlock(&mut c, &guard, None, "right", UNLOCK_SECS).await.unwrap();
    // A second unlock well before the first one's relock isn't held back.
    let t = std::time::Instant::now();
    unlock(&mut c, &guard, None, "right", UNLOCK_SECS).await.unwrap();
    assert!(t.elapsed() < Duration::from_secs(1));
    assert!(unlock(&mut c, &guard, None, "", UNLOCK_SECS).await.is_err());
    let asked: Vec<Value> = calls.lock().unwrap().iter().filter(|(m, _)| m == "walletpassphrase").map(|(_, p)| p[1].clone()).collect();
    assert_eq!(asked, vec![json!(300), json!(300), json!(300)], "the empty one never reached the FreeBank node");
}

/// An encrypted wallet whose passphrase walletpassphrasechange moves from the first to the second.
/// A wallet with passphrase `pass` and HD seed `hd` (getwalletinfo's hdmasterkeyid).
fn passphrase_node(pass: &str, hd: &str) -> (FreeBankClient, Arc<Mutex<String>>) {
    let current = Arc::new(Mutex::new(pass.to_string()));
    let cur = current.clone();
    let hd = hd.to_string();
    let (c, _) = stub::serve(move |m, p| match m {
        "getwalletinfo" => Ok(json!({"unlocked_until": 0, "hdmasterkeyid": hd})),
        "walletpassphrasechange" | "walletpassphrase" if p[0] != json!(*cur.lock().unwrap()) => {
            Err((-14, "Error: The wallet passphrase entered was incorrect.".into()))
        }
        "walletpassphrasechange" => {
            *cur.lock().unwrap() = p[1].as_str().unwrap().to_string();
            Ok(Value::Null)
        }
        "walletpassphrase" | "walletlock" => Ok(Value::Null),
        _ => Err((-32601, "Method not found".into())),
    });
    (c, current)
}

#[tokio::test]
async fn changing_the_passphrase_never_unlocks() {
    // Checking the current passphrase is walletpassphrasechange's job: no walletpassphrase, so no
    // relock timer, whether the words' copy opens or not.
    let d = temp("nounlock");
    saved_words(&d, "something else", QUICK);
    let (mut c, calls) = stub::serve(|m, p| match m {
        "getwalletinfo" => Ok(json!({"unlocked_until": 0})),
        "walletpassphrasechange" if p[0] == json!("old horse") => Ok(Value::Null),
        "walletpassphrasechange" => Err((-14, "Error: The wallet passphrase entered was incorrect.".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    assert_eq!(change_passphrase(&d, &mut c, z("typo"), z("new horse"), &[]).await.unwrap_err(), "That isn't your current passphrase.");
    assert_eq!(change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.unwrap().seed_file, "kept");
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m != "walletpassphrase"));
    std::fs::remove_dir_all(&d).unwrap();
}

fn z(s: &str) -> Zeroizing<String> {
    Zeroizing::new(s.to_string())
}

/// A wallet of another seed under the words' passphrase: once the words take a new one, it keeps the old one and no
/// longer shares the words' passphrase, so Settings › Security's line goes. A change that leaves the words' copy as it
/// was keeps the mark.
#[tokio::test]
async fn a_new_passphrase_for_the_words_ends_the_shared_passphrase_line() {
    let d = temp("change-same-pass");
    let (_e, id) = saved_words(&d, "old horse", seed::KDF);
    let (mut c, _node_pass) = passphrase_node("old horse", &seed::key_id_hex(&id));
    super::note_same_pass(&d, "shop", true);
    assert!(change_passphrase(&d, &mut c, z("old hors"), z("new horse"), &[]).await.is_err());
    assert_eq!(Record::load(&d).same_pass, vec!["shop".to_string()], "nothing changed: the mark stays");
    assert_eq!(change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.unwrap().seed_file, "updated");
    assert!(Record::load(&d).same_pass.is_empty());
}

#[tokio::test]
async fn changing_the_passphrase_reseals_the_words() {
    let d = temp("change");
    let (e, id) = saved_words(&d, "old horse", seed::KDF);
    let (mut c, node_pass) = passphrase_node("old horse", &seed::key_id_hex(&id));

    // Wrong current passphrase: nothing changes, nothing is left behind.
    let err = change_passphrase(&d, &mut c, z("old hors"), z("new horse"), &[]).await.unwrap_err();
    assert_eq!(err, "That isn't your current passphrase.");
    assert_eq!(*node_pass.lock().unwrap(), "old horse");
    assert!(!d.join("wallet/seed.enc.new").exists());
    assert!(change_passphrase(&d, &mut c, z("old horse"), z("old horse"), &[]).await.is_err());
    assert!(change_passphrase(&d, &mut c, z("old horse"), z(""), &[]).await.is_err());

    let r = change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.unwrap();
    assert_eq!(r, ops::Changed { seed_file: "updated", note: None });
    assert_eq!(*node_pass.lock().unwrap(), "new horse");
    let (opened, oid) = open_saved(&d, "new horse").unwrap();
    assert_eq!((*opened, oid), (*e, id));
    assert!(open_saved(&d, "old horse").unwrap_err().contains("doesn't open"));
    let names: Vec<String> = std::fs::read_dir(d.join("wallet")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["seed.enc".to_string()]);
    // The words not confirmed: the wallet took the new passphrase, not the words' key (crate::wallet_pass).
    assert!(Record::load(&d).wallet_key_at.is_none());

    // Confirmed, the next change moves it to the words' key, which a later change keeps.
    let mut r = Record::load(&d);
    r.seed_id = Some(seed::key_id_hex(&id));
    r.words_confirmed_at = Some(1);
    r.save(&d).unwrap();
    let key = crate::wallet_pass::key(&e, 0);
    assert_eq!(change_passphrase(&d, &mut c, z("new horse"), z("third horse"), &[]).await.unwrap().seed_file, "updated");
    assert_eq!(*node_pass.lock().unwrap(), *key);
    let rec = Record::load(&d);
    assert!(rec.wallet_key_at.is_some() && rec.key_seed_id == Some(seed::key_id_hex(&id)));
    assert_eq!(change_passphrase(&d, &mut c, z("third horse"), z("fourth horse"), &[]).await.unwrap().seed_file, "updated");
    assert_eq!(*node_pass.lock().unwrap(), *key, "it keeps the key");
    assert!(open_saved(&d, "fourth horse").is_ok());
    std::fs::remove_dir_all(&d).unwrap();
}

/// The wallet folder is the one the FreeBank node reads: walletdir= when the conf sets it, else wallets/, else the data
/// folder.
#[test]
fn the_wallet_folder_follows_walletdir() {
    let d = temp("walletdir-conf");
    assert_eq!(super::wallet_dir(&d), d);
    std::fs::create_dir_all(d.join("wallets")).unwrap();
    assert_eq!(super::wallet_dir(&d), d.join("wallets"));
    let elsewhere = d.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(d.join("freebank.conf"), format!("server=1\nwalletdir={}\n", elsewhere.display())).unwrap();
    assert_eq!(super::wallet_dir(&d), elsewhere);
    assert_eq!(super::default_wallet(&d), elsewhere.join("wallet.dat"));
    std::fs::remove_dir_all(&d).unwrap();
}

/// A failed change removes the new copy of the words only when it wrote that copy and the FreeBank node refused:
/// an earlier copy, or one the node may have acted on, stays.
#[tokio::test]
async fn a_failed_change_keeps_a_copy_it_didnt_write_or_the_node_may_have_used() {
    let d = temp("changekeep");
    let (_e, id) = saved_words(&d, "old horse", QUICK);
    let pending = d.join("wallet/seed.enc.new");
    // A typo, with an earlier call's copy left beside the words: this call wrote nothing, so the copy stays.
    std::fs::write(&pending, b"an earlier call's copy").unwrap();
    let (mut c, _) = passphrase_node("old horse", &seed::key_id_hex(&id));
    assert_eq!(change_passphrase(&d, &mut c, z("old hors"), z("new horse"), &[]).await.unwrap_err(), "That isn't your current passphrase.");
    assert_eq!(std::fs::read(&pending).unwrap(), b"an earlier call's copy");
    std::fs::remove_file(&pending).unwrap();
    // The node took the change and the answer never came: the new copy, written by this call, stays.
    let hd = seed::key_id_hex(&id);
    let (mut c, _) = stub::serve(move |m, _| match m {
        "getwalletinfo" => Ok(json!({"unlocked_until": 0, "hdmasterkeyid": hd})),
        "walletpassphrasechange" => Err((stub::HANG_UP, String::new())),
        _ => Err((-32601, "Method not found".into())),
    });
    assert!(change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.is_err());
    assert!(pending.exists(), "the copy under the passphrase the node may now hold");
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn a_wallet_of_another_seed_under_the_words_passphrase() {
    // The words open with the passphrase typed, but the wallet isn't theirs: only the wallet changes, and it stops
    // being listed as sharing the words' passphrase.
    let d = temp("otherseed");
    saved_words(&d, "old horse", QUICK);
    let (mut c, node_pass) = passphrase_node("old horse", &"22".repeat(20));
    super::note_same_pass(&d, "wallet.dat", true);
    let r = change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.unwrap();
    assert_eq!(r.seed_file, "kept");
    assert!(r.note.unwrap().starts_with("This wallet now has a passphrase of its own."));
    assert_eq!(*node_pass.lock().unwrap(), "new horse");
    assert!(open_saved(&d, "old horse").is_ok(), "the words keep theirs");
    assert!(Record::load(&d).same_pass.is_empty());
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn a_node_that_refuses_the_change_leaves_the_words_alone() {
    let d = temp("refuse");
    // The wallet is the words' own (its hdmasterkeyid is theirs), so the change writes the words' new copy before it
    // asks the node, and the refusal must take that copy away.
    let (_, id) = saved_words(&d, "old horse", QUICK);
    let hd = seed::key_id_hex(&id);
    let before = std::fs::read(seed::seed_path(&d)).unwrap();
    let (mut c, _) = stub::serve(move |m, _| match m {
        "getwalletinfo" => Ok(json!({"unlocked_until": 0, "hdmasterkeyid": hd})),
        "walletpassphrasechange" => Err((-4, "Error: The wallet could not be changed.".into())),
        _ => Err((-32601, "Method not found".into())),
    });
    assert!(change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.is_err());
    assert_eq!(std::fs::read(seed::seed_path(&d)).unwrap(), before);
    assert!(!d.join("wallet/seed.enc.new").exists());
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn changing_without_saved_words_or_with_words_under_another_passphrase() {
    let d = temp("nowords");
    let (mut c, _) = passphrase_node("old horse", "aa");
    let r = change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &[]).await.unwrap();
    assert_eq!(r.seed_file, "none");
    // The words were saved under another passphrase: the wallet's still changes, the copy stays.
    saved_words(&d, "something else", QUICK);
    let r = change_passphrase(&d, &mut c, z("new horse"), z("third horse"), &[]).await.unwrap();
    assert_eq!(r.seed_file, "kept");
    assert!(r.note.unwrap().contains("saved under a different one"));
    assert!(open_saved(&d, "something else").is_ok());
    // An unencrypted wallet has no passphrase to change.
    let (mut plain, _) = stub::serve(|m, _| match m {
        "getwalletinfo" => Ok(json!({"txcount": 0})),
        _ => Err((-32601, "Method not found".into())),
    });
    assert!(change_passphrase(&d, &mut plain, z("a"), z("b"), &[]).await.unwrap_err().contains("no passphrase yet"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_change_stopped_half_way_is_finished_on_the_next_open() {
    let d = temp("halfway");
    let (e, id) = saved_words(&d, "old horse", QUICK);
    // The new copy was written, the node took the new passphrase, the swap didn't happen.
    let path = seed::seed_path(&d);
    std::fs::write(path.with_file_name("seed.enc.new"), seed::seal(&e, &id, "new horse", QUICK).unwrap()).unwrap();
    assert!(open_saved(&d, "old horse").is_ok(), "the old one still opens with the old passphrase");
    let (opened, _) = open_saved(&d, "new horse").unwrap();
    assert_eq!(*opened, *e);
    assert!(!path.with_file_name("seed.enc.new").exists(), "swapped in");
    assert!(open_saved(&d, "new horse").is_ok());
    let empty = temp("nofile");
    assert!(open_saved(&empty, "x").unwrap_err().contains("no recovery words saved"));
    std::fs::remove_dir_all(&d).unwrap();
    std::fs::remove_dir_all(&empty).unwrap();
}

#[tokio::test]
async fn reveal_needs_the_passphrase() {
    let d = temp("reveal");
    let (e, id) = saved_words(&d, "pass horse", QUICK);
    let hd = seed::key_id_hex(&id);
    let (mut c, _) = stub::serve(move |m, _| match m {
        "getwalletinfo" => Ok(json!({"hdmasterkeyid": hd, "unlocked_until": 0})),
        "getblockchaininfo" => Ok(json!({"chain": "main"})),
        _ => Err((-32601, "Method not found".into())),
    });
    assert!(ops::reveal(&d, &mut c, z("wrong"), "words").await.unwrap_err().contains("doesn't open"));
    assert!(ops::reveal(&d, &mut c, z(""), "words").await.is_err());
    assert!(ops::reveal(&d, &mut c, z("pass horse"), "private keys").await.is_err());
    let w = ops::reveal(&d, &mut c, z("pass horse"), "words").await.unwrap();
    assert_eq!(w.words.as_ref().unwrap().join(" "), seed::words(&e).join(" "));
    assert_eq!((w.xprv.is_none(), w.matches_wallet), (true, Some(true)));
    let x = ops::reveal(&d, &mut c, z("pass horse"), "xprv").await.unwrap();
    let hd_seed = seed::freebank_hd_seed(&e).unwrap();
    assert_eq!(x.xprv.as_deref(), Some(seed::master_xprv(&hd_seed, Chain::Main).unwrap().as_str()));
    assert!(x.words.is_none());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn backup_files_are_looked_at_before_restoring() {
    use crate::security::test_bdb;
    let page = test_bdb(&[]);
    assert_eq!(ops::inspect(&page).unwrap(), (None, false));
    let enc = test_bdb(&[(b"\x04mkey\x01\x00\x00\x00", b"m"), (b"\x07hdchain", b"h")]);
    assert_eq!(ops::inspect(&enc).unwrap(), (Some(true), true));
    let plain = test_bdb(&[(b"\x03key\x21\x02", b"k")]);
    assert_eq!(ops::inspect(&plain).unwrap(), (Some(false), false));
    // "ckey" (an encrypted key) isn't "key".
    let ckey = test_bdb(&[(b"\x04ckey\x21\x02", b"c")]);
    assert_eq!(ops::inspect(&ckey).unwrap().0, None);
    // Bytes inside a record's value never count: a payment can carry any (an OP_RETURN pushing "mkey").
    let planted = test_bdb(&[(b"\x03key\x21\x02", b"k"), (b"\x02tx\xaa", b"\x6a\x04mkey\x07hdchain")]);
    assert_eq!(ops::inspect(&planted).unwrap(), (Some(false), false));
    let planted_only = test_bdb(&[(b"\x02tx\xaa", b"\x6a\x04mkey\x07hdchain")]);
    assert_eq!(ops::inspect(&planted_only).unwrap(), (None, false), "no record says so");
    assert!(ops::inspect(&page[..4000]).unwrap_err().contains("too small"));
    let mut not_bdb = page.clone();
    not_bdb[12] = 0;
    assert!(ops::inspect(&not_bdb).is_err());

    let d = temp("upload");
    let f = ops::take_upload(&d, &enc).unwrap();
    assert_eq!((f.size, f.encrypted, f.hd), (8192, Some(true), true));
    assert!(ops::claim_upload("nope").is_err());
    let path = ops::claim_upload(&f.token).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), enc);
    assert!(path.starts_with(ops::upload_dir(&d)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(ops::claim_upload(&f.token).is_err(), "once");
    // Put back after a job that didn't start: it can be claimed again, once.
    ops::put_upload_back(&f.token, path.clone());
    assert_eq!(ops::claim_upload(&f.token).unwrap(), path);
    assert!(ops::claim_upload(&f.token).is_err());
    // A newer upload replaces an older one, whose copy goes.
    let a = ops::take_upload(&d, &page).unwrap();
    let b = ops::take_upload(&d, &plain).unwrap();
    assert!(ops::claim_upload(&a.token).is_err());
    assert_eq!(std::fs::read(ops::claim_upload(&b.token).unwrap()).unwrap(), plain);
    assert!(ops::take_upload(&d, b"short").is_err());
    // Copies nobody restored (an earlier run of the app) go; the pending one stays.
    std::fs::write(ops::upload_dir(&d).join("upload-0000000000000001.dat"), b"stale").unwrap();
    let pending = ops::take_upload(&d, &page).unwrap();
    std::fs::write(ops::upload_dir(&d).join("upload-0000000000000002.dat"), b"stale").unwrap();
    ops::forget_uploads(&d);
    let left: Vec<PathBuf> = std::fs::read_dir(ops::upload_dir(&d)).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(left, vec![ops::claim_upload(&pending.token).unwrap()]);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_replaced_wallet_moves_beside_the_data_folder() {
    let base = temp("aside");
    let datadir = base.join(".freebank");
    std::fs::create_dir_all(&datadir).unwrap();
    let mut w = vec![0u8; 4096];
    w[12..16].copy_from_slice(&0x0005_3162u32.to_le_bytes());
    std::fs::write(datadir.join("wallet.dat"), &w).unwrap();
    let moved = job::move_wallet_aside(&datadir, &datadir.join("wallet.dat")).unwrap();
    assert!(!datadir.join("wallet.dat").exists());
    assert_eq!(std::fs::read(&moved).unwrap(), w);
    let dir = moved.parent().unwrap();
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    // <datadir>.old-<local date and time>, the way setup moves a data folder aside, so Back up and Obliterate see it.
    let stamp = name.strip_prefix(".freebank.old-").unwrap();
    assert!(matches!(crate::node::aside_order(stamp), Some((true, _, 1))), "{}", name);
    assert!(moved.file_name().unwrap().to_string_lossy().starts_with("wallet.dat.old-"));
    // The node's folder no longer counts it as one of its wallets (Back up while running needs one).
    assert!(crate::node::wallet_files(&datadir).is_empty());
    assert_eq!(crate::node::wallet_files(dir), vec![moved.clone()]);
    // A second one in the same second gets its own folder.
    std::fs::write(datadir.join("wallet.dat"), &w).unwrap();
    let again = job::move_wallet_aside(&datadir, &datadir.join("wallet.dat")).unwrap();
    assert_ne!(again.parent(), moved.parent());
    let again_name = again.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    assert!(crate::node::aside_stamp(again_name.strip_prefix(".freebank.old-").unwrap()), "{}", again_name);
    std::fs::remove_dir_all(&base).unwrap();
}

/// A wallet with coins on an old seed's addresses, on the current seed's, an imported key's, and one
/// it can't spend.
fn move_node(unlocked: bool, mempool_bytes: u64, twist: bool) -> (FreeBankClient, stub::Calls) {
    move_node_to(unlocked, mempool_bytes, twist, "Xto")
}

/// move_node, with `to` the new address the node gives.
fn move_node_to(unlocked: bool, mempool_bytes: u64, twist: bool, to: &'static str) -> (FreeBankClient, stub::Calls) {
    stub::serve(move |m, p| match m {
        "getwalletinfo" => Ok(json!({"hdmasterkeyid": "new", "unlocked_until": if unlocked { 99 } else { 0 }})),
        "listunspent" => {
            if *p != json!([0, 9_999_999, [], false]) {
                return Err((-8, "unexpected listunspent arguments".into()));
            }
            Ok(json!([
                {"txid": "t1", "vout": 0, "address": "Xold1", "amount": 1.5, "spendable": true},
                {"txid": "t2", "vout": 1, "address": "Xold2", "amount": 0.25, "spendable": true},
                {"txid": "t3", "vout": 0, "address": "Xnew1", "amount": 2.0, "spendable": true},
                {"txid": "t4", "vout": 0, "address": "Xwatch", "amount": 9.0, "spendable": false},
                {"txid": "t5", "vout": 2, "address": "Ximported", "amount": 0.01, "spendable": true}
            ]))
        }
        "getaddressinfo" => Ok(match p[0].as_str().unwrap() {
            "Xold1" | "Xold2" => json!({"ismine": true, "hdmasterkeyid": "old"}),
            "Xnew1" | "Xto" => json!({"ismine": true, "hdmasterkeyid": "new"}),
            // The seed's key id, but not this wallet's to spend (a watched address).
            "Xwatched" => json!({"ismine": false, "iswatchonly": true, "hdmasterkeyid": "new"}),
            _ => json!({"ismine": true}),
        }),
        "listmynotes" => Ok(json!([{"house_id": 1}])),
        "getnewaddress" => Ok(json!(to)),
        "createrawtransaction" => Ok(json!("raw")),
        "getmempoolinfo" => Ok(json!({"size": 10, "bytes": mempool_bytes})),
        "estimatesmartfee" => Ok(json!({"feerate": 0.00004321, "blocks": 2})),
        "fundrawtransaction" => Ok(json!({"hex": "funded", "fee": 0.00000500, "changepos": -1})),
        "decoderawtransaction" => Ok(json!({
            "vin": [{"txid": "t1", "vout": 0}, {"txid": "t2", "vout": 1}, {"txid": "t5", "vout": 2}],
            "vout": [{"value": if twist { 1.0 } else { 1.75999500 }, "scriptPubKey": {"addresses": ["Xto"]}}]
        })),
        "signrawtransactionwithwallet" => Ok(json!({"hex": "signed", "complete": true})),
        "sendrawtransaction" => Ok(json!("f".repeat(64))),
        _ => Err((-32601, "Method not found".into())),
    })
}

#[tokio::test]
async fn coins_move_to_one_new_address() {
    let (mut c, calls) = move_node(true, 1_000, false);
    let plan = move_plan(&mut c).await.unwrap();
    assert_eq!(plan, ops::MovePlan { coins: 3, total_sats: 176_000_000, later: 0, has_notes: true });
    calls.lock().unwrap().clear();

    let m = move_coins(&mut c).await.unwrap();
    assert_eq!(m, ops::Moved { txid: "f".repeat(64), coins: 3, sent_sats: 175_999_500, fee_sats: 500, to: "Xto".into(), later: 0 });
    let calls = calls.lock().unwrap().clone();
    let get = |name: &str| calls.iter().find(|(m, _)| m == name).map(|(_, p)| p.clone()).unwrap();
    // The old seed's coins and the imported one, not the new seed's or the unspendable one, all of
    // it to one output, in exact decimals.
    assert_eq!(
        get("createrawtransaction"),
        json!([[{"txid": "t1", "vout": 0}, {"txid": "t2", "vout": 1}, {"txid": "t5", "vout": 2}], {"Xto": "1.76000000"}])
    );
    // The fee comes out of the amount, at 1 sat/vB while the mempool is under a block.
    assert_eq!(get("fundrawtransaction"), json!(["raw", {"subtractFeeFromOutputs": [0], "feeRate": "0.00001000"}]));
    assert_eq!(get("sendrawtransaction"), json!(["signed"]));
    assert!(calls.iter().all(|(m, _)| m != "estimatesmartfee"));
}

#[tokio::test]
async fn a_busy_mempool_pays_the_estimate() {
    let (mut c, calls) = move_node(true, 2_500_000, false);
    move_coins(&mut c).await.unwrap();
    let fund = calls.lock().unwrap().iter().find(|(m, _)| m == "fundrawtransaction").unwrap().1.clone();
    assert_eq!(fund[1]["feeRate"], json!("0.00004321"));
}

#[tokio::test]
async fn a_locked_wallet_is_asked_to_unlock_before_anything_is_made() {
    let (mut c, calls) = move_node(false, 1_000, false);
    let e = move_coins(&mut c).await.unwrap_err();
    assert!(e.starts_with("RPC error -13: "), "{}", e);
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m == "getwalletinfo"), "no address made");
}

#[tokio::test]
async fn a_transaction_that_isnt_what_was_asked_for_is_never_signed() {
    let (mut c, calls) = move_node(true, 1_000, true);
    assert!(move_coins(&mut c).await.unwrap_err().contains("different transaction"));
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m != "signrawtransactionwithwallet" && m != "sendrawtransaction"));
}

#[tokio::test]
async fn coins_move_only_to_an_address_this_wallet_owns() {
    let (mut c, calls) = move_node_to(true, 1_000, false, "Xwatched");
    assert!(move_coins(&mut c).await.unwrap_err().contains("nothing was moved"));
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m != "signrawtransactionwithwallet" && m != "sendrawtransaction"));
}

#[tokio::test]
async fn nothing_to_move() {
    let (mut c, _) = stub::serve(|m, _| match m {
        "getwalletinfo" => Ok(json!({"hdmasterkeyid": "new", "unlocked_until": 99})),
        "listunspent" => Ok(json!([{"txid": "t3", "vout": 0, "address": "Xnew1", "amount": 2.0, "spendable": true}])),
        "getaddressinfo" => Ok(json!({"ismine": true, "hdmasterkeyid": "new"})),
        "listmynotes" => Ok(json!([])),
        _ => Err((-32601, "Method not found".into())),
    });
    assert_eq!(move_plan(&mut c).await.unwrap(), ops::MovePlan { coins: 0, total_sats: 0, later: 0, has_notes: false });
    assert!(move_coins(&mut c).await.unwrap_err().starts_with("Nothing to move"));
}

/// v0.7.5, eCash's mainnet while FreeBank isn't open: the wallet is sealed with no FreeBank node, under the key id of
/// the words' FreeBank HD seed (so FreeBank's wallet takes the same words when it opens), once, and only there.
#[tokio::test]
async fn an_ecash_only_wallet_is_sealed_without_a_node() {
    use super::commands::ecash_only_wallet_in;
    let d = temp("ecash-only");
    std::fs::create_dir_all(&d).unwrap();
    // Not on a network where FreeBank is open.
    let e = ecash_only_wallet_in(&d, &crate::network::EASYNET, "pass one".into(), None, None, None).await.unwrap_err();
    assert!(e.contains("FreeBank is open"), "{e}");
    // New words: sealed, and held once for the words screen.
    ecash_only_wallet_in(&d, &crate::network::MAINNET, "pass one".into(), None, None, None).await.unwrap();
    let file = crate::seed::read_file(&crate::seed::seed_path(&d)).unwrap().unwrap();
    let (entropy, id) = crate::seed::open(&file, "pass one").unwrap();
    assert_eq!(id, crate::seed::key_id(&*crate::seed::freebank_hd_seed(&entropy).unwrap()).unwrap());
    let shown = super::job::take_words().expect("the new words, once");
    assert_eq!(shown.to_vec(), crate::seed::words(&entropy).to_vec());
    assert!(super::job::take_words().is_none());
    // Only once: a second wallet here is refused, and the first stays.
    let e = ecash_only_wallet_in(&d, &crate::network::MAINNET, "pass two".into(), None, None, None).await.unwrap_err();
    assert!(e.contains("already has a wallet"), "{e}");
    assert!(crate::seed::open(&crate::seed::read_file(&crate::seed::seed_path(&d)).unwrap().unwrap(), "pass one").is_ok());
    // Typed words: those words, recorded as confirmed.
    let d2 = temp("ecash-only-typed");
    std::fs::create_dir_all(&d2).unwrap();
    let words = crate::seed::words(&entropy).join(" ");
    ecash_only_wallet_in(&d2, &crate::network::MAINNET, "pass three".into(), Some(words), None, None).await.unwrap();
    let (e2, _) = crate::seed::open(&crate::seed::read_file(&crate::seed::seed_path(&d2)).unwrap().unwrap(), "pass three").unwrap();
    assert_eq!(*e2, *entropy);
    assert!(super::job::take_words().is_none(), "typed words aren't shown back");
    // A seed file that can't be read (damaged) isn't a dead end: new words go in, and the file is kept aside.
    let d3 = temp("ecash-only-damaged");
    std::fs::create_dir_all(d3.join("wallet")).unwrap();
    std::fs::write(crate::seed::seed_path(&d3), b"not a seed file").unwrap();
    ecash_only_wallet_in(&d3, &crate::network::MAINNET, "pass four".into(), None, None, None).await.unwrap();
    assert!(crate::seed::open(&crate::seed::read_file(&crate::seed::seed_path(&d3)).unwrap().unwrap(), "pass four").is_ok());
    let kept = std::fs::read_dir(d3.join("wallet")).unwrap().filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("seed.enc.old-")).count();
    assert_eq!(kept, 1, "the damaged file is kept aside, not deleted");
    let _ = super::job::take_words();
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&d2);
    let _ = std::fs::remove_dir_all(&d3);
}

/// A node with several wallets: the main one at "/", others at "/wallet/<name>". Each has an HD seed (getwalletinfo's
/// hdmasterkeyid) and a passphrase that walletpassphrase and walletpassphrasechange check, as Core does. Give
/// (name, hd, passphrase), "" naming the main wallet; the passphrases are shared so a test can look at them.
type Passes = Arc<Mutex<std::collections::HashMap<String, String>>>;
fn wallets_node(wallets: &[(&str, &str, &str)]) -> (FreeBankClient, stub::Calls, Passes) {
    let passes: Passes = Arc::new(Mutex::new(wallets.iter().map(|(n, _, p)| (n.to_string(), p.to_string())).collect()));
    let hds: std::collections::HashMap<String, String> = wallets.iter().map(|(n, h, _)| (n.to_string(), h.to_string())).collect();
    let ps = passes.clone();
    let (c, calls) = stub::serve_paths(move |path, m, p| {
        let name = path.strip_prefix("/wallet/").unwrap_or("").to_string();
        let mut ps = ps.lock().unwrap();
        let Some(cur) = ps.get(&name).cloned() else {
            return Err((-18, "Requested wallet does not exist or is not loaded".into()));
        };
        match m {
            "getwalletinfo" => Ok(json!({
                "walletname": if name.is_empty() { "wallet.dat" } else { name.as_str() },
                "hdmasterkeyid": hds[&name],
                "unlocked_until": 0,
            })),
            "walletpassphrase" if p[0] == json!(cur) => Ok(Value::Null),
            "walletpassphrasechange" if p[0] == json!(cur) => {
                ps.insert(name, p[1].as_str().unwrap().to_string());
                Ok(Value::Null)
            }
            "walletpassphrase" | "walletpassphrasechange" => Err((-14, "Error: The wallet passphrase entered was incorrect.".into())),
            "walletlock" => Ok(Value::Null),
            _ => Err((-32601, "Method not found".into())),
        }
    });
    (c, calls, passes)
}

fn hd_id(e: &seed::Entropy, index: u32) -> String {
    let hd = if index == 0 { seed::freebank_hd_seed(e) } else { seed::hd_seed_at(e, index) };
    seed::key_id_hex(&seed::key_id(&hd.unwrap()).unwrap())
}

fn confirmed(d: &Path, e: &seed::Entropy) {
    let mut r = Record::load(d);
    r.seed_id = Some(hd_id(e, 0));
    r.words_confirmed_at = Some(1);
    r.save(d).unwrap();
}

/// A wallet the words made (words-<i>) sits on those words' key. Other words saved later (restored, or new) leave it
/// openable: FreeBank's copy of the earlier words, kept beside the new copy, gives its key, with the passphrase it was
/// saved under.
#[tokio::test]
async fn a_wallet_from_earlier_words_still_opens_after_other_words_are_saved() {
    let d = temp("earlier-words");
    let (w1, _) = saved_words(&d, "old horse", QUICK);
    confirmed(&d, &w1);
    let k1 = crate::wallet_pass::key(&w1, 1);
    let (c, _, _) = wallets_node(&[("", &hd_id(&w1, 0), "old horse"), ("words-1", &hd_id(&w1, 1), &k1)]);
    let mut w = c.for_main();
    w.set_wallet(Some("words-1".into()));
    let guard = RelockGuard::default();
    assert_eq!(*unlock(&mut w, &guard, Some(&d), "old horse", 5).await.unwrap(), *k1, "on its key before");

    // Other words typed in, under the same passphrase.
    let w2 = seed::new_entropy();
    let id2 = seed::key_id(&seed::freebank_hd_seed(&w2).unwrap()).unwrap();
    super::job::save_words(&d, &w2, &id2, "old horse", true).await.unwrap();
    assert_eq!(*unlock(&mut w, &guard, Some(&d), "old horse", 5).await.unwrap(), *k1, "still opens, with the earlier words' key");

    // Other words again, under a new passphrase (a restore into a new wallet): the earlier words' passphrase opens it.
    let w3 = seed::new_entropy();
    let id3 = seed::key_id(&seed::freebank_hd_seed(&w3).unwrap()).unwrap();
    super::job::save_words(&d, &w3, &id3, "new horse", true).await.unwrap();
    assert_eq!(*unlock(&mut w, &guard, Some(&d), "old horse", 5).await.unwrap(), *k1);
    assert_eq!(unlock(&mut w, &guard, Some(&d), "new horse", 5).await.unwrap_err(), WRONG_PASSPHRASE);
    std::fs::remove_dir_all(&d).unwrap();
}

/// A passphrase change moves every wallet the words made, not only the main one: one still on the old passphrase
/// takes its key once the words are confirmed, else the new passphrase. Each opens with the new passphrase after.
#[tokio::test]
async fn a_passphrase_change_moves_every_wallet_from_the_words() {
    for words_confirmed in [false, true] {
        let d = temp("change-words-wallets");
        let (e, _) = saved_words(&d, "old horse", QUICK);
        if words_confirmed {
            confirmed(&d, &e);
        }
        let (k0, k1, k2) = (crate::wallet_pass::key(&e, 0), crate::wallet_pass::key(&e, 1), crate::wallet_pass::key(&e, 2));
        let main_pass = if words_confirmed { k0.as_str() } else { "old horse" };
        // words-2 moved to its key already (when the words were confirmed); words-1 hasn't yet.
        let two = if words_confirmed { k2.as_str() } else { "old horse" };
        let (mut c, _, passes) = wallets_node(&[
            ("", &hd_id(&e, 0), main_pass),
            ("words-1", &hd_id(&e, 1), "old horse"),
            ("words-2", &hd_id(&e, 2), two),
        ]);
        let names = vec!["words-1".to_string(), "words-2".to_string()];
        assert_eq!(change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &names).await.unwrap().seed_file, "updated");
        let p = passes.lock().unwrap().clone();
        if words_confirmed {
            assert_eq!((p["words-1"].as_str(), p["words-2"].as_str()), (k1.as_str(), k2.as_str()), "on their keys");
            assert!(Record::load(&d).words_key_at.contains_key("words-1"), "its move is recorded");
        } else {
            assert_eq!((p["words-1"].as_str(), p["words-2"].as_str()), ("new horse", "new horse"));
        }
        let guard = RelockGuard::default();
        for n in &names {
            let mut w = c.for_main();
            w.set_wallet(Some(n.clone()));
            unlock(&mut w, &guard, Some(&d), "new horse", 5).await.unwrap_or_else(|e| panic!("{} opens: {}", n, e));
        }
        unlock(&mut c, &guard, Some(&d), "new horse", 5).await.unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }
}

/// A wallet set aside goes back across disks too (the data folder may be a disk of its own): copied, then the set-aside
/// one removed.
/// After a backup the node couldn't use: the wallet's place is named only when it isn't back, and a wallet back in
/// place whose node didn't start again is said to be back.
#[test]
fn a_wallet_put_back_is_named_only_when_it_isnt_back() {
    use super::job::{not_back_words, PutBack};
    let m = std::path::Path::new("/h/.freebank/aside-1/wallet.dat");
    let started = not_back_words("bad file", &PutBack::NotStarted("it didn't answer".into()), Some(m));
    assert_eq!(started, "Your FreeBank node couldn't use that backup (bad file). FreeBank put your wallet back, but couldn't start the FreeBank node again: it didn't answer");
    assert!(!started.contains("aside-1"));
    let not_back = not_back_words("bad file", &PutBack::NotBack("Couldn't move it.".into()), Some(m));
    assert!(not_back.ends_with("Couldn't move it. Your wallet is kept at /h/.freebank/aside-1/wallet.dat."), "{not_back}");
    let never_moved = not_back_words("bad file", &PutBack::NotBack("Couldn't remove it.".into()), None);
    assert!(never_moved.ends_with("couldn't put your wallet back: Couldn't remove it."), "{never_moved}");
}

#[test]
fn a_wallet_set_aside_goes_back_across_disks() {
    let d = temp("back-across");
    let (m, wallet) = (d.join("aside.dat"), d.join("wallet.dat"));
    std::fs::write(&m, b"the wallet").unwrap();
    let other_disk = |_: &Path, _: &Path| -> std::io::Result<()> { Err(std::io::Error::from_raw_os_error(18)) };
    super::job::move_back_with(&m, &wallet, &other_disk).unwrap();
    assert_eq!(std::fs::read(&wallet).unwrap(), b"the wallet");
    assert!(!m.exists());
    std::fs::remove_dir_all(&d).unwrap();
}

/// A wallet found on its key with no move recorded (a record that couldn't be written) gets its move recorded, and a
/// mark that it shares the words' passphrase, left from before its move, goes.
#[tokio::test]
async fn a_wallet_found_on_its_key_gets_its_move_recorded_and_loses_a_shared_passphrase_mark() {
    let d = temp("found-on-key");
    let (e, _) = saved_words(&d, "a horse", QUICK);
    confirmed(&d, &e);
    super::note_same_pass(&d, "words-1", true);
    let (k0, k1) = (crate::wallet_pass::key(&e, 0), crate::wallet_pass::key(&e, 1));
    let (mut c, _, _) = wallets_node(&[("", &hd_id(&e, 0), k0.as_str()), ("words-1", &hd_id(&e, 1), k1.as_str())]);
    let guard = RelockGuard::default();
    assert_eq!(*unlock(&mut c, &guard, Some(&d), "a horse", 5).await.unwrap(), *k0);
    let rec = Record::load(&d);
    assert!(rec.wallet_key_at.is_some() && rec.key_seed_id == Some(hd_id(&e, 0)), "main's move recorded");
    let mut w = c.for_main();
    w.set_wallet(Some("words-1".into()));
    assert_eq!(*unlock(&mut w, &guard, Some(&d), "a horse", 5).await.unwrap(), *k1);
    let rec = Record::load(&d);
    assert!(rec.words_key_at.contains_key("words-1"));
    assert!(rec.same_pass.is_empty(), "on its key, it doesn't share the passphrase");
    std::fs::remove_dir_all(&d).unwrap();
}

/// The main wallet's move to the words' key is timed for the seed that moved: a later move of the same seed keeps the
/// first time, another seed's gets its own, and new words clear it until they move.
#[tokio::test]
async fn a_move_to_the_words_key_is_timed_for_the_seed_that_moved() {
    let d = temp("key-times");
    super::note_wallet_key(&d, Some("aa"));
    let first = Record::load(&d).wallet_key_at.unwrap();
    let mut r = Record::load(&d);
    r.wallet_key_at = Some(first - 100);
    r.save(&d).unwrap();
    super::note_wallet_key(&d, Some("aa"));
    assert_eq!(Record::load(&d).wallet_key_at, Some(first - 100), "the first time for a seed stays");
    super::note_wallet_key(&d, Some("bb"));
    let rec = Record::load(&d);
    assert!(rec.wallet_key_at.unwrap() >= first && rec.key_seed_id.as_deref() == Some("bb"), "another seed's move: {rec:?}");
    let e = seed::new_entropy();
    let id = seed::key_id(&seed::freebank_hd_seed(&e).unwrap()).unwrap();
    super::job::save_words(&d, &e, &id, "a horse", false).await.unwrap();
    let rec = Record::load(&d);
    assert_eq!((rec.wallet_key_at, rec.key_seed_id), (None, None), "new words: the old words' move no longer stands");
    super::note_wallet_key(&d, Some(&seed::key_id_hex(&id)));
    let t = Record::load(&d).wallet_key_at;
    super::job::save_words(&d, &e, &id, "a horse", false).await.unwrap();
    assert_eq!(Record::load(&d).wallet_key_at, t, "the same words saved again keep it");
    std::fs::remove_dir_all(&d).unwrap();
}

/// A copy of other words beside the saved ones (a passphrase change stopped half way, then new words saved) is set
/// aside, never put in their place; saving new words sets aside any copy left too.
#[tokio::test]
async fn a_stale_copy_of_other_words_never_replaces_the_saved_ones() {
    let d = temp("stale-new");
    let (wb, idb) = saved_words(&d, "third horse", QUICK);
    let wa = seed::new_entropy();
    let ida = seed::key_id(&seed::freebank_hd_seed(&wa).unwrap()).unwrap();
    let pending = seed::seed_path(&d).with_file_name("seed.enc.new");
    std::fs::write(&pending, seed::seal(&wa, &ida, "second horse", QUICK).unwrap()).unwrap();
    assert!(open_saved(&d, "second horse").is_err());
    let (opened, oid) = open_saved(&d, "third horse").unwrap();
    assert_eq!((*opened, oid), (*wb, idb), "the saved words are still there");
    assert!(!pending.exists());
    let aside = |d: &Path| {
        std::fs::read_dir(d.join("wallet")).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("seed.enc.new.old-")).count()
    };
    assert_eq!(aside(&d), 1, "set aside, not deleted");
    std::fs::write(&pending, seed::seal(&wa, &ida, "second horse", QUICK).unwrap()).unwrap();
    let wc = seed::new_entropy();
    let idc = seed::key_id(&seed::freebank_hd_seed(&wc).unwrap()).unwrap();
    super::job::save_words(&d, &wc, &idc, "fourth horse", true).await.unwrap();
    assert!(!pending.exists());
    assert_eq!(aside(&d), 2, "both copies kept");
    assert!(open_saved(&d, "second horse").is_err());
    std::fs::remove_dir_all(&d).unwrap();
}

/// A words wallet the node can't change (it doesn't answer for it): nothing changes, the ones changed already go back.
#[tokio::test]
async fn a_passphrase_change_that_fails_part_way_changes_nothing() {
    let d = temp("change-part-way");
    let (e, _) = saved_words(&d, "old horse", QUICK);
    let before = std::fs::read(seed::seed_path(&d)).unwrap();
    let (mut c, _, passes) = wallets_node(&[("", &hd_id(&e, 0), "old horse"), ("words-1", &hd_id(&e, 1), "old horse")]);
    let names = vec!["words-1".to_string(), "words-3".to_string()];
    assert!(change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &names).await.is_err());
    let p = passes.lock().unwrap().clone();
    assert_eq!((p[""].as_str(), p["words-1"].as_str()), ("old horse", "old horse"));
    assert_eq!(std::fs::read(seed::seed_path(&d)).unwrap(), before);
    assert!(!d.join("wallet/seed.enc.new").exists());
    // The main wallet refuses (it isn't on that passphrase): words-1, changed first, goes back too.
    let (mut c, _, passes) = wallets_node(&[("", &hd_id(&e, 0), "other horse"), ("words-1", &hd_id(&e, 1), "old horse")]);
    let names = vec!["words-1".to_string()];
    let err = change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &names).await.unwrap_err();
    assert_eq!(err, "That isn't your current passphrase.");
    let p = passes.lock().unwrap().clone();
    assert_eq!((p[""].as_str(), p["words-1"].as_str()), ("other horse", "old horse"));
    assert_eq!(std::fs::read(seed::seed_path(&d)).unwrap(), before);
    assert!(!d.join("wallet/seed.enc.new").exists());
    std::fs::remove_dir_all(&d).unwrap();
}

/// After a passphrase change a wallet from earlier words opens with the new passphrase too: the earlier words' copy is
/// sealed again with it.
#[tokio::test]
async fn a_passphrase_change_carries_the_earlier_words_with_it() {
    let d = temp("change-earlier");
    let (w1, _) = saved_words(&d, "old horse", QUICK);
    confirmed(&d, &w1);
    let w2 = seed::new_entropy();
    let id2 = seed::key_id(&seed::freebank_hd_seed(&w2).unwrap()).unwrap();
    super::job::save_words(&d, &w2, &id2, "old horse", true).await.unwrap();
    let k1 = crate::wallet_pass::key(&w1, 1);
    let (mut c, _, passes) = wallets_node(&[("", &hd_id(&w2, 0), "old horse"), ("words-1", &hd_id(&w1, 1), &k1)]);
    let names = vec!["words-1".to_string()];
    change_passphrase(&d, &mut c, z("old horse"), z("new horse"), &names).await.unwrap();
    assert_eq!(passes.lock().unwrap()["words-1"], *k1, "it keeps its key");
    let mut w = c.for_main();
    w.set_wallet(Some("words-1".into()));
    assert_eq!(*unlock(&mut w, &RelockGuard::default(), Some(&d), "new horse", 5).await.unwrap(), *k1);
    std::fs::remove_dir_all(&d).unwrap();
}

/// A restored backup with a passphrase: it opens before the scan's first block and stays open (renewed) to its end,
/// so its keys top up as they turn out to be in use. It never scans locked: a passphrase that doesn't open it, or none,
/// says so; and one locked with words this computer hasn't got waits, unscanned, for its words.
#[tokio::test]
async fn a_restored_backup_opens_before_its_scan() {
    let d = temp("restored-scan");
    // A backup of this computer's wallet: FreeBank's words are its seed's.
    let (e, _) = saved_words(&d, "backup horse", QUICK);
    let backup_node = |hd: String| {
        // Locked (0) until the right passphrase opens it, then open until a set time; walletlock locks it again.
        let until = Arc::new(Mutex::new(0u64));
        stub::serve(move |m, p| match m {
            "getwalletinfo" => Ok(json!({"walletname": "wallet.dat", "hdmasterkeyid": hd, "unlocked_until": *until.lock().unwrap()})),
            "walletpassphrase" if p[0] == json!("backup horse") => {
                *until.lock().unwrap() = 2_000_000_000;
                Ok(Value::Null)
            }
            "walletpassphrase" => Err((-14, "Error: The wallet passphrase entered was incorrect.".into())),
            "getblockcount" => Ok(json!(3_000)),
            "rescanblockchain" => Ok(json!({"start_height": p[0], "stop_height": p[1]})),
            "walletlock" => {
                *until.lock().unwrap() = 0;
                Ok(Value::Null)
            }
            _ => Err((-32601, "Method not found".into())),
        })
    };
    let (mut c, calls) = backup_node(hd_id(&e, 0));
    let guard = RelockGuard::default();
    let opens = super::job::open_restored(&mut c, &guard, &d, Some("backup horse")).await.unwrap();
    assert_eq!(opens.as_deref().map(|s| s.as_str()), Some("backup horse"));
    rescan_renewing(&mut c, opens.as_deref().map(|o| (o.as_str(), &guard)), &Report::default(), Duration::ZERO).await.unwrap();
    let calls = calls.lock().unwrap().clone();
    let first_scan = calls.iter().position(|(m, _)| m == "rescanblockchain").unwrap();
    let first_unlock = calls.iter().position(|(m, p)| m == "walletpassphrase" && p[0] == json!("backup horse")).unwrap();
    assert!(first_unlock < first_scan, "{:?}", calls);
    let mut last = "";
    for (m, p) in calls.iter().filter(|(m, _)| m != "getwalletinfo") {
        if m == "rescanblockchain" {
            assert_eq!(last, "walletpassphrase", "renewed when due");
        }
        if m == "walletpassphrase" {
            assert_eq!(p[1], json!(UNLOCK_SECS));
        }
        last = m;
    }
    // A passphrase that doesn't open it.
    assert_eq!(super::job::open_restored(&mut c, &guard, &d, Some("typo")).await.unwrap_err(), WRONG_PASSPHRASE);
    // No passphrase given: this computer's words would open it with one, so it asks for it.
    assert_eq!(super::job::open_restored(&mut c, &guard, &d, None).await.unwrap_err(), super::job::BACKUP_NO_PASSPHRASE);
    assert_eq!(super::job::open_restored(&mut c, &guard, &d, Some("")).await.unwrap_err(), super::job::BACKUP_NO_PASSPHRASE);
    // Another computer's backup, which may be locked with its words' key: no passphrase opens it here, a typo or not,
    // and none given is the same. It waits for its words, never scanned locked.
    let (mut c, calls) = backup_node("33".repeat(20));
    assert_eq!(super::job::open_restored(&mut c, &guard, &d, Some("typo")).await.unwrap_err(), super::job::BACKUP_LOCKED);
    assert_eq!(super::job::open_restored(&mut c, &guard, &d, None).await.unwrap_err(), super::job::BACKUP_LOCKED);
    assert_eq!(rescan(&mut c, None, &Report::default()).await.unwrap_err(), super::job::SCAN_LOCKED);
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m != "rescanblockchain"), "never scanned locked");
    // A backup without a passphrase.
    let (mut c, calls) = stub::serve(|m, _| match m {
        "getwalletinfo" => Ok(json!({"walletname": "wallet.dat", "hdmasterkeyid": "33".repeat(20)})),
        _ => Err((-32601, "Method not found".into())),
    });
    assert!(super::job::open_restored(&mut c, &guard, &d, Some("backup horse")).await.unwrap().is_none());
    assert!(calls.lock().unwrap().iter().all(|(m, _)| m != "walletpassphrase"));
    std::fs::remove_dir_all(&d).unwrap();
}
