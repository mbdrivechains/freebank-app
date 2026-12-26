//! What the node's wallets open with (v0.7.20).
//!
//! A wallet the recovery words made (the main one, and `words-<i>`) is locked with a key the words give, not with the
//! passphrase typed. The passphrase opens FreeBank's copy of the words (seed.enc, under Argon2id); the key is 32 bytes
//! of HKDF-SHA256 over the words' entropy, under its own label and the wallet's index, as hex, so a key that leaks opens
//! one wallet. A copy of the wallet file then opens only through FreeBank with the passphrase, or with the words. The
//! key doesn't depend on the passphrase: changing the passphrase, or the Argon2 settings, reseals seed.enc and leaves
//! the wallet as it is.
//!
//! A wallet moves to its key (`walletpassphrasechange`, which also checks the passphrase) only once the user has shown
//! they have the words (`Record::words_confirmed_at` for the saved words' seed): before that, a backup the words alone
//! open could be lost with the computer. Until it moves, and for every other wallet (a file wallet, a wallet with no
//! words saved), the typed passphrase is what opens it. A wallet already on its key keeps opening with it.
//!
//! Saving other words (a restore, or new words) keeps the earlier copy beside the new one (seed.enc.old-<time>). A
//! `words-<i>` wallet the earlier words made stays on their key: that copy gives it, with the passphrase it opens with,
//! and a passphrase change seals it again with the new one (`recovery::ops::change_passphrase`).
//!
//! The key is never logged or shown; it is wiped when dropped.

use crate::seed;
use hkdf::Hkdf;
use serde_json::Value;
use sha2::Sha256;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// HKDF's label for the node wallets' key, followed by the wallet's index (4 bytes, big-endian); a new label would be a
/// new key.
const INFO: &[u8] = b"FreeBank node wallet passphrase v1";

/// The key the words give for their wallet `index` (0 for the main wallet, i for `words-<i>`).
pub fn key(entropy: &[u8; 32], index: u32) -> Zeroizing<String> {
    let mut info = INFO.to_vec();
    info.extend_from_slice(&index.to_be_bytes());
    let mut out = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, entropy).expand(&info, out.as_mut()).expect("32 bytes is a valid HKDF length");
    Zeroizing::new(hex::encode(&out[..]))
}

/// Which of `entropy`'s wallets the wallet `info` (its getwalletinfo) describes, if any: i for `words-<i>` with the
/// words' seed for i, 0 for any other name with the words' main seed.
pub fn words_index(entropy: &[u8; 32], info: &Value) -> Option<u32> {
    let id = info["hdmasterkeyid"].as_str()?;
    let named = info["walletname"].as_str().and_then(|n| n.strip_prefix("words-")).and_then(|i| i.parse::<u32>().ok());
    let hd = match named {
        Some(i) => seed::hd_seed_at(entropy, i),
        None => seed::freebank_hd_seed(entropy),
    };
    let ours = hd.and_then(|h| seed::key_id(&h)).map(|k| seed::key_id_hex(&k) == id).unwrap_or(false);
    ours.then_some(named.unwrap_or(0))
}

/// Whether the user has shown they have these words (three given back, or all typed in): the app's record says so for
/// their main seed.
pub fn words_confirmed(app_dir: &Path, entropy: &[u8; 32]) -> bool {
    let Ok(id) = seed::freebank_hd_seed(entropy).and_then(|h| seed::key_id(&h)) else {
        return false;
    };
    let r = crate::recovery::Record::load(app_dir);
    r.words_confirmed_at.is_some() && r.seed_id.as_deref() == Some(seed::key_id_hex(&id).as_str())
}

/// Whether FreeBank has a copy of the words saved: without one no wallet has a key.
pub fn words_saved(app_dir: &Path) -> bool {
    seed::seed_path(app_dir).exists()
}

/// What FreeBank's copy of the words says about a wallet, given the passphrase typed.
pub(crate) enum Saved {
    /// The copy opened, and the wallet is the words' own: its key, and whether it may move to it.
    Key { key: Zeroizing<String>, may_move: bool },
    /// The copy opened, but the wallet has another seed: it shares the words' passphrase.
    OtherSeed,
    /// No copy, or it doesn't open with this passphrase.
    No,
}

/// FreeBank's copies of earlier words, kept when other words were saved (seed.enc.old-<time>), newest first.
pub(crate) fn kept_copies(app_dir: &Path) -> Vec<PathBuf> {
    let path = seed::seed_path(app_dir);
    let Some(dir) = path.parent() else { return Vec::new() };
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with("seed.enc.old-"))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found.reverse();
    found
}

/// The earlier words in those copies that open with `pass`, one at a time (each takes Argon2id's fraction of a second):
/// (copy, entropy, key id). A copy that can't be read, or opens with another passphrase, is passed over.
pub(crate) fn kept_words<'a>(app_dir: &Path, pass: &'a str) -> impl Iterator<Item = (PathBuf, seed::Entropy, [u8; 20])> + 'a {
    kept_copies(app_dir).into_iter().filter_map(move |path| {
        let bytes = seed::read_file(&path).ok().flatten()?;
        let (entropy, id) = seed::open(&bytes, pass).ok()?;
        Some((path, entropy, id))
    })
}

/// What the saved words say about the wallet `info` describes, opened with `pass`. Opening the copy takes Argon2id's
/// fraction of a second, off the async threads.
pub(crate) async fn for_wallet(app_dir: &Path, pass: &str, info: &Value) -> Saved {
    if pass.is_empty() || !words_saved(app_dir) {
        return Saved::No;
    }
    let (dir, p, info) = (app_dir.to_path_buf(), Zeroizing::new(pass.to_string()), info.clone());
    tokio::task::spawn_blocking(move || {
        let current = crate::recovery::ops::open_saved(&dir, &p).ok();
        if let Some((entropy, _)) = &current {
            if let Some(i) = words_index(entropy, &info) {
                return Saved::Key { key: key(entropy, i), may_move: words_confirmed(&dir, entropy) };
            }
        }
        // A wallet earlier words made (words-<i>, before other words were saved): their kept copy gives its key. It
        // never moves to it (those aren't the confirmed words now), but one on it already keeps opening.
        if crate::recovery::is_words_wallet(info["walletname"].as_str()).is_some() {
            for (_, entropy, _) in kept_words(&dir, &p) {
                if let Some(i) = words_index(&entropy, &info) {
                    return Saved::Key { key: key(&entropy, i), may_move: false };
                }
            }
        }
        if current.is_some() {
            Saved::OtherSeed
        } else {
            Saved::No
        }
    })
    .await
    .unwrap_or(Saved::No)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entropy(b: u8) -> [u8; 32] {
        [b; 32]
    }

    #[test]
    fn the_key_is_fixed_by_the_words_and_the_wallet() {
        let k = key(&entropy(7), 0);
        assert_eq!(k.len(), 64);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(*k, *key(&entropy(7), 0), "the same words, the same key");
        assert_ne!(*k, *key(&entropy(8), 0), "other words, another key");
        assert_ne!(*k, *key(&entropy(7), 1), "another wallet of the same words, another key");
        // Pinned, so a change to the label or the derivation can't slip by: a wallet moved to the old key wouldn't
        // open with the new one.
        let mut expect = [0u8; 32];
        Hkdf::<Sha256>::new(None, &entropy(7)).expand(b"FreeBank node wallet passphrase v1\0\0\0\x01", &mut expect).unwrap();
        assert_eq!(*key(&entropy(7), 1), hex::encode(expect));
    }

    #[test]
    fn only_the_words_own_wallets_have_an_index() {
        let e = entropy(3);
        let main = seed::key_id_hex(&seed::key_id(&seed::freebank_hd_seed(&e).unwrap()).unwrap());
        let two = seed::key_id_hex(&seed::key_id(&seed::hd_seed_at(&e, 2).unwrap()).unwrap());
        assert_eq!(words_index(&e, &json!({"walletname": "wallet.dat", "hdmasterkeyid": main})), Some(0));
        assert_eq!(words_index(&e, &json!({"walletname": "", "hdmasterkeyid": main})), Some(0));
        assert_eq!(words_index(&e, &json!({"walletname": "words-2", "hdmasterkeyid": two})), Some(2));
        // words-2 named, main's seed: not the words' wallet 2.
        assert_eq!(words_index(&e, &json!({"walletname": "words-2", "hdmasterkeyid": main})), None);
        // Another seed (a file wallet, or one Setup hasn't given the words' seed yet).
        assert_eq!(words_index(&e, &json!({"walletname": "file-old", "hdmasterkeyid": "00".repeat(20)})), None);
        assert_eq!(words_index(&e, &json!({"walletname": "wallet.dat"})), None, "no HD seed");
        assert_eq!(words_index(&entropy(4), &json!({"walletname": "wallet.dat", "hdmasterkeyid": main})), None);
    }

    #[tokio::test]
    async fn the_key_needs_the_saved_words_and_their_passphrase() {
        let dir = std::env::temp_dir().join(format!("fb-wallet-pass-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let e = entropy(5);
        let hd = seed::freebank_hd_seed(&e).unwrap();
        let id = seed::key_id(&hd).unwrap();
        let info = json!({"walletname": "wallet.dat", "hdmasterkeyid": seed::key_id_hex(&id)});
        assert!(matches!(for_wallet(&dir, "pass", &info).await, Saved::No), "no words saved");
        let quick = seed::Kdf { m_kib: 64, t: 1, p: 1 };
        seed::write_private(&seed::seed_path(&dir), &seed::seal(&e, &id, "pass", quick).unwrap()).unwrap();
        match for_wallet(&dir, "pass", &info).await {
            Saved::Key { key: k, may_move } => assert!(*k == *key(&e, 0) && !may_move, "not confirmed yet"),
            _ => panic!("the words' wallet"),
        }
        let mut r = crate::recovery::Record::load(&dir);
        r.seed_id = Some(seed::key_id_hex(&id));
        r.words_confirmed_at = Some(1);
        r.save(&dir).unwrap();
        assert!(matches!(for_wallet(&dir, "pass", &info).await, Saved::Key { may_move: true, .. }), "confirmed");
        r.seed_id = Some("11".repeat(20));
        r.save(&dir).unwrap();
        assert!(matches!(for_wallet(&dir, "pass", &info).await, Saved::Key { may_move: false, .. }), "another seed confirmed");
        assert!(matches!(for_wallet(&dir, "other", &info).await, Saved::No), "another passphrase");
        assert!(matches!(for_wallet(&dir, "", &info).await, Saved::No));
        let other = json!({"walletname": "file-x", "hdmasterkeyid": "11".repeat(20)});
        assert!(matches!(for_wallet(&dir, "pass", &other).await, Saved::OtherSeed), "a wallet of another seed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
