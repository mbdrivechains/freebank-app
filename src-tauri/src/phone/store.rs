//! What the phone link keeps on disk, all under `<app data>/phone/`, each file mode 0600:
//! - `desktop.key`: the desktop static key D (32-byte scalar, hex);
//! - `nostr.key`: the desktop's Nostr key nD for the link over Nostr (v0.6.0; secp256k1, hex), never the user's own;
//! - `devices.json`: allowed phones (name, P_pub, added, last seen, daily limit, today's spend);
//! - `config.json`: the Nostr relays and the phone page's address (and, written before v0.6.8, the old relay's URL,
//!   no longer read);
//! - `held.json`: sends waiting for the desktop, and the notices owed to phones for held sends a
//!   restart cancelled;
//! - `sends.log`: one JSON line per phone send (sent, held, declined, failed, expired, cancelled).
//!
//! The wallet passphrase for phone sends is never among them: it lives only in memory.

use super::crypto;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The phone page, for pairing links over Nostr and Face ID (`rp.id` is its host).
pub const DEFAULT_PAGE: &str = "https://app.ecxfreebank.com";
/// The public Nostr relays the link over Nostr uses unless Settings says otherwise (the Truthcoin app's). One working
/// relay is enough.
pub const DEFAULT_NOSTR_RELAYS: [&str; 3] = ["wss://relay.damus.io", "wss://nos.lol", "wss://relay.primal.net"];
/// At most this many relays (a pairing link carries the list).
pub const MAX_NOSTR_RELAYS: usize = 5;

fn default_nostr_relays() -> Vec<String> {
    DEFAULT_NOSTR_RELAYS.iter().map(|r| r.to_string()).collect()
}

fn default_page() -> String {
    DEFAULT_PAGE.into()
}
/// 0.1 sECX
pub const DEFAULT_LIMIT_SATS: u64 = 10_000_000;
pub const SATS: f64 = 100_000_000.0;
pub const MAX_ECX: f64 = 21_000_000.0;
/// sends.log's size before it starts afresh (the older one kept as sends.log.1).
pub const SENDS_LOG_MAX: u64 = 2 * 1024 * 1024;

pub fn day_of(unix: u64) -> u64 {
    unix / 86_400
}

/// "2026-10-03" (UTC), for an approval's text.
pub fn day_text(unix: u64) -> String {
    crate::send::iso_utc(unix as i64).chars().take(10).collect()
}

/// sECX (a JSON number) to sats, refusing anything that isn't a sane positive amount.
pub fn to_sats(ecx: f64) -> Result<u64, String> {
    if !ecx.is_finite() || ecx < 0.0 || ecx > MAX_ECX {
        return Err("amount out of range".into());
    }
    Ok((ecx * SATS).round() as u64)
}

/// An sECX amount from the phone (a JSON number, up to 8 decimals, `1e-8` included) to sats,
/// exactly: parsed from the number's decimal text, not by float rounding. More than 8 decimals,
/// negative or over 21 million sECX is refused.
pub fn json_to_sats(v: &serde_json::Value) -> Result<u64, String> {
    let n = v.as_number().ok_or("amount must be a number")?;
    decimal_to_sats(&n.to_string())
}

pub fn decimal_to_sats(s: &str) -> Result<u64, String> {
    let bad = || "amount must be a number of sECX with at most 8 decimals".to_string();
    let s = s.trim();
    if s.starts_with('-') {
        return Err("amount out of range".into());
    }
    let (mant, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], s[i + 1..].parse::<i32>().map_err(|_| bad())?),
        None => (s, 0),
    };
    let (int, frac) = mant.split_once('.').unwrap_or((mant, ""));
    if int.is_empty() && frac.is_empty() || !int.chars().chain(frac.chars()).all(|c| c.is_ascii_digit()) {
        return Err(bad());
    }
    // digits × 10^(exp - frac.len()) sECX = digits × 10^(exp - frac.len() + 8) sats. Checked: the exponent is the
    // sender's text.
    let digits = format!("{int}{frac}");
    let digits = digits.trim_start_matches('0');
    let shift = i32::try_from(frac.len()).ok().and_then(|n| exp.checked_sub(n)).and_then(|v| v.checked_add(8)).ok_or_else(bad)?;
    let sats: u128 = if digits.is_empty() {
        0
    } else if shift >= 0 {
        if i32::try_from(digits.len()).ok().and_then(|n| n.checked_add(shift)).is_none_or(|n| n > 18) {
            return Err("amount out of range".into());
        }
        digits.parse::<u128>().map_err(|_| bad())? * 10u128.pow(shift as u32)
    } else {
        let cut = shift.unsigned_abs() as usize;
        let (keep, drop) = if cut >= digits.len() { ("", digits) } else { digits.split_at(digits.len() - cut) };
        if drop.chars().any(|c| c != '0') {
            return Err(bad());
        }
        if keep.is_empty() { 0 } else { keep.parse::<u128>().map_err(|_| bad())? }
    };
    if sats > (MAX_ECX as u128) * 100_000_000 {
        return Err("amount out of range".into());
    }
    Ok(sats as u64)
}

pub fn to_ecx(sats: u64) -> f64 {
    sats as f64 / SATS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    /// b64u(SHA-256(P_pub))[0..16]: short, stable, safe to show.
    pub id: String,
    pub name: String,
    /// b64u uncompressed SEC1
    pub p_pub: String,
    pub added: u64,
    pub last_seen: Option<u64>,
    pub limit_sats: u64,
    /// Day (unix days, UTC) the spend below belongs to.
    #[serde(default)]
    pub spent_day: u64,
    /// Sent without asking the desktop on `spent_day`.
    #[serde(default)]
    pub spent_sats: u64,
    /// Face ID: the phone's passkey, once it added one (PROTOCOL.md, "Face ID: passkeys").
    #[serde(default)]
    pub passkey: Option<Passkey>,
    /// Paired over Nostr (v0.6.0): the phone's Nostr key, the only one its sessions may come from. None: paired over the
    /// old relay, gone since v0.6.8, so it can't connect (or, in the tests, the simulated phone on a direct channel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub np: Option<String>,
}

/// A phone's passkey: its public key and credential id (b64u), whether each send asks for it too,
/// and the authenticator's signature counter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Passkey {
    pub pk: String,
    pub cred: String,
    pub sends: bool,
    pub count: u32,
    pub added: u64,
}

impl Device {
    pub fn id_for(p_pub: &PublicKey) -> String {
        crypto::b64u(&crypto::sha256(&crypto::pub_bytes(p_pub)))[..16].to_string()
    }

    pub fn spent_on(&self, day: u64) -> u64 {
        if self.spent_day == day {
            self.spent_sats
        } else {
            0
        }
    }

    pub fn left_on(&self, day: u64) -> u64 {
        self.limit_sats.saturating_sub(self.spent_on(day))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Devices {
    pub devices: Vec<Device>,
}

impl Devices {
    pub fn by_pub(&self, p_pub: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.p_pub == p_pub)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| d.id == id)
    }

    /// Take `sats` from the day's allowance if it fits. False means: hold it for the desktop.
    pub fn reserve(&mut self, id: &str, sats: u64, day: u64) -> bool {
        let Some(d) = self.get_mut(id) else { return false };
        if sats > d.left_on(day) {
            return false;
        }
        if d.spent_day != day {
            d.spent_day = day;
            d.spent_sats = 0;
        }
        d.spent_sats += sats;
        true
    }

    /// Give back a reservation whose send failed.
    pub fn release(&mut self, id: &str, sats: u64, day: u64) {
        if let Some(d) = self.get_mut(id) {
            if d.spent_day == day {
                d.spent_sats = d.spent_sats.saturating_sub(sats);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The link over Nostr (v0.6.0): its relays, and the phone page's address.
    #[serde(default = "default_nostr_relays")]
    pub nostr_relays: Vec<String>,
    /// The list before the last change, still listened to until `nostr_prev_until` (unix seconds): a phone still on
    /// it hears the new list in `status` (security review of v0.6.0, M5).
    #[serde(default)]
    pub nostr_relays_prev: Vec<String>,
    #[serde(default)]
    pub nostr_prev_until: u64,
    #[serde(default = "default_page")]
    pub page_url: String,
    /// "Approve sends on my phone" (v0.2.5): once the desktop's payments in a day would come to more than this many
    /// sats, a phone's Face ID first. None: off.
    #[serde(default)]
    pub approve_over: Option<u64>,
    /// The desktop's payments that counted against it, (unix seconds, sats), the last day's only. Approved ones don't.
    #[serde(default)]
    pub desk_spent: Vec<(u64, u64)>,
    /// A change made with the recovery words instead of a phone: it waits a day, and a phone can cancel it.
    #[serde(default)]
    pub scheduled: Option<Scheduled>,
}

/// A weaker "Approve sends on my phone" (`over`, None: off), due at unix second `due`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scheduled {
    pub over: Option<u64>,
    pub due: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            nostr_relays: default_nostr_relays(),
            nostr_relays_prev: Vec::new(),
            nostr_prev_until: 0,
            page_url: default_page(),
            approve_over: None,
            desk_spent: Vec::new(),
            scheduled: None,
        }
    }
}

/// `held.json`.
#[derive(Default, Serialize, Deserialize)]
pub struct HeldFile {
    #[serde(default)]
    pub held: Vec<super::Held>,
    #[serde(default)]
    pub cancelled: Vec<super::Cancelled>,
}

/// The phone folder. Nothing is written once the app's own folder is gone (after "Obliterate").
pub struct Store {
    pub dir: PathBuf,
}

/// The note receipts each wallet's history has shown (v0.7.14, ux's FRICTION 95), by wallet: "" for this desktop's
/// own, a hosted wallet's id. Each is (txid, house, units) as first seen in `listnotecoins`, oldest first, so a receipt
/// keeps its name after its coin is passed on.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct NoteReceipts {
    #[serde(default)]
    pub wallets: std::collections::HashMap<String, Vec<(String, u64, u64)>>,
}

impl Store {
    pub fn new(app_dir: &Path) -> Self {
        Self { dir: app_dir.join("phone") }
    }

    fn ensure_dir(&self) -> Result<(), String> {
        let parent = self.dir.parent().ok_or("no app folder")?;
        if !parent.is_dir() {
            return Err("the app's folder is gone".into());
        }
        if !self.dir.is_dir() {
            std::fs::create_dir(&self.dir).map_err(|e| format!("create {}: {e}", self.dir.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
            }
        }
        Ok(())
    }

    /// Write via a temp file and rename, mode 0600.
    pub(super) fn write_private(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.ensure_dir()?;
        let path = self.dir.join(name);
        let tmp = self.dir.join(format!(".{name}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))
    }

    pub(super) fn read_json<T: for<'de> Deserialize<'de> + Default>(&self, name: &str) -> T {
        std::fs::read(self.dir.join(name))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// The desktop static key D: read it, or make it once.
    pub fn desktop_key(&self) -> Result<SecretKey, String> {
        let path = self.dir.join("desktop.key");
        if let Ok(s) = std::fs::read_to_string(&path) {
            let b = hex::decode(s.trim()).map_err(|_| format!("{} is damaged", path.display()))?;
            return SecretKey::from_slice(&b).map_err(|_| format!("{} is damaged", path.display()));
        }
        let k = crypto::random_secret();
        self.write_private("desktop.key", hex::encode(k.to_bytes()).as_bytes())?;
        Ok(k)
    }

    /// The desktop's Nostr key, made once (v0.6.0).
    pub fn nostr_key(&self) -> Result<super::nostr::NostrKey, String> {
        let path = self.dir.join("nostr.key");
        if let Ok(s) = std::fs::read_to_string(&path) {
            let b = hex::decode(s.trim()).map_err(|_| format!("{} is damaged", path.display()))?;
            return super::nostr::NostrKey::from_bytes(&b).map_err(|_| format!("{} is damaged", path.display()));
        }
        let k = super::nostr::NostrKey::random();
        self.write_private("nostr.key", hex::encode(k.to_bytes()).as_bytes())?;
        Ok(k)
    }

    pub fn load_devices(&self) -> Devices {
        self.read_json("devices.json")
    }

    pub fn save_devices(&self, d: &Devices) -> Result<(), String> {
        self.write_private("devices.json", &serde_json::to_vec_pretty(d).unwrap())
    }

    pub fn load_config(&self) -> Config {
        self.read_json("config.json")
    }

    pub fn save_config(&self, c: &Config) -> Result<(), String> {
        self.write_private("config.json", &serde_json::to_vec_pretty(c).unwrap())
    }

    pub fn load_held(&self) -> HeldFile {
        self.read_json("held.json")
    }

    pub fn save_held(&self, h: &HeldFile) -> Result<(), String> {
        self.write_private("held.json", &serde_json::to_vec_pretty(h).unwrap())
    }

    /// Append one line to sends.log.
    pub fn log_send(&self, entry: &serde_json::Value) {
        if self.ensure_dir().is_err() {
            return;
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        // Kept to about 2 MB: the older half moves to sends.log.1, written over each time (security review of
        // v0.2.8, L8: a scripted phone could otherwise grow it without end).
        let path = self.dir.join("sends.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > SENDS_LOG_MAX) {
            let _ = std::fs::rename(&path, self.dir.join("sends.log.1"));
        }
        if let Ok(mut f) = opts.open(&path) {
            let _ = writeln!(f, "{}", entry);
        }
    }

    /// The last `n` sends in sends.log, newest first. A held send is listed once, with its latest state:
    /// its lines carry its id (`held`). Before v0.2.2 only its "held" and "expired" lines had the id.
    pub fn load_note_receipts(&self) -> NoteReceipts {
        self.read_json("note-receipts.json")
    }

    pub fn save_note_receipts(&self, r: &NoteReceipts) -> Result<(), String> {
        self.write_private("note-receipts.json", &serde_json::to_vec(r).unwrap())
    }

    pub fn recent_sends(&self, n: usize) -> Vec<serde_json::Value> {
        let s = std::fs::read_to_string(self.dir.join("sends.log")).unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        s.lines()
            .rev()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| held_id(v).map_or(true, |id| seen.insert(id)))
            .take(n)
            .collect()
    }
}

/// A held send's id, on any of its lines in sends.log.
fn held_id(v: &serde_json::Value) -> Option<String> {
    let id = match v["result"].as_str() {
        _ if v["held"].is_string() => &v["held"],
        Some("held") => &v["detail"]["confirm"],
        Some("expired") => &v["detail"],
        _ => return None,
    };
    id.as_str().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(limit: u64) -> Devices {
        Devices {
            devices: vec![Device {
                id: "a".into(),
                name: "n".into(),
                p_pub: "p".into(),
                added: 0,
                last_seen: None,
                limit_sats: limit,
                spent_day: 0,
                spent_sats: 0,
                passkey: None,
                np: None,
            }],
        }
    }

    #[test]
    fn ledger_reserves_releases_and_rolls_over() {
        let mut d = dev(DEFAULT_LIMIT_SATS);
        assert!(d.reserve("a", 6_000_000, 100));
        assert!(!d.reserve("a", 5_000_000, 100), "over what is left");
        assert!(d.reserve("a", 4_000_000, 100), "exactly what is left");
        assert_eq!(d.devices[0].left_on(100), 0);
        d.release("a", 4_000_000, 100);
        assert_eq!(d.devices[0].left_on(100), 4_000_000);
        // A new day starts from the full limit.
        assert_eq!(d.devices[0].left_on(101), DEFAULT_LIMIT_SATS);
        assert!(d.reserve("a", DEFAULT_LIMIT_SATS, 101));
        // Releasing yesterday's reservation doesn't touch today's.
        d.release("a", 1, 100);
        assert_eq!(d.devices[0].left_on(101), 0);
        assert!(!d.reserve("zz", 1, 101), "unknown device");
    }

    #[test]
    fn zero_limit_holds_everything() {
        let mut d = dev(0);
        assert!(!d.reserve("a", 1, 5));
    }

    #[test]
    fn exact_amounts() {
        let j = |s: &str| json_to_sats(&serde_json::from_str(s).unwrap());
        assert_eq!(j("1e-8").unwrap(), 1);
        assert_eq!(j("0.00000001").unwrap(), 1);
        assert_eq!(j("0.1").unwrap(), 10_000_000);
        assert_eq!(j("0.05").unwrap(), 5_000_000);
        assert_eq!(j("1.23456789").unwrap(), 123_456_789);
        assert_eq!(j("12").unwrap(), 1_200_000_000);
        assert_eq!(j("2.5e-3").unwrap(), 250_000);
        assert_eq!(j("21000000").unwrap(), 2_100_000_000_000_000);
        assert_eq!(j("0").unwrap(), 0);
        assert!(j("1e-9").is_err());
        assert!(j("0.123456789").is_err());
        assert!(j("-1").is_err());
        assert!(j("21000000.00000001").is_err());
        assert!(j("1e30").is_err());
        assert!(j("\"0.1\"").is_err());
        assert!(decimal_to_sats(".").is_err());
        assert!(decimal_to_sats("1e").is_err());
    }

    #[test]
    fn amounts() {
        assert_eq!(to_sats(0.1).unwrap(), 10_000_000);
        assert_eq!(to_sats(0.00000001).unwrap(), 1);
        assert!(to_sats(f64::NAN).is_err());
        assert!(to_sats(-1.0).is_err());
        assert!(to_sats(22_000_000.0).is_err());
    }

    #[test]
    fn key_is_made_once_and_private() {
        let tmp = std::env::temp_dir().join(format!("fb-phone-store-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let s = Store::new(&tmp);
        let k1 = s.desktop_key().unwrap();
        let k2 = s.desktop_key().unwrap();
        assert_eq!(k1.to_bytes(), k2.to_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(s.dir.join("desktop.key")).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_held_send_is_listed_once_with_its_latest_state() {
        use serde_json::json;
        let tmp = std::env::temp_dir().join(format!("fb-phone-sends-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let s = Store::new(&tmp);
        let line = |t: u64, result: &str, detail: serde_json::Value, held: Option<&str>| {
            let mut v = json!({"time": t, "device": "a", "name": "n", "address": "x", "amount": 1.0,
                               "result": result, "detail": detail});
            if let Some(h) = held {
                v["held"] = json!(h);
            }
            s.log_send(&v);
        };
        // Before v0.2.2, a held send's "held" line and its "expired" line had its id; nothing else did.
        line(1, "held", json!({"confirm": "c1", "why": "limit"}), None);
        line(2, "expired", json!("c1"), None);
        line(3, "held", json!({"confirm": "c2", "why": "limit"}), None);
        line(4, "sent", json!("t2"), None);
        // Since v0.2.2, every line of a held send carries it.
        line(5, "held", json!({"confirm": "c3", "why": "locked"}), Some("c3"));
        line(6, "sent", json!("t0"), None);
        line(7, "sent", json!("t3"), Some("c3"));
        line(8, "held", json!({"confirm": "c4", "why": "limit"}), Some("c4"));
        let got: Vec<(u64, String)> = s
            .recent_sends(10)
            .iter()
            .map(|v| (v["time"].as_u64().unwrap(), v["result"].as_str().unwrap().to_string()))
            .collect();
        let want = [(8, "held"), (7, "sent"), (6, "sent"), (4, "sent"), (3, "held"), (2, "expired")];
        assert_eq!(got, want.map(|(t, r)| (t, r.to_string())));
        assert_eq!(s.recent_sends(2).len(), 2, "n counts the lines shown");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn nothing_written_without_the_app_folder() {
        let s = Store::new(Path::new("/nonexistent-fb-app-dir"));
        assert!(s.desktop_key().is_err());
    }
}
