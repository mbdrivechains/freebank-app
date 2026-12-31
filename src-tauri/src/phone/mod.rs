//! The desktop side of the FreeBank phone link (relay/PROTOCOL.md in mbdrivechains/freebank-phone):
//! the desktop key D, pairing, the KK session handshake, the narrow door (balance, history, receive,
//! send, status), held sends, and phone sends from an encrypted wallet.
//!
//! `Phone` is the whole state and knows nothing of Tauri or the network: frames from the phones go
//! into `handle_frame`, frames for them come out of the channel `new` returns, the node is reached
//! through `Rpc` and the screen through `Events`. `carrier` carries the frames over Nostr (PROTOCOL.md,
//! "Over Nostr"); `commands` are what the Settings screen calls.
//!
//! Its channels are numbered from `carrier::CH_BASE`; a phone keeps the Nostr key it paired with (`Device::np`), and
//! its sessions come only from that key. v0.6.8 took out the old relay (fb-relay's WebSocket), the other link since
//! v0.6.0: channels below `CH_BASE` were its. Nothing carries them now (`handle_frame` drops them); only the tests'
//! simulated phone still drives the protocol on them directly, without a Nostr key to bind.

pub mod background;
pub mod carrier;
pub mod commands;
pub mod crypto;
pub mod hosted;
pub mod login_item;
pub mod nostr;
pub mod relays;
pub mod store;
pub mod webauthn;
#[cfg(test)]
mod tests;

use crypto::Session;
use p256::SecretKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use store::{to_ecx, to_sats, Config, Device, Devices, HeldFile, Store};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Bitcoin Core's JSON-RPC error codes the phone link acts on.
pub const RPC_WALLET_INSUFFICIENT_FUNDS: i64 = -6;
pub const RPC_WALLET_UNLOCK_NEEDED: i64 = -13;
pub const RPC_WALLET_PASSPHRASE_INCORRECT: i64 = -14;
pub const RPC_IN_WARMUP: i64 = -28;
/// Daemon mode's own answers for a request that reached no node (`background.rs`): it is being started, or it couldn't
/// be (the message says what to do). Never a code the node uses.
pub const WAKE_STARTING: i64 = -32_901;
pub const WAKE_FAILED: i64 = -32_902;

/// A node call that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcFail {
    /// Core's JSON-RPC error code; None when no JSON-RPC answer came back (unreachable, HTTP
    /// error, timeout).
    pub code: Option<i64>,
    pub message: String,
    /// The node may have had the call and acted on it: no answer of its own came back after it was handed over (a
    /// timeout, a dropped connection, an answer that can't be read). A payment that fails so may have gone out (v0.2.7;
    /// the review of v0.2.7: daemon mode's "starting" must not hide it).
    pub maybe: bool,
}

impl RpcFail {
    /// The node's own refusal: it did nothing.
    pub fn rpc(code: i64, message: impl Into<String>) -> Self {
        Self { code: Some(code), message: message.into(), maybe: false }
    }

    /// No answer of the node's own: it may have acted.
    pub fn other(message: impl Into<String>) -> Self {
        Self { code: None, message: message.into(), maybe: true }
    }

    /// The call never reached a node (nothing listened, the login or address was refused).
    pub fn refused(message: impl Into<String>) -> Self {
        Self { code: None, message: message.into(), maybe: false }
    }

    /// No node answered: unreachable, or still warming up.
    pub fn unreachable(&self) -> bool {
        matches!(self.code, None | Some(RPC_IN_WARMUP))
    }

    /// In words for the wallet's owner.
    pub fn plain(&self) -> String {
        match self.code {
            None => "Your desktop can't reach its FreeBank node right now.".into(),
            Some(RPC_IN_WARMUP) => "Your desktop's FreeBank node is still starting up.".into(),
            Some(WAKE_STARTING) => ERR_STARTING.into(),
            Some(WAKE_FAILED) => self.message.clone(),
            Some(RPC_WALLET_INSUFFICIENT_FUNDS) => {
                "Not enough sECX in your desktop wallet for this payment and its fee.".into()
            }
            Some(_) => self.message.clone(),
        }
    }
}

impl From<RpcFail> for String {
    fn from(e: RpcFail) -> String {
        e.plain()
    }
}

/// The node, as the narrow door sees it. The app's implementation wraps the wallet's RPC client.
pub trait Rpc: Send + Sync {
    fn call<'a>(&'a self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, RpcFail>>;
    /// A call to the wallet `wallet` (a hosted wallet, v0.2.8), whichever the screens chose.
    fn call_in<'a>(&'a self, wallet: &'a str, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, RpcFail>> {
        let _ = (wallet, method, params);
        Box::pin(async { Err(RpcFail::other("This desktop keeps no wallets for others.")) })
    }
    /// One `walletpassphrase` for `secs`, to `wallet` (a hosted one) or the main one, through the app's relock guard
    /// (`crate::wallet::RelockGuard`). A door with a client of its own takes that client before the guard: the screens
    /// and the automatic attests hold the client while they unlock, and the other order leaves each waiting for the
    /// other. This one has none.
    fn unlock<'a>(
        &'a self,
        guard: &'a crate::wallet::RelockGuard,
        wallet: Option<&'a str>,
        pass: &'a str,
        secs: u64,
    ) -> BoxFuture<'a, Result<Value, RpcFail>> {
        Box::pin(async move {
            let params = vec![json!(pass), json!(secs)];
            let call = move || async move {
                match wallet {
                    Some(w) => self.call_in(w, "walletpassphrase", params).await,
                    None => self.call("walletpassphrase", params).await,
                }
            };
            // A refusal changes no timer; an unanswered call may have set one.
            guard.run(secs, call, |e: &RpcFail| e.maybe).await
        })
    }
}

/// A phone's door to the node, for what deposit_mark asks: the owner's wallet, or a hosted one.
pub struct Door<'r> {
    pub rpc: &'r dyn Rpc,
    pub wallet: Option<&'r str>,
}

impl crate::deposit_mark::Ask for Door<'_> {
    fn ask<'a>(&'a mut self, method: &'a str, params: Vec<Value>) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            match self.wallet {
                Some(w) => self.rpc.call_in(w, method, params).await,
                None => self.rpc.call(method, params).await,
            }
            .map_err(String::from)
        })
    }
}

/// The screen: "Allow this phone?", held sends, the send log.
pub trait Events: Send + Sync {
    fn emit(&self, name: &str, payload: Value);
}

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub const PAIR_TTL_SECS: u64 = 300;
pub const HISTORY_MAX: u64 = 50;
pub const NAME_MAX: usize = 40;
/// Pair requests that can wait for one pairing code at once (eight, as the old relay let into a room).
pub const MAX_ASKS: usize = 8;
/// A phone channel that hasn't completed `hello` or a pair request this long after its first
/// frame is closed, so a stranger can't hold the phone channels (P5; the old relay's room had slots).
pub const IDLE_CHANNEL_SECS: u64 = 30;
/// After a change of the Nostr relays, the old ones are listened to this long (v0.6.0, M5).
pub const NOSTR_PREV_SECS: u64 = 7 * 86_400;
/// A phone revoked or removed while paired over Nostr is still heard this long, so its next hello hears `denied`
/// rather than nothing (v0.6.0, review L5); the link stays up for it meanwhile. Memory only.
pub const GONE_HEARD_SECS: u64 = 3_600;
/// A held send waits this long for the desktop; then its phone is told it wasn't confirmed.
pub const HELD_TTL_SECS: u64 = 600;
/// Face ID (PROTOCOL.md, "Face ID: passkeys"): a request before the session proved the passkey. The
/// reply carries `"auth":"open"` too, so the page asks for Face ID.
pub const ERR_AUTH_NEEDED: &str = "Unlock with Face ID first.";
pub const ERR_AUTH_FAILED: &str = "Face ID didn't check out. Try again.";
/// How long a passkey challenge lasts, in seconds.
pub const CHALLENGE_SECS: u64 = 120;
/// A proved session asks again after this long without a request, and after `VERIFIED_MAX_SECS` in
/// all (security review M1: a phone left unlocked with FreeBank open).
pub const VERIFIED_IDLE_SECS: u64 = 300;
pub const VERIFIED_MAX_SECS: u64 = 1800;

/// A session's Face ID state: when it proved the passkey and last used it (None: not proved), and
/// its live challenges by purpose ("open", "send", "add", "change"), each good once until its time.
/// `gen` tells one session on a channel from the next (security review I1): a proof counts only for
/// the session whose challenge it used.
#[derive(Default)]
struct Auth {
    gen: u64,
    verified: Option<(u64, u64)>,
    challenges: HashMap<String, ([u8; 32], u64)>,
}

/// What the phone is told, with the app closed, about a send the open app would have held.
pub const ERR_CLOSED_LIMIT: &str =
    "This is over today's limit, and FreeBank is closed on your desktop. Open it there to send this.";
pub const ERR_CLOSED_LOCKED: &str =
    "Your wallet is locked, and FreeBank is closed on your desktop. Open it there to send this.";
/// A phone send from an encrypted wallet unlocks it for this long, and locks it right after.
pub const SEND_UNLOCK_SECS: u64 = 10;
/// How far an unlock keeps from the moment the node relocks after the previous one
/// (`crate::wallet::RelockGuard`).
pub const RELOCK_MARGIN: Duration = crate::wallet::RELOCK_MARGIN;

pub const ERR_DECLINED: &str = "declined on the desktop";
/// The fee a phone's note action pays, in sECX: what the desktop's Notes tab pays.
pub const NOTE_FEE: f64 = 0.001;
/// freebankd before v0.2.19 lists a wallet's notes only while it is unlocked, so there the phone's Notes need phone
/// sends on. v0.2.19 lists them locked (freebankd's note 2026-10-04-from-freebankd-list-locked-done), and this never shows.
/// A phone's own note action on a gram-notes chain (v0.7.1): the phone page counts notes in sECX, so its amounts and its
/// daily limit would be off by the gold price; until it speaks grams, notes move from the desktop.
/// A phone page that predates v0.7.2 asking for a note action on a gram-notes chain: it counts in sECX.
pub const ERR_PAGE_IN_SECX: &str = "On this chain notes count in grams of gold, and this phone page counts them in sECX: \
                                    reload the page, or move the notes from FreeBank on your desktop.";
/// A note action on a gram-notes chain whose house has no rate posted (Gold B, node v1.2.0: each house posts its own;
/// there is no chain price): its worth, and so the daily limit, can't be counted.
pub const ERR_NO_RATE: &str = "This house has no rate posted right now, so these notes' worth can't be counted \
                               against this phone's limit: try again later, or move them from your desktop.";
pub const ERR_NOTES_IN_GRAMS: &str = "On this chain notes count in grams of gold, and this phone doesn't handle them yet: \
                                      send, redeem or demand notes from FreeBank on your desktop.";
pub const ERR_NOTES_LOCKED: &str = "Your desktop wallet is locked. To see your notes here, turn on \"Let my phone send while \
                                    FreeBank is open\" in FreeBank on your desktop (Settings, Phone).";
/// Daemon mode (`background.rs`, light): a paired phone asked, and the node is starting. The reply carries
/// `"starting": true`, so the page says so and asks again (PROTOCOL.md, "Wake on demand").
pub const ERR_STARTING: &str = "Your desktop is starting FreeBank. It answers in a minute or two.";
pub const ERR_RESTARTED: &str = "the desktop app restarted; nothing was sent";
pub const ERR_NOT_ENCRYPTED: &str =
    "This wallet has no passphrase, so phones already send up to their daily limit without one.";
pub const ERR_WRONG_PASSPHRASE: &str = "That isn't the wallet's passphrase.";
pub const ERR_MAY_HAVE_GONE: &str = "Your desktop's FreeBank node didn't answer after it was handed this payment, so it may have \
                                     gone out. Check History before trying again.";

pub const EV_PAIR: &str = "phone-pair-request";
pub const EV_HELD: &str = "phone-held-send";
pub const EV_SEND: &str = "phone-send";
pub const EV_CHANGED: &str = "phone-changed";
/// A hosted wallet moved home: its copy here can be deleted (v0.2.8).
pub const EV_HOSTED_MOVED: &str = "phone-hosted-moved";
/// A hosted wallet started moving home, to this address, which the house adds as a member (the re-review, N4).
pub const EV_HOSTED_MOVING: &str = "phone-hosted-moving";
/// One of this desktop's phones is moving a hosted wallet here, to this address (the re-review, N3).
pub const EV_MOVE_NOTICE: &str = "phone-move-notice";
/// An approval the desktop is waiting for (`{id, text, expires}`), or one that ended (`{id, done: true}`).
pub const EV_APPROVAL: &str = "phone-approval";

/// "Approve sends on my phone" (v0.2.5): how long the desktop waits for a phone's answer.
pub const APPROVE_SECS: u64 = 120;
pub const ERR_APPROVE_DECLINED: &str = "Declined on your phone.";
pub const ERR_APPROVE_CANCELLED: &str = "Cancelled on the desktop.";
pub const ERR_APPROVE_GONE: &str = "That approval is no longer waiting.";
pub const ERR_APPROVE_TIMEOUT: &str = "Not approved on your phone within 2 minutes. Open FreeBank on your phone, then try again.";
pub const ERR_NO_APPROVER: &str = "No paired phone has Face ID to approve this. Turn Face ID on in FreeBank on your phone \
                                   (Settings), or turn \"Approve sends on my phone\" off with your recovery words in \
                                   Settings > Phone (that waits a day).";
/// A phone turning its first Face ID on while approvals are on: another phone approves first (security review M2).
pub const ERR_ADD_ASKED: &str = "Your desktop asks your other phone first: approve it there with Face ID within 2 minutes, \
                                 then try again here.";
pub const ERR_ADD_REFUSED: &str = "Your other phone said no, or didn't answer. You can ask again in 10 minutes.";
pub const ERR_ADD_NO_APPROVER: &str = "\"Approve sends on my phone\" is on, and no other phone has Face ID to approve this \
                                       one. Turn it off on your desktop first.";
/// How long a change made with the recovery words waits (a day), and how long the desktop's payments count.
pub const WORDS_WAIT_SECS: u64 = 24 * 3600;
pub const DAY_SECS: u64 = 24 * 3600;
/// How long another phone's yes to a first Face ID lasts.
const GRANT_SECS: u64 = 600;
/// What a note action costs besides the notes: the fee, and a carrier output of 1000 sats for each note output
/// (freebankd's NOTE_DUST_VALUE), two at most (security review M3).
pub const NOTE_FEE_SATS: u64 = 100_000;
pub const NOTE_CARRIER_SATS: u64 = 2_000;
/// What a phone's held send counts for its fee when the desktop confirms it (the node chooses the fee).
pub const SEND_FEE_ALLOWANCE: u64 = 100_000;

/// The final err of a held send nobody answered: "not confirmed on the desktop within 10 minutes".
pub fn expired_text(ttl: u64) -> String {
    if ttl % 60 == 0 {
        let m = ttl / 60;
        format!("not confirmed on the desktop within {m} minute{}", if m == 1 { "" } else { "s" })
    } else {
        format!("not confirmed on the desktop within {ttl} seconds")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CodeState {
    Live,
    /// A phone was allowed with it.
    Used,
}

struct Code {
    c: [u8; 16],
    expires: u64,
    state: CodeState,
}

/// A pair request waiting for "Allow this phone?". Several can wait on one pairing code (whoever
/// saw the QR code can ask); each shows its own comparison code, and the owner allows the one whose
/// code their phone shows.
#[derive(Clone, Serialize)]
pub struct Ask {
    #[serde(skip)]
    ch: u64,
    #[serde(skip)]
    p_pub: String,
    /// Over Nostr: the phone's Nostr key, kept with it once allowed.
    #[serde(skip)]
    np: Option<String>,
    /// This request: the answer names it.
    pub id: String,
    /// The phone's device id.
    pub device: String,
    pub name: String,
    /// "042 917": allow only if the phone shows the same.
    pub code: String,
}

#[derive(Default)]
struct Pairing {
    code: Option<Code>,
    asks: Vec<Ask>,
}

/// What a phone's payment does: sECX to an address, or (v0.2.5) house notes sent to an address, redeemed for sECX, or
/// demanded. Each is one wallet call under the same guard: Face ID when the phone chose it, the daily limit (note
/// units count as sECX: 1 unit is 1 sat), and the desktop's confirmation above it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Send,
    NoteSend,
    NoteRedeem,
    NoteDemand,
}

impl Kind {
    /// The phone's method for it.
    fn from_method(m: &str) -> Option<Kind> {
        match m {
            "send" => Some(Kind::Send),
            "note-send" => Some(Kind::NoteSend),
            "note-redeem" => Some(Kind::NoteRedeem),
            "note-demand" => Some(Kind::NoteDemand),
            _ => None,
        }
    }
}

/// A send waiting for the desktop: over the phone's remaining daily limit ("limit"), or the
/// wallet is encrypted and phone sends aren't on ("locked"). Kept in held.json until answered.
#[derive(Clone, Serialize, Deserialize)]
pub struct Held {
    pub confirm: String,
    pub device: String,
    pub name: String,
    /// Where it goes; empty for a redeem or a demand (the notes go back to their house).
    pub address: String,
    pub sats: u64,
    /// A send, or a note action (older held.json files have only sends).
    #[serde(default)]
    pub kind: Kind,
    /// The house, for a note action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub house: Option<u64>,
    /// A note action on a gram-notes chain (v0.7.2): `sats` is then mg of notes, worth this many sats a gram.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<u64>,
    /// unix seconds
    pub at: u64,
    /// "limit" or "locked"
    pub why: String,
    /// The phone's request id: the final reply goes out under it.
    pub req_id: Value,
    /// The asking phone's own Face ID signed it: "Approve sends on my phone" needn't ask again when the desktop
    /// confirms it.
    #[serde(default)]
    pub face_id: bool,
    /// The desktop is paying it right now; expiry and revoke leave it to that.
    #[serde(skip)]
    busy: bool,
    /// How "Approve sends on my phone" let the desktop's confirm through (a try again with the passphrase doesn't ask
    /// twice); a count is given back if it isn't paid.
    #[serde(skip)]
    cleared: Option<Cleared>,
    /// The channel of the session that asked: it hears the outcome even after its Face ID proof lapsed,
    /// since the send passed the gate (code review N1). Channels don't outlive a restart, nor do holds.
    #[serde(skip)]
    ch: u64,
}

impl Held {
    fn pending(&self) -> Pending {
        Pending { kind: self.kind, house: self.house, address: self.address.clone(), sats: self.sats, price: self.price }
    }

    fn view(&self, ttl: u64) -> HeldView {
        HeldView {
            confirm: self.confirm.clone(),
            device: self.device.clone(),
            name: self.name.clone(),
            address: self.address.clone(),
            amount: to_ecx(self.pending().worth()),
            grams: self.price.map(|_| self.sats as f64 / 1000.0),
            kind: self.kind,
            house: self.house,
            at: self.at,
            expires: self.at.saturating_add(ttl),
            why: self.why.clone(),
            face_id: self.face_id,
        }
    }
}

/// A held send as the screen shows it.
#[derive(Clone, Serialize)]
pub struct HeldView {
    pub confirm: String,
    pub device: String,
    pub name: String,
    pub address: String,
    /// sECX: a send's amount, or what a note action's notes are worth (on a gram-notes chain at the house's rate, Gold B).
    pub amount: f64,
    /// A note action on a gram-notes chain (v0.7.2): its notes in grams.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grams: Option<f64>,
    pub kind: Kind,
    pub house: Option<u64>,
    pub at: u64,
    /// unix seconds: when it stops waiting
    pub expires: u64,
    pub why: String,
    /// The phone's own Face ID signed it.
    pub face_id: bool,
}

/// A held send a restart cancelled. Each new session of its phone is told so, until the send's
/// time would have run out.
#[derive(Clone, Serialize, Deserialize)]
pub struct Cancelled {
    pub confirm: String,
    pub device: String,
    pub at: u64,
    pub req_id: Value,
}

/// The link over Nostr, as the Settings screen shows it.
#[derive(Clone, Serialize, Default)]
pub struct LinkStatus {
    /// "off" (no phone paired and no pairing open), "waiting" (the background part has it), "connecting", "online"
    pub state: String,
    pub detail: String,
}

/// The wallet, as `getwalletinfo` tells it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wallet {
    /// Not encrypted.
    Plain,
    Locked,
    /// Unlocked until this unix time.
    Unlocked(u64),
}

/// Why a payment didn't go out.
enum Pay {
    /// The wallet is locked and there is no passphrase to unlock it with. Nothing was sent.
    Locked,
    /// The passphrase given for this one send is wrong. Nothing was sent.
    WrongPassphrase,
    /// The node couldn't be asked before the send. Nothing was sent.
    NotTried(String),
    /// The node refused the send.
    Failed(String),
    /// Handed to the node, with no answer of its own (a timeout, a dropped connection): it may have gone out, so it
    /// keeps its count against the limits (v0.2.7).
    MayHaveGone,
}

/// The wallet as the Phone settings show it.
#[derive(Clone, Serialize, Debug, PartialEq)]
pub struct WalletView {
    /// None when the node can't be asked right now.
    pub encrypted: Option<bool>,
    pub locked: bool,
    /// "Let my phone send while FreeBank is open" is on: the passphrase is held in memory.
    pub phone_send: bool,
}

/// What the desktop's "Send" on a held send came to.
#[derive(Clone, Serialize, Debug, PartialEq)]
pub struct Confirmed {
    /// It went out.
    pub txid: Option<String>,
    /// Nothing happened: the wallet is locked. Ask for its passphrase and confirm again.
    pub need_passphrase: bool,
}

/// What a phone is asked to approve (v0.2.5): a payment from the desktop over the day's amount, or something that would
/// weaken "Approve sends on my phone" (turning it off, a higher amount, pairing another phone, a phone's first Face ID,
/// showing the recovery words).
#[derive(Clone, Debug, PartialEq)]
pub enum Approve {
    Send { sats: u64, address: String },
    /// Another payment (the credit tabs'), in words, and what it costs this wallet (None: not known).
    Action { text: String, sats: Option<u64> },
    Change { text: String },
    /// A change the recovery words made, due at unix second `due`: approving makes it now, declining cancels it.
    Scheduled { over: Option<u64>, due: u64 },
}

impl Approve {
    /// In a few words, for the desktop's waiting screen.
    pub fn text(&self) -> String {
        match self {
            Approve::Send { sats, address } => format!("Send {} sECX to {}", to_ecx(*sats), address),
            Approve::Action { text, .. } | Approve::Change { text } => text.clone(),
            Approve::Scheduled { over: None, .. } => {
                "Turn \"Approve sends on my phone\" off (your recovery words were used on the desktop)".into()
            }
            Approve::Scheduled { over: Some(b), .. } => format!(
                "Ask your phones only when the desktop pays more than {} sECX in a day (your recovery words were used on the desktop)",
                to_ecx(*b)
            ),
        }
    }
}

/// How "Approve sends on my phone" let a desktop payment through (`Phone::clear_desktop`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cleared {
    /// It is off.
    Off,
    /// Within the day's amount: counted at unix second `at`. `Phone::uncount` gives it back if the payment doesn't go.
    Counted { at: u64, sats: u64 },
    /// A phone approved it; it doesn't count.
    Approved,
}

struct Approval {
    challenge: [u8; 32],
    /// The phones with Face ID that may answer it.
    devices: Vec<String>,
    expires: u64,
    what: Approve,
    done: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
}

pub struct Phone {
    pub store: Store,
    d: SecretKey,
    pub d_pub: String,
    devices: Mutex<Devices>,
    config: Mutex<Config>,
    pairing: Mutex<Pairing>,
    /// Live sessions by channel: the session and the device it belongs to.
    chans: Mutex<HashMap<u64, (Session, String)>>,
    /// Channels with neither a session nor a waiting pair request, since when (IDLE_CHANNEL_SECS).
    idle: Mutex<HashMap<u64, u64>>,
    /// Each session's Face ID state, by channel; a new hello starts it afresh.
    auth: Mutex<HashMap<u64, Auth>>,
    held: Mutex<Vec<Held>>,
    cancelled: Mutex<Vec<Cancelled>>,
    /// Held sends' final replies, by device, until when they are kept (the held time): a phone that
    /// reconnects hears them once it may (code review N1).
    finals: Mutex<Vec<(String, u64, Value)>>,
    held_ttl: AtomicU64,
    /// Run by the background part with the app closed (`background.rs`): nobody can confirm a send,
    /// so one that would be held is refused instead.
    background: std::sync::atomic::AtomicBool,
    /// Daemon mode: what to call when a paired phone asks for anything (it starts the node), and whether the node
    /// is starting and can't answer yet (`background.rs`, light).
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    starting: std::sync::atomic::AtomicBool,
    /// Daemon mode: the last start failed; what the phone hears until it is tried again.
    wake_failure: Mutex<Option<String>>,
    /// What opens the wallet while "Let my phone send while FreeBank is open" is on: the saved words' key for a
    /// wallet they made (`crate::wallet_pass`), else the passphrase. Memory only: never written, logged or handed to
    /// the screen, and wiped when it is let go.
    pass: Mutex<Option<Zeroizing<String>>>,
    /// One unlock, send and lock at a time, so one send's lock never cuts into another's unlock.
    wallet_gate: tokio::sync::Mutex<()>,
    /// Keeps every `walletpassphrase` clear of the node's relock (`crate::wallet::RelockGuard`).
    /// Its own until the app hands it the one the screens use (`share_relock_guard`).
    relock: Mutex<Arc<crate::wallet::RelockGuard>>,
    /// Approvals the desktop is waiting for, by id ("Approve sends on my phone").
    approvals: Mutex<HashMap<String, Approval>>,
    approve_secs: AtomicU64,
    /// Phones another phone let add their first Face ID while approvals are on, until when (security review M2); and
    /// the ones whose approval is being asked now.
    grants: Mutex<HashMap<String, u64>>,
    granting: Mutex<std::collections::HashSet<String>>,
    /// Phones whose ask was declined or not answered, until when they may ask again.
    grant_refused: Mutex<HashMap<String, u64>>,
    /// Hosted wallets (v0.2.8, `hosted.rs`): the phones this desktop keeps a wallet for, the open invites, the hosted
    /// pair requests waiting for the inviting phone, and what makes the wallets.
    hosted: Mutex<hosted::HostedList>,
    invites: Mutex<Vec<hosted::Invite>>,
    hosted_asks: Mutex<Vec<hosted::HostedAsk>>,
    maker: Mutex<Option<Arc<dyn hosted::Maker>>>,
    out: mpsc::UnboundedSender<Value>,
    /// Wakes the link over Nostr (`carrier`): it has (or no longer has) something to do. That link's state; and the
    /// desktop's Nostr key.
    pub wake_nostr: tokio::sync::Notify,
    /// The link stops for good (`say_bye`): `carrier` tells the open channels "bye", then says it has.
    bye_all: tokio::sync::Notify,
    bye_said: tokio::sync::Notify,
    nostr_status: Mutex<LinkStatus>,
    pub nkey: nostr::NostrKey,
    /// Nostr keys of phones revoked or removed lately, and until when they are still heard (`GONE_HEARD_SECS`).
    gone_np: Mutex<HashMap<String, u64>>,
    rpc: Arc<dyn Rpc>,
    events: Arc<dyn Events>,
    clock: Clock,
}

fn rand16() -> [u8; 16] {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b
}

/// Characters a device name can't keep: invisible ones that can disguise it (bidirectional
/// formatting, zero-width, tags) and line separators. Control characters go too.
fn hidden(c: char) -> bool {
    matches!(c,
        // bidirectional formatting
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        // zero-width and invisible
        | '\u{00AD}' | '\u{034F}' | '\u{180E}' | '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}'
        // tags, and line and paragraph separators
        | '\u{E0000}'..='\u{E007F}' | '\u{2028}' | '\u{2029}')
}

/// A device name as it is shown and stored (P6): control, bidirectional and zero-width characters
/// dropped, at most 40 characters, trimmed; "Phone" if nothing is left.
fn clean_name(s: &str) -> String {
    let n: String = s.chars().filter(|c| !c.is_control() && !hidden(*c)).take(NAME_MAX).collect();
    let n = n.trim().to_string();
    if n.is_empty() {
        "Phone".into()
    } else {
        n
    }
}

/// What a phone's payment pays: the kind, the house for a note action, where it goes, how much (sats, or note units).
#[derive(Clone, Debug)]
pub struct Pending {
    pub kind: Kind,
    pub house: Option<u64>,
    pub address: String,
    pub sats: u64,
    /// A note action on a gram-notes chain (v0.7.2): `sats` is mg of notes, and they count at this many sats a gram
    /// (Gold B: the house's highest ask in the last 30 days when the phone asked, `rate_of`). None: sats, or note
    /// units of 1 sat.
    pub price: Option<u64>,
}

impl Pending {
    /// What it costs this wallet, as far as is known before it is paid: a note action's fee and carriers too (a send's
    /// fee is the node's to choose).
    fn cost(&self) -> u64 {
        match self.kind {
            Kind::Send => self.sats,
            _ => self.worth().saturating_add(NOTE_FEE_SATS + NOTE_CARRIER_SATS),
        }
    }

    /// What it moves, in sats: a send's amount; a note action's notes, at their price on a gram-notes chain (rounded
    /// up, so the daily limit never counts them short).
    fn worth(&self) -> u64 {
        match (self.kind, self.price) {
            (Kind::Send, _) | (_, None) => self.sats,
            (_, Some(p)) => ((self.sats as u128 * p as u128).div_ceil(1000)).min(u64::MAX as u128) as u64,
        }
    }

    /// The notes in words: "0.5 sECX", or on a gram-notes chain "150.000 g (about 0.15 sECX)"; a redeem's worth is
    /// before the house's spread, which a stressed or suspended house with a thin till takes.
    fn notes_words(&self) -> String {
        match self.price {
            Some(_) if self.kind == Kind::NoteRedeem => {
                format!("{} g (about {} sECX before any spread)", grams_of(self.sats), to_ecx(self.worth()))
            }
            Some(_) => format!("{} g (about {} sECX)", grams_of(self.sats), to_ecx(self.worth())),
            None => format!("{} sECX", to_ecx(self.sats)),
        }
    }

    /// What it counts against the desktop's day when the desktop confirms it: a send with an allowance for the fee the
    /// node will choose (0.001 sECX, more than it takes), so the day's total counts fees here too.
    fn desk_cost(&self) -> u64 {
        match self.kind {
            Kind::Send => self.sats.saturating_add(SEND_FEE_ALLOWANCE),
            _ => self.cost(),
        }
    }

    /// How a phone is asked to approve it when the desktop confirms it.
    fn approve(&self) -> Approve {
        let house = self.house.map(|h| format!("house #{h}")).unwrap_or_default();
        let notes = self.notes_words();
        match self.kind {
            Kind::Send => Approve::Send { sats: self.sats, address: self.address.clone() },
            Kind::NoteSend => Approve::Action {
                text: format!("Send {notes} of {house}'s notes to {} (a phone's request)", self.address),
                sats: Some(self.cost()),
            },
            Kind::NoteRedeem => Approve::Action {
                text: format!(
                    "Redeem {notes} of {house}'s notes (a phone's request). This pays only if this FreeBank node holds the \
                     house's keys; without them the notes are burned and nothing is paid."
                ),
                sats: Some(self.cost()),
            },
            Kind::NoteDemand => {
                Approve::Action { text: format!("Demand {notes} of {house}'s notes (a phone's request)"), sats: Some(self.cost()) }
            }
        }
    }
}

/// A note action on a gram-notes chain logs its grams too (v0.7.2); "amount" is then their worth in sECX.
fn with_grams(entry: &mut Value, p: &Pending) {
    if p.price.is_some() && p.kind != Kind::Send {
        entry["grams"] = json!(p.sats as f64 / 1000.0);
    }
}

/// A log entry names a note action and its house; a send's entry stays as before.
fn with_kind(entry: &mut Value, kind: Kind, house: Option<u64>) {
    if kind != Kind::Send {
        entry["kind"] = json!(kind);
        entry["house"] = json!(house);
    }
}

/// A redeem or a demand takes one holder's coins summing exactly to the amount (freebankd: "... sum exactly ..."): say
/// what to do, as the desktop's Notes tab does.
fn consolidate_hint(kind: Kind, e: String) -> String {
    if matches!(kind, Kind::NoteRedeem | Kind::NoteDemand) && e.contains("sum exactly") {
        format!(
            "{e} Your notes of this house may sit at more than one of your addresses: gather them first on your \
             desktop (Notes, Send with the address left empty), then try again."
        )
    } else {
        e
    }
}

/// A house's state by its letter (listmynotes' house_status), as the desktop's Notes tab names it.
fn state_name(c: char) -> &'static str {
    match c {
        'o' => "Open",
        's' => "Stressed",
        'd' => "Suspended",
        'i' => "Insolvent",
        'w' => "Wound down",
        _ => "Unknown",
    }
}

/// A house's type (node v0.2.19): "open", "members" (its notes go only to its members) or "redeem" (members only, and
/// notes pass only back to the house or to the holder's own key). Older nodes don't say: open.
fn house_type(h: Option<&Value>) -> &'static str {
    match h.and_then(|h| h["type"].as_str()) {
        Some("members") => "members",
        Some("redeem") => "redeem",
        _ => "open",
    }
}

/// One house of the directory (listhouses) as the phone shows it: its name, state and soundness.
fn house_view(h: &Value) -> Value {
    house_view_in(h, false)
}

/// The same, saying the chain's note unit (v0.7.1): on a gram-notes chain the phone page shows notes out in grams, the
/// house's counted till against its notes and its redemption spread, and no attested reserves (gram houses don't
/// attest ECX reserves).
fn house_view_in(h: &Value, grams: bool) -> Value {
    // listhouses names the state in full ("open", "stressed", "deferred", "insolvent", "wounddown").
    let state = match h["effective_status"].as_str().unwrap_or("") {
        "deferred" => 'd',
        "wounddown" => 'w',
        s => s.chars().next().unwrap_or('?'),
    };
    json!({
        "house": h["id"],
        "name": h["classid"],
        "state": state.to_string(),
        "state_name": state_name(state),
        "ratio_bps": h["attestedratiobps"],
        "outstanding": to_ecx(h["mintedunits"].as_u64().unwrap_or(0)),
        "reserves": h["lastattestreserves"],
        "attested_at": h["lastattestheight"],
        "rate_bps": h["defer_interest_bps"],
        "type": house_type(Some(h)),
        "unit": if grams { "mg" } else { "sat" },
        "notes_out_mg": if grams { h["mintedunits"].clone() } else { Value::Null },
        "till_ratio_bps": if grams { h["tillratiobps"].clone() } else { Value::Null },
        "spread_bps": if grams { h["brassagebps"].clone() } else { Value::Null },
    })
}

/// A FreeBank legacy address: 'X', base58, 26 to 35 characters. The node checks the rest.
/// A wallet's transactions as the phone shows them, newest first (the node lists oldest first).
/// How many of the send log's latest lines the history looks through for a phone's note sends.
const SENT_LOOKBACK: usize = 500;

fn history_view(r: &Value) -> Value {
    let list: Vec<Value> = r
        .as_array()
        .map(|v| v.as_slice())
        .unwrap_or(&[])
        .iter()
        .rev()
        .filter(|t| !crate::node::restart::from_old_chain(t))
        .map(|t| {
            json!({
                "txid": t["txid"], "category": t["category"], "amount": t["amount"],
                "confirmations": t["confirmations"], "time": t["time"], "address": t["address"],
                "kind": coinbase_kind(t),
            })
        })
        .collect();
    Value::Array(list)
}

/// Whether a phone may call the node synced, from its `getblockchaininfo` (v0.7.13): out of initial block download
/// and its blocks within one of its headers, so a node still catching up shows as syncing.
pub(super) fn node_synced(info: &Value) -> bool {
    let (Some(b), Some(h)) = (info["blocks"].as_u64(), info["headers"].as_u64()) else { return false };
    info["initialblockdownload"].as_bool() != Some(true) && h.saturating_sub(b) <= 1
}

/// The note receipts kept per wallet (`remember_receipts`), the newest this many.
const RECEIPTS_KEPT: usize = 500;
static RECEIPTS_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `coins` (`listnotecoins`) with the note receipts this wallet's history showed before (v0.7.14, ux's FRICTION 95:
/// "+10 g" turned into "+0.00001" once part was paid on, as the coin had left the wallet). Each new (txid, house) is
/// kept as first seen, and the whole kept list comes back in `listnotecoins`' shape for `with_notes`. A receipt passed
/// on before any history showed it stays unnamed.
fn remember_receipts(store: &store::Store, wallet: &str, coins: &Value) -> Value {
    let mut now: Vec<(String, u64, u64)> = Vec::new();
    for c in coins.as_array().map(|v| v.as_slice()).unwrap_or(&[]) {
        if let (Some(txid), Some(house), Some(units)) = (c["txid"].as_str(), c["house_id"].as_u64(), c["units"].as_u64()) {
            match now.iter_mut().find(|(t, h, _)| t == txid && *h == house) {
                Some(e) => e.2 += units,
                None => now.push((txid.to_string(), house, units)),
            }
        }
    }
    let _one = RECEIPTS_FILE.lock().unwrap();
    let mut all = store.load_note_receipts();
    let kept = all.wallets.entry(wallet.to_string()).or_default();
    let before = kept.clone();
    for (t, h, u) in now {
        if !kept.iter().any(|(kt, kh, _)| *kt == t && *kh == h) {
            kept.push((t, h, u));
        }
    }
    if kept.len() > RECEIPTS_KEPT {
        let n = kept.len() - RECEIPTS_KEPT;
        kept.drain(..n);
    }
    let out = json!(kept.iter().map(|(t, h, u)| json!({"txid": t, "house_id": h, "units": u})).collect::<Vec<_>>());
    if *kept != before {
        let _ = store.save_note_receipts(&all);
    }
    out
}

/// Note payments in a wallet's history (ux, 12-02): a note rides on 0.00001 sECX, which is all `listtransactions`
/// shows ("+0.00001"). A line gets `notes` ({house, name, units, unit}) when its txid holds a note coin the wallet still
/// has (`listnotecoins`: received) or is a note send a phone made, as this desktop logged it (`sent`: its "sent" log
/// lines). Any other note payment stays as the node lists it, until the node says a credit transaction's type. `grams`:
/// the chain's unit (units are mg, else sats).
fn with_notes(list: &mut Value, coins: &Value, sent: &[Value], houses: &Value, grams: bool) {
    let name_of = |house: u64| -> Value {
        houses.as_array().and_then(|v| v.iter().find(|h| h["id"].as_u64() == Some(house))).map(|h| h["classid"].clone()).unwrap_or(Value::Null)
    };
    let unit = if grams { "mg" } else { "sat" };
    // Received: the note coins each transaction left in this wallet, by house.
    let mut got: HashMap<(String, u64), u64> = HashMap::new();
    for c in coins.as_array().map(|v| v.as_slice()).unwrap_or(&[]) {
        if let (Some(txid), Some(house), Some(units)) = (c["txid"].as_str(), c["house_id"].as_u64(), c["units"].as_u64()) {
            *got.entry((txid.to_string(), house)).or_default() += units;
        }
    }
    // Sent: a phone's note sends that went out, by txid.
    let mut gave: HashMap<String, (u64, u64)> = HashMap::new();
    for e in sent {
        let (Some(txid), Some(house)) = (e["detail"].as_str(), e["house"].as_u64()) else { continue };
        if e["result"] != "sent" || e["kind"] != "note-send" {
            continue;
        }
        let units = if grams {
            e["grams"].as_f64().map(|g| (g * 1000.0).round() as u64)
        } else {
            e["amount"].as_f64().map(|a| (a * 1e8).round() as u64)
        };
        if let Some(u) = units {
            gave.insert(txid.to_string(), (house, u));
        }
    }
    for t in list.as_array_mut().map(|v| v.as_mut_slice()).unwrap_or(&mut []) {
        let txid = t["txid"].as_str().unwrap_or("").to_string();
        let notes = match t["category"].as_str() {
            Some("receive") => got.iter().find(|((id, _), _)| *id == txid).map(|((_, h), u)| (*h, *u)),
            Some("send") => gave.get(&txid).copied(),
            _ => None,
        };
        if let Some((house, units)) = notes {
            t["notes"] = json!({"house": house, "name": name_of(house), "units": units, "unit": unit});
        }
    }
}

/// What a coinbase line is, as the desktop's History tells them apart (TransactionItem.svelte): FreeBank credits a
/// deposit from eCash and a cancelled withdrawal's refund in the coinbase, to addresses labelled so; any other is a
/// block this wallet won. Null for anything else. v0.7.12 (ux's FRICTION 57): the phone said "Mined" for a deposit.
fn coinbase_kind(t: &Value) -> Value {
    let coinbase = matches!(t["category"].as_str(), Some("generate" | "immature" | "orphan"));
    if !coinbase {
        return Value::Null;
    }
    let credit = t["amount"].as_f64().unwrap_or(0.0) > 0.0;
    match t["label"].as_str() {
        Some("sidechain") if credit => json!("deposit"),
        Some("withdrawal refund") if credit => json!("refund"),
        _ => json!("won"),
    }
}

/// A wallet's notes (`listmynotes`) as the phone shows them, with their houses' names, states and types.
fn notes_view(mine: &Value, houses: &Value) -> Value {
    notes_view_in(mine, houses, false, &HashMap::new())
}

/// The same, saying the chain's note unit (v0.7.1): on a gram-notes chain each line carries its mg as well, for the
/// phone page to show grams (its "amount" fields stay as before for a page that predates it), and its house's bid in
/// sats a gram (Gold B: `bids`, house id to bid; absent: no rate posted).
fn notes_view_in(mine: &Value, houses: &Value, grams: bool, bids: &HashMap<u64, u64>) -> Value {
    let houses = houses.as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let list = mine
        .as_array()
        .map(|v| v.as_slice())
        .unwrap_or(&[])
        .iter()
        .map(|n| {
            let id = n["house_id"].as_u64().unwrap_or(0);
            let house = houses.iter().find(|h| h["id"].as_u64() == Some(id));
            let units = n["units"].as_u64().unwrap_or(0);
            let redeemable = n["redeemable_units"]
                .as_u64()
                .unwrap_or(if n["redeemable"] == true { units } else { 0 });
            let state = n["house_status"].as_str().unwrap_or("").chars().next().unwrap_or('?');
            json!({
                "house": id,
                "name": house.map(|h| h["classid"].clone()).unwrap_or(Value::Null),
                "state": state.to_string(),
                "state_name": state_name(state),
                "amount": to_ecx(units),
                "demanded": to_ecx(n["demanded_units"].as_u64().unwrap_or(0)),
                "redeemable": to_ecx(redeemable),
                "can_redeem": n["redeemable"] == true,
                "can_demand": n["demandable"] == true,
                "rate_bps": house.map(|h| h["defer_interest_bps"].clone()).unwrap_or(Value::Null),
                "type": house_type(house),
                "unit": if grams { "mg" } else { "sat" },
                "units_mg": if grams { json!(units) } else { Value::Null },
                "demanded_mg": if grams { n["demanded_units"].clone() } else { Value::Null },
                "redeemable_mg": if grams { json!(redeemable) } else { Value::Null },
                "price_sats_per_gram": if grams { json!(bids.get(&id)) } else { Value::Null },
                // v0.7.16 (node v1.2.10): of `units`, those in coins still waiting for a block, in the chain's note
                // unit (sats, or mg on a gram chain), so the till says Paid once a payment is in a block; null from an
                // older node, which can't tell (the till then says Received, as before).
                "pending_units": n["pending_units"].as_u64().map_or(Value::Null, |p| json!(p.min(units))),
            })
        })
        .collect();
    Value::Array(list)
}

fn plausible_address(a: &str) -> bool {
    const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    a.starts_with('X') && (26..=35).contains(&a.len()) && a.chars().all(|c| B58.contains(c))
}

/// The running phone links, by their folder (`app_dir/phone`). A link keeps its own copy of the hosted list and saves
/// it whole at every change, so the node's start sweeps the deleted copies out of that copy, under its lock (v0.7.14
/// candidate 1, ux: a sweep of the file alone was written back over within minutes, and a deleted copy stayed
/// "deleting" for good). Held while a link loads its list, so no sweep falls between the load and the registration.
pub(super) static LIVE: Mutex<Vec<(PathBuf, std::sync::Weak<Phone>)>> = Mutex::new(Vec::new());

impl Phone {
    /// Load (or make) the desktop key, the device list and the link's settings from `app_dir/phone`.
    /// Sends still held when the app last stopped are cancelled here, never paid.
    /// Frames for the phones come out of the returned receiver; `carrier::run` takes it.
    pub fn new(
        app_dir: &Path,
        rpc: Arc<dyn Rpc>,
        events: Arc<dyn Events>,
        clock: Clock,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Value>), String> {
        let store = Store::new(app_dir);
        let d = store.desktop_key()?;
        let nkey = store.nostr_key()?;
        let d_pub = crypto::pub_b64u(&d.public_key());
        let mut devices = store.load_devices();
        // Names stored by an earlier version are cleaned the same way before they are shown.
        for d in devices.devices.iter_mut() {
            d.name = clean_name(&d.name);
        }
        let config = store.load_config();
        let saved = store.load_held();
        let mut live = LIVE.lock().unwrap();
        let mut hosted = store.load_hosted();
        for h in hosted.phones.iter_mut() {
            h.name = clean_name(&h.name);
        }
        let (out, rx) = mpsc::unbounded_channel();
        let phone = Arc::new(Self {
            store,
            d,
            d_pub,
            devices: Mutex::new(devices),
            config: Mutex::new(config),
            pairing: Mutex::default(),
            chans: Mutex::default(),
            idle: Mutex::default(),
            auth: Mutex::default(),
            held: Mutex::default(),
            cancelled: Mutex::new(saved.cancelled),
            finals: Mutex::default(),
            held_ttl: AtomicU64::new(HELD_TTL_SECS),
            background: std::sync::atomic::AtomicBool::new(false),
            waker: Mutex::new(None),
            starting: std::sync::atomic::AtomicBool::new(false),
            wake_failure: Mutex::new(None),
            pass: Mutex::new(None),
            wallet_gate: tokio::sync::Mutex::new(()),
            relock: Mutex::new(Arc::default()),
            approvals: Mutex::default(),
            approve_secs: AtomicU64::new(APPROVE_SECS),
            grants: Mutex::default(),
            granting: Mutex::default(),
            grant_refused: Mutex::default(),
            hosted: Mutex::new(hosted),
            invites: Mutex::default(),
            hosted_asks: Mutex::default(),
            maker: Mutex::new(None),
            out,
            wake_nostr: tokio::sync::Notify::new(),
            bye_all: tokio::sync::Notify::new(),
            bye_said: tokio::sync::Notify::new(),
            nostr_status: Mutex::new(LinkStatus { state: "off".into(), detail: String::new() }),
            nkey,
            gone_np: Mutex::default(),
            rpc,
            events,
            clock,
        });
        live.retain(|(dir, w)| w.strong_count() > 0 && *dir != phone.store.dir);
        live.push((phone.store.dir.clone(), Arc::downgrade(&phone)));
        drop(live);
        phone.cancel_after_restart(saved.held);
        phone.post_scheduled();
        Ok((phone, rx))
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    fn today(&self) -> u64 {
        store::day_of(self.now())
    }

    fn held_ttl(&self) -> u64 {
        self.held_ttl.load(Ordering::SeqCst)
    }

    /// How long held sends wait: 10 minutes, shorter only for tests (at least 1 second).
    #[cfg(test)]
    pub fn set_held_ttl(&self, secs: u64) {
        self.held_ttl.store(secs.clamp(1, HELD_TTL_SECS), Ordering::SeqCst);
    }

    // ----- the link's view -------------------------------------------------------------------

    /// Whether the link over Nostr should be up: a phone paired over it (or revoked lately), hosted phones or invites,
    /// or a pairing open on it.
    pub fn nostr_wanted(&self) -> bool {
        if self.devices.lock().unwrap().devices.iter().any(|d| d.np.is_some()) || self.hosting_wanted(true) {
            return true;
        }
        let now = self.now();
        if self.gone_np.lock().unwrap().values().any(|until| now < *until) {
            return true;
        }
        let p = self.pairing.lock().unwrap();
        p.asks.iter().any(|a| carrier::is_nostr(a.ch))
            || p.code.as_ref().is_some_and(|c| c.state == CodeState::Live && now < c.expires)
    }

    /// Wake the link: something it may have to do (or stop doing) changed.
    fn wake_links(&self) {
        self.wake_nostr.notify_one();
    }

    /// The Nostr keys the link over Nostr listens to: the phones paired over it.
    pub fn nostr_keys(&self) -> std::collections::HashSet<String> {
        let mut keys: std::collections::HashSet<String> =
            self.devices.lock().unwrap().devices.iter().filter_map(|d| d.np.clone()).collect();
        keys.extend(self.hosted.lock().unwrap().phones.iter().filter(|h| !h.remove).filter_map(|h| h.np.clone()));
        let now = self.now();
        let mut gone = self.gone_np.lock().unwrap();
        gone.retain(|_, until| now < *until);
        keys.extend(gone.keys().cloned());
        keys
    }

    /// A phone paired over Nostr was revoked or removed: its next hello still gets through, and hears `denied` (L5).
    fn heard_while_gone(&self, np: Option<String>) {
        if let Some(np) = np {
            self.gone_np.lock().unwrap().insert(np, self.now() + GONE_HEARD_SECS);
            self.wake_links();
        }
    }

    /// Over Nostr, a key that isn't a paired phone's gets a channel only for a pair request that opens with a live
    /// pairing code or invite and names that key (security review of v0.6.0, M1): strangers can't use up the channels.
    pub fn pair_opens(&self, d: &Value, np: &str) -> bool {
        if d["t"] != "pair" {
            return false;
        }
        let live = {
            let p = self.pairing.lock().unwrap();
            p.code.as_ref().filter(|c| c.state == CodeState::Live && self.now() < c.expires).map(|c| c.c)
        };
        live.into_iter().chain(self.invite_codes()).any(|c| self.open_pair(d, &c).is_ok_and(|pt| pt["np"].as_str() == Some(np)))
    }

    /// A pair request's plaintext, opened with code `c`.
    fn open_pair(&self, d: &Value, c: &[u8; 16]) -> Result<Value, String> {
        let e = crypto::parse_pub(d["e"].as_str().ok_or("e")?)?;
        let n: [u8; 12] = crypto::unb64u(d["n"].as_str().ok_or("n")?)?.try_into().map_err(|_| "nonce must be 12 bytes")?;
        let ct = crypto::unb64u(d["ct"].as_str().ok_or("ct")?)?;
        let k = crypto::pair_key(&self.d, &e, c);
        serde_json::from_slice(&crypto::open(&k, &n, &ct)?).map_err(|_| "not JSON".into())
    }

    /// A pairing code or an invite is live with a link over Nostr: anyone's events are worth opening, as a pair
    /// request may be among them.
    pub fn nostr_pairing_open(&self) -> bool {
        let now = self.now();
        self.pairing.lock().unwrap().code.as_ref().is_some_and(|c| c.state == CodeState::Live && now < c.expires)
            || self.invites.lock().unwrap().iter().any(|i| i.nostr && !i.used && now < i.expires)
    }

    pub fn nostr_relays(&self) -> Vec<String> {
        self.config.lock().unwrap().nostr_relays.clone()
    }

    /// The relays the link listens on: the list, and for a week after a change the one before it (M5).
    pub fn nostr_listen(&self) -> Vec<String> {
        let c = self.config.lock().unwrap();
        let mut all = c.nostr_relays.clone();
        if self.now() < c.nostr_prev_until {
            for r in &c.nostr_relays_prev {
                if !all.contains(r) {
                    all.push(r.clone());
                }
            }
        }
        all
    }

    /// The phone page's address, for pairing links over Nostr and Face ID.
    pub fn page(&self) -> String {
        self.config.lock().unwrap().page_url.trim_end_matches('/').to_string()
    }

    pub fn set_nostr_status(&self, state: &str, detail: &str) {
        let mut s = self.nostr_status.lock().unwrap();
        if s.state != state || s.detail != detail {
            *s = LinkStatus { state: state.into(), detail: detail.into() };
            drop(s);
            crate::activity::note(&format!("phone link over Nostr: {state}: {detail}"));
            self.events.emit(EV_CHANGED, json!({}));
        }
    }

    pub fn nostr_status(&self) -> LinkStatus {
        self.nostr_status.lock().unwrap().clone()
    }

    /// The link stops for good: the app quits, or takes the link back from this background part. Each page on a
    /// channel over Nostr hears "bye" and starts again with hello, finding whichever FreeBank answers next, rather than
    /// wait on a channel nobody hears and learn it from its next request (ux's FRICTION 104: the first Face ID after a
    /// restart was lost). The link answers nothing after. At once when no page is on a channel, else at most a second.
    pub async fn say_bye(&self) {
        if !self.chans.lock().unwrap().keys().any(|ch| carrier::is_nostr(*ch)) {
            return;
        }
        self.bye_all.notify_one();
        let _ = tokio::time::timeout(Duration::from_secs(1), self.bye_said.notified()).await;
    }

    /// The link over Nostr dropped: every channel with it, and the pair requests that came on them.
    pub fn clear_nostr_channels(&self) {
        self.clear_where(carrier::is_nostr);
    }

    fn clear_where(&self, gone: impl Fn(u64) -> bool) {
        self.chans.lock().unwrap().retain(|ch, _| !gone(*ch));
        self.auth.lock().unwrap().retain(|ch, _| !gone(*ch));
        self.idle.lock().unwrap().retain(|ch, _| !gone(*ch));
        self.hosted_asks.lock().unwrap().retain(|a| !gone(a.ch));
        let mut p = self.pairing.lock().unwrap();
        let before = p.asks.len();
        p.asks.retain(|a| !gone(a.ch));
        if p.asks.len() != before {
            drop(p);
            self.events.emit(EV_CHANGED, json!({}));
        }
    }

    // ----- frames ----------------------------------------------------------------------------

    fn send_clear(&self, ch: u64, d: Value) {
        let _ = self.out.send(json!({"ch": ch, "d": d}));
    }

    /// Seal `msg` for the session on `ch` and queue it. The lock covers the counter and the
    /// queue, so frames leave in counter order.
    fn send_sealed(&self, ch: u64, msg: &Value) -> bool {
        let mut chans = self.chans.lock().unwrap();
        let Some((s, _)) = chans.get_mut(&ch) else { return false };
        let ct = s.tx.seal(&carrier::padded(msg, carrier::is_nostr(ch)));
        let _ = self.out.send(json!({"ch": ch, "d": {"t": "m", "ct": crypto::b64u(&ct)}}));
        true
    }

    /// Every channel with a live session for `device`.
    fn channels_of(&self, device: &str) -> Vec<u64> {
        self.chans.lock().unwrap().iter().filter(|(_, (_, d))| d == device).map(|(c, _)| *c).collect()
    }

    /// One frame from a phone, or a channel's end (`closed`), from the carrier.
    pub fn handle_frame(self: &Arc<Self>, f: Value) {
        // Channels below CH_BASE were the old relay's: nothing carries them since v0.6.8 but the tests' simulated phone.
        if !cfg!(test) && !f["ch"].as_u64().is_some_and(carrier::is_nostr) {
            return;
        }
        if f["t"] == "closed" {
            if let Some(ch) = f["ch"].as_u64() {
                self.chans.lock().unwrap().remove(&ch);
                self.auth.lock().unwrap().remove(&ch);
                self.idle.lock().unwrap().remove(&ch);
                let hosted_gone = self.drop_hosted_asks_on(ch);
                let mut p = self.pairing.lock().unwrap();
                let before = p.asks.len();
                p.asks.retain(|a| a.ch != ch);
                if p.asks.len() != before || hosted_gone {
                    drop(p);
                    self.events.emit(EV_CHANGED, json!({}));
                }
            }
            return;
        }
        let (Some(ch), Some(d)) = (f["ch"].as_u64(), f.get("d")) else { return };
        // Over Nostr, the carrier says whose key the frame came from.
        let np = f["np"].as_str().filter(|_| carrier::is_nostr(ch));
        match d["t"].as_str() {
            Some("pair") => self.on_pair(ch, d, np),
            Some("hello") => self.on_hello(ch, d, np),
            Some("m") => self.on_message(ch, d),
            _ => {}
        }
        self.note_idle(ch);
    }

    /// Start (or keep) the idle clock of a channel with neither a session nor a waiting pair
    /// request; stop it for one that has either.
    fn note_idle(&self, ch: u64) {
        let active = self.chans.lock().unwrap().contains_key(&ch)
            || self.pairing.lock().unwrap().asks.iter().any(|a| a.ch == ch)
            || self.hosted_ask_on(ch);
        let mut idle = self.idle.lock().unwrap();
        if active {
            idle.remove(&ch);
        } else {
            idle.entry(ch).or_insert(self.now());
        }
    }

    /// Drop a phone channel (over Nostr, the carrier says `bye` on it).
    fn close_channel(&self, ch: u64) {
        self.idle.lock().unwrap().remove(&ch);
        let _ = self.out.send(json!({"t": "close", "ch": ch}));
    }

    // ----- pairing ---------------------------------------------------------------------------

    /// Open a pairing over Nostr: a fresh one-use code for 5 minutes (any earlier code stops working).
    /// Returns the URL the QR code shows and when it expires.
    pub fn pair_start(&self) -> Result<(String, u64), String> {
        let c = rand16();
        let expires = self.now() + PAIR_TTL_SECS;
        let url = self.pair_url(&c, expires, None)?;
        let mut p = self.pairing.lock().unwrap();
        p.code = Some(Code { c, expires, state: CodeState::Live });
        // Requests for an earlier code are refused: that code stops working.
        let old: Vec<Ask> = p.asks.drain(..).collect();
        drop(p);
        self.refuse_asks(&old);
        self.wake_links();
        Ok((url, expires))
    }

    /// A pairing (or invite, with `h`) link, v2: the Nostr relays and this desktop's Nostr key, on the phone page's own
    /// address (PHONE_LINK_NOSTR.md §2). (v1 named the old relay and its room, until v0.6.8.)
    pub(super) fn pair_url(&self, c: &[u8; 16], expires: u64, h: Option<Value>) -> Result<String, String> {
        let relays = self.nostr_relays();
        if relays.is_empty() {
            return Err("No Nostr relays are set: add one under Settings › Phone.".into());
        }
        let page = self.page();
        webauthn::origin_for_page(&page).ok_or(format!("The phone page's address {page} isn't usable."))?;
        let mut link = json!({"v": 2, "r": relays, "n": self.nkey.pubkey(), "d": self.d_pub, "c": crypto::b64u(c), "x": expires});
        if let Some(h) = h {
            link["h"] = h;
        }
        Ok(format!("{page}/#pair={}", crypto::b64u(link.to_string().as_bytes())))
    }

    /// Tell these phones no, and let their channels go idle.
    fn refuse_asks(&self, asks: &[Ask]) {
        for a in asks {
            self.send_clear(a.ch, json!({"t": "pair-refused"}));
            self.note_idle(a.ch);
        }
        if !asks.is_empty() {
            self.events.emit(EV_CHANGED, json!({}));
        }
    }

    /// Open a pairing with a known code (the test vectors').
    #[cfg(test)]
    fn test_code(&self, c: [u8; 16]) {
        let mut p = self.pairing.lock().unwrap();
        p.code = Some(Code { c, expires: self.now() + PAIR_TTL_SECS, state: CodeState::Live });
        p.asks.clear();
    }

    fn on_pair(&self, ch: u64, d: &Value, np: Option<&str>) {
        let refuse = || self.send_clear(ch, json!({"t": "pair-refused"}));
        // Over Nostr the request names the phone's Nostr key, and must come from it: its sessions will.
        let np_ok = |pt: &Value| !carrier::is_nostr(ch) || (np.is_some_and(nostr::valid_pubkey) && pt["np"].as_str() == np);
        let open = |c: &[u8; 16]| -> Result<(p256::PublicKey, p256::PublicKey, String, bool), String> {
            let e = crypto::parse_pub(d["e"].as_str().ok_or("e")?)?;
            let n: [u8; 12] = crypto::unb64u(d["n"].as_str().ok_or("n")?)?
                .try_into()
                .map_err(|_| "nonce must be 12 bytes")?;
            let ct = crypto::unb64u(d["ct"].as_str().ok_or("ct")?)?;
            let k = crypto::pair_key(&self.d, &e, c);
            let pt: Value = serde_json::from_slice(&crypto::open(&k, &n, &ct)?).map_err(|_| "not JSON")?;
            if !np_ok(&pt) {
                return Err("not from the phone's own Nostr key".into());
            }
            let phone = crypto::parse_pub(pt["p"].as_str().ok_or("p")?)?;
            Ok((e, phone, clean_name(pt["name"].as_str().unwrap_or("")), pt["hosted"] == true))
        };
        // The pairing code first, then the open invites (v0.2.8). A frame that opens with none of them is refused,
        // and changes nothing; a hosted request needs an invite's code, and an owner's the pairing code.
        let live = {
            let p = self.pairing.lock().unwrap();
            p.code.as_ref().filter(|c| c.state == CodeState::Live && self.now() < c.expires).map(|c| c.c)
        };
        if let Some(c) = live {
            if let Ok((e, phone, name, hosted)) = open(&c) {
                if hosted {
                    return refuse();
                }
                return self.owner_ask(ch, &e, &phone, name, c, np.map(String::from));
            }
        }
        for c in self.invite_codes() {
            if let Ok((e, phone, name, hosted)) = open(&c) {
                if !hosted {
                    return refuse();
                }
                return self.hosted_ask(ch, &e, &phone, name, c, np.map(String::from));
            }
        }
        refuse()
    }

    /// A pair request that opened with the pairing code: "Allow this phone?".
    fn owner_ask(&self, ch: u64, e: &p256::PublicKey, phone: &p256::PublicKey, name: String, c: [u8; 16], np: Option<String>) {
        let refuse = || self.send_clear(ch, json!({"t": "pair-refused"}));
        let mut p = self.pairing.lock().unwrap();
        // A newer pairing code since: this request's is gone.
        if p.code.as_ref().is_none_or(|code| code.c != c || code.state != CodeState::Live) {
            return refuse();
        }
        // A hosted phone can't pair as an owner's too.
        if self.hosted_by_pub(&crypto::pub_b64u(phone)).is_some() {
            return refuse();
        }
        // One waiting request per channel (a later one replaces it), and a few at most.
        p.asks.retain(|a| a.ch != ch);
        if p.asks.len() >= MAX_ASKS {
            return refuse();
        }
        let ask = Ask {
            ch,
            p_pub: crypto::pub_b64u(phone),
            np,
            id: hex::encode(&rand16()[..8]),
            device: Device::id_for(phone),
            name,
            code: crypto::pair_code(&self.d.public_key(), phone, e, &c),
        };
        p.asks.push(ask.clone());
        drop(p);
        // Over Nostr nothing says the desktop is there, so the phone hears that its request arrived (v0.6.0).
        if carrier::is_nostr(ch) {
            self.send_clear(ch, json!({"t": "pair-seen"}));
        }
        crate::activity::note("phone pairing: a phone asks to pair");
        self.events.emit(EV_PAIR, serde_json::to_value(&ask).unwrap());
    }

    /// The pair requests waiting for an answer, oldest first.
    pub fn pair_pending(&self) -> Vec<Ask> {
        self.pairing.lock().unwrap().asks.clone()
    }

    /// "Allow this phone?" answered for one request. Allowing it spends the pairing code and
    /// refuses every other request for it; denying refuses only this one, and the code stays
    /// live for the phone the owner is holding.
    pub fn pair_answer(&self, id: &str, allow: bool) -> Result<(), String> {
        let mut p = self.pairing.lock().unwrap();
        let i = p.asks.iter().position(|a| a.id == id).ok_or("That phone is no longer waiting.")?;
        crate::activity::note(if allow { "phone pairing: allowed" } else { "phone pairing: denied" });
        let expired = p.code.as_ref().is_none_or(|c| self.now() >= c.expires);
        if !allow || expired {
            let ask = p.asks.remove(i);
            let rest: Vec<Ask> = if expired { p.asks.drain(..).collect() } else { vec![] };
            drop(p);
            self.refuse_asks(&[vec![ask], rest].concat());
            return if allow { Err("The pairing code has expired. Make a new one.".into()) } else { Ok(()) };
        }
        let ask = p.asks.remove(i);
        let rest: Vec<Ask> = p.asks.drain(..).collect();
        if let Some(c) = p.code.as_mut() {
            c.state = CodeState::Used;
        }
        drop(p);
        self.refuse_asks(&rest);
        let mut devs = self.devices.lock().unwrap();
        devs.devices.retain(|d| d.p_pub != ask.p_pub);
        devs.devices.push(Device {
            id: ask.device.clone(),
            name: ask.name.clone(),
            p_pub: ask.p_pub.clone(),
            added: self.now(),
            last_seen: None,
            limit_sats: store::DEFAULT_LIMIT_SATS,
            spent_day: 0,
            spent_sats: 0,
            passkey: None,
            np: ask.np.clone(),
        });
        let saved = self.store.save_devices(&devs);
        drop(devs);
        if let Err(e) = saved {
            self.send_clear(ask.ch, json!({"t": "pair-refused"}));
            self.note_idle(ask.ch);
            return Err(e);
        }
        self.send_clear(ask.ch, json!({"t": "paired"}));
        // The phone comes back on a new channel for its first session; this one should go.
        self.note_idle(ask.ch);
        self.events.emit(EV_CHANGED, json!({}));
        // The code is used up: the link over Nostr stops opening strangers' events now, not at its next tick.
        self.wake_links();
        Ok(())
    }

    // ----- devices ---------------------------------------------------------------------------

    pub fn devices(&self) -> Vec<Device> {
        self.devices.lock().unwrap().devices.clone()
    }

    pub fn online(&self, device: &str) -> bool {
        !self.channels_of(device).is_empty()
    }

    /// Forget a phone: its live sessions are cut (it is told `denied`) and its held sends dropped.
    /// Revoking the last phone also turns phone sends off.
    pub fn revoke(&self, id: &str) -> Result<(), String> {
        let mut devs = self.devices.lock().unwrap();
        let before = devs.devices.len();
        let np = devs.devices.iter().find(|d| d.id == id).and_then(|d| d.np.clone());
        devs.devices.retain(|d| d.id != id);
        if devs.devices.len() == before {
            return Err("No such phone.".into());
        }
        self.heard_while_gone(np);
        let none_left = devs.devices.is_empty();
        let saved = self.store.save_devices(&devs);
        drop(devs);
        for ch in self.channels_of(id) {
            self.chans.lock().unwrap().remove(&ch);
            self.auth.lock().unwrap().remove(&ch);
            self.send_clear(ch, json!({"t": "denied"}));
            // And the carrier ends the channel.
            self.close_channel(ch);
        }
        let dropped: Vec<Held> = {
            let mut h = self.held.lock().unwrap();
            let (gone, keep) = h.drain(..).partition(|x| x.device == id && !x.busy);
            *h = keep;
            gone
        };
        self.cancelled.lock().unwrap().retain(|c| c.device != id);
        self.save_held();
        for h in dropped {
            if let Some(c) = h.cleared {
                self.uncount(c);
            }
            self.log_held(&h, "declined", json!("phone revoked"));
        }
        // With no phone left, "Let my phone send while FreeBank is open" serves no one, and Settings
        // no longer shows its switch: the passphrase goes, so a phone paired later starts with phone
        // sends off until they are turned on again.
        if none_left {
            self.forget_passphrase();
            // No phone to wake the node for: the login item goes too (Settings hides its switch then).
            if let Some(app_dir) = self.store.dir.parent() {
                let _ = login_item::set(app_dir, false);
            }
        }
        self.events.emit(EV_CHANGED, json!({}));
        self.wake_links();
        saved
    }

    /// A phone's daily limit. While "Approve sends on my phone" is on, a higher one takes a phone's approval: within
    /// it, that phone pays without the desktop (security re-review H1).
    pub async fn set_limit(&self, id: &str, ecx: f64) -> Result<(), String> {
        let sats = to_sats(ecx)?;
        let (now, name) = {
            let devs = self.devices.lock().unwrap();
            let d = devs.devices.iter().find(|d| d.id == id).ok_or("No such phone.")?;
            (d.limit_sats, d.name.clone())
        };
        if sats > now && self.approve_over().is_some() {
            let text = format!("Let \"{name}\" pay up to {} sECX a day without asking your desktop (now {} sECX)", to_ecx(sats), to_ecx(now));
            self.request_approval(Approve::Change { text }).await?;
        }
        let mut devs = self.devices.lock().unwrap();
        devs.get_mut(id).ok_or("No such phone.")?.limit_sats = sats;
        self.store.save_devices(&devs)
    }

    /// The Nostr relays (v0.6.0): `wss://` addresses (or `ws://` on this computer), at most five, one at least.
    /// Phones paired over Nostr hear the new list in `status` and follow it.
    pub fn set_nostr_relays(&self, relays: &[String]) -> Result<(), String> {
        let mut list: Vec<String> = vec![];
        for r in relays.iter().map(|r| r.trim().trim_end_matches('/').to_string()).filter(|r| !r.is_empty()) {
            if !relays::usable(&r) {
                return Err(format!("{r} isn't a relay address: they look like wss://relay.example.com."));
            }
            if !list.contains(&r) {
                list.push(r);
            }
        }
        if list.is_empty() {
            return Err("Keep one relay at least.".into());
        }
        if list.len() > store::MAX_NOSTR_RELAYS {
            return Err(format!("{} relays at most.", store::MAX_NOSTR_RELAYS));
        }
        let mut c = self.config.lock().unwrap();
        if c.nostr_relays != list {
            // The old relays are still listened to for a week, so phones on them hear the new list (M5). A second
            // change within the week keeps the earlier old ones too, and the week starts over (re-review).
            let mut prev = std::mem::take(&mut c.nostr_relays);
            if self.now() < c.nostr_prev_until {
                for r in std::mem::take(&mut c.nostr_relays_prev) {
                    if !prev.contains(&r) {
                        prev.push(r);
                    }
                }
            }
            prev.retain(|r| !list.contains(r));
            c.nostr_relays_prev = prev;
            c.nostr_prev_until = self.now() + NOSTR_PREV_SECS;
        }
        c.nostr_relays = list;
        let r = self.store.save_config(&c);
        drop(c);
        self.wake_links();
        r
    }

    // ----- session handshake -----------------------------------------------------------------

    fn on_hello(&self, ch: u64, d: &Value, np: Option<&str>) {
        let p_str = d["p"].as_str().unwrap_or("");
        let dev = self.devices.lock().unwrap().by_pub(p_str).map(|x| x.id.clone()).or_else(|| self.hosted_by_pub(p_str));
        // A phone's sessions come over the link it paired on, and over Nostr only from its own Nostr key.
        let dev = dev.filter(|id| {
            let bound = self.np_of(id);
            if carrier::is_nostr(ch) { bound.is_some() && bound.as_deref() == np } else { bound.is_none() }
        });
        let keys = (|| -> Result<_, String> {
            let p = crypto::parse_pub(p_str)?;
            let ep = crypto::parse_pub(d["e"].as_str().ok_or("e")?)?;
            Ok((p, ep))
        })();
        let (Some(dev), Ok((p, ep))) = (dev, keys) else {
            self.chans.lock().unwrap().remove(&ch);
            self.auth.lock().unwrap().remove(&ch);
            return self.send_clear(ch, json!({"t": "denied"}));
        };
        let ed = crypto::random_secret();
        self.accept_hello(ch, &dev, &p, &ep, &ed);
    }

    /// Split out so the tests can fix eD.
    fn accept_hello(&self, ch: u64, dev: &str, p: &p256::PublicKey, ep: &p256::PublicKey, ed: &SecretKey) {
        let (k_pd, k_dp) = crypto::desktop_session_keys(&self.d, ed, p, ep);
        self.chans.lock().unwrap().insert(ch, (Session::desktop(k_pd, k_dp), dev.to_string()));
        let gen = rand::RngCore::next_u64(&mut rand::rngs::OsRng);
        self.auth.lock().unwrap().insert(ch, Auth { gen, ..Default::default() });
        // Revoked while this hello was on its way (security review L2): no session for it.
        if self.device_has_passkey(dev).is_none() {
            self.chans.lock().unwrap().remove(&ch);
            self.auth.lock().unwrap().remove(&ch);
            return self.send_clear(ch, json!({"t": "denied"}));
        }
        if let Some(hid) = hosted::hosted_id(dev) {
            let now = self.now();
            let _ = self.with_hosted(hid, |h| h.last_seen = Some(now));
            self.send_clear(ch, json!({"t": "hello-ok", "e": crypto::pub_b64u(&ed.public_key())}));
            self.events.emit(EV_CHANGED, json!({}));
            return;
        }
        {
            let mut devs = self.devices.lock().unwrap();
            if let Some(x) = devs.get_mut(dev) {
                x.last_seen = Some(self.now());
            }
            let _ = self.store.save_devices(&devs);
        }
        self.send_clear(ch, json!({"t": "hello-ok", "e": crypto::pub_b64u(&ed.public_key())}));
        // A phone with Face ID hears them once the session proves it (auth_open), not before (I4); so do the approvals
        // waiting for it (only phones with Face ID approve).
        if self.passkey_of(dev).is_none() {
            self.tell_restart(ch, dev);
            self.replay_finals(ch, dev);
        }
        self.events.emit(EV_CHANGED, json!({}));
    }

    /// A new session hears the final err of each of its phone's held sends that a restart cancelled.
    fn tell_restart(&self, ch: u64, dev: &str) {
        let (now, ttl) = (self.now(), self.held_ttl());
        let notes: Vec<Cancelled> = self
            .cancelled
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.device == dev && now < c.at.saturating_add(ttl))
            .cloned()
            .collect();
        for c in notes {
            self.send_sealed(ch, &json!({"id": c.req_id, "pending": c.confirm, "err": ERR_RESTARTED}));
        }
    }

    fn on_message(self: &Arc<Self>, ch: u64, d: &Value) {
        let opened = {
            let mut chans = self.chans.lock().unwrap();
            let Some((s, dev)) = chans.get_mut(&ch) else {
                drop(chans);
                return self.send_clear(ch, json!({"t": "closed"}));
            };
            let dev = dev.clone();
            match crypto::unb64u(d["ct"].as_str().unwrap_or("")).and_then(|ct| s.rx.open(&ct)) {
                Ok(pt) => Ok((pt, dev)),
                Err(e) => {
                    chans.remove(&ch);
                    self.auth.lock().unwrap().remove(&ch);
                    Err(e)
                }
            }
        };
        // Out of order or tampered: the session is over; the phone starts again with hello.
        let Ok((pt, dev)) = opened else { return self.send_clear(ch, json!({"t": "closed"})) };
        let Ok(req) = serde_json::from_slice::<Value>(&pt) else { return };
        let me = self.clone();
        tokio::spawn(async move {
            let id = req["id"].clone();
            let reply = match me.serve(ch, &dev, &req).await {
                Ok(v) => json!({"id": id, "ok": v}),
                Err(e) if e == ERR_AUTH_NEEDED => json!({"id": id, "err": e, "auth": "open"}),
                Err(e) if e == ERR_STARTING => json!({"id": id, "err": e, "starting": true}),
                Err(e) => json!({"id": id, "err": e}),
            };
            me.send_sealed(ch, &reply);
        });
    }

    // ----- the narrow door -------------------------------------------------------------------

    async fn serve(self: &Arc<Self>, ch: u64, dev: &str, req: &Value) -> Result<Value, String> {
        // A hosted phone has its own door, and never this one (v0.2.8).
        if let Some(hid) = hosted::hosted_id(dev) {
            return self.serve_hosted(ch, dev, hid, req).await;
        }
        let a = &req["a"];
        let m = req["m"].as_str().unwrap_or("");
        // A request that was on its way when the phone was revoked (security review L2).
        if !self.devices.lock().unwrap().devices.iter().any(|d| d.id == dev) {
            return Err("This phone was removed on the desktop.".into());
        }
        // Face ID first, for a phone that added a passkey (PROTOCOL.md, "Face ID: passkeys").
        match m {
            "auth-start" => {
                if a["for"] == "add" {
                    self.first_passkey_allowed(dev)?;
                }
                return self.auth_start(ch, dev, a);
            }
            "auth" => return self.auth_open(ch, dev, a),
            // Its own Face ID (an assertion over the approval's challenge), or a decline: not behind the session's.
            "approve" => return self.approve_answer(ch, dev, a),
            // The same for an invited phone asking to join (v0.2.8).
            "allow" => return self.allow_answer(ch, dev, a),
            "passkey-add" => {
                self.first_passkey_allowed(dev)?;
                let r = self.passkey_add(ch, dev, a);
                if r.is_ok() {
                    self.grants.lock().unwrap().remove(dev);
                }
                return r;
            }
            _ if !self.verified(ch, dev) => return Err(ERR_AUTH_NEEDED.into()),
            _ => {}
        }
        // A paired phone, past its session and Face ID: in daemon mode this starts the node.
        self.wake();
        if matches!(
            m,
            "balance" | "history" | "receive" | "status" | "send" | "notes" | "houses" | "note-send" | "note-redeem"
                | "note-demand"
        ) {
            if self.starting.load(Ordering::SeqCst) {
                return Err(ERR_STARTING.into());
            }
            if let Some(why) = self.wake_failure.lock().unwrap().clone() {
                return Err(why);
            }
        }
        match m {
            // Changing Face ID takes Face ID again, over its own challenge (M1): a session proved
            // earlier doesn't do.
            "passkey-set" => {
                let sends = a["sends"].as_bool().ok_or("sends is true or false")?;
                self.check_assertion(ch, dev, "change", &a["auth"], None)?;
                self.with_passkey(dev, |k| k.sends = sends)?;
                Ok(json!({}))
            }
            "passkey-remove" => {
                self.check_assertion(ch, dev, "change", &a["auth"], None)?;
                self.with_device(dev, |d| d.passkey = None)?;
                Ok(json!({}))
            }
            "balance" => {
                let confirmed = self.rpc.call("getbalance", vec![]).await?.as_f64().ok_or("bad balance")?;
                let pending = match self.rpc.call("getunconfirmedbalance", vec![]).await {
                    Ok(v) => v.as_f64().unwrap_or(0.0),
                    Err(_) => 0.0,
                };
                Ok(json!({"confirmed": confirmed, "pending": pending}))
            }
            "history" => {
                let count = a["count"].as_u64().unwrap_or(20).clamp(1, HISTORY_MAX);
                let mut r = self.rpc.call("listtransactions", vec![json!("*"), json!(count)]).await?;
                // A wallet restored from its words: its deposits told from the coinbase, as on the desktop.
                if let Some(rows) = r.as_array_mut() {
                    crate::deposit_mark::mark_list(&mut Door { rpc: &*self.rpc, wallet: None }, rows).await;
                }
                let mut list = history_view(&r);
                // Note payments by name (ux, 12-02): only with the unit known, or grams could read as sats.
                if let Ok(grams) = self.grams().await {
                    let coins = self.rpc.call("listnotecoins", vec![]).await.unwrap_or(Value::Null);
                    let coins = remember_receipts(&self.store, "", &coins);
                    let houses = self.rpc.call("listhouses", vec![]).await.unwrap_or(Value::Null);
                    let sent: Vec<Value> = self.store.recent_sends(SENT_LOOKBACK).into_iter().filter(|e| e["hosted"].is_null()).collect();
                    with_notes(&mut list, &coins, &sent, &houses, grams);
                }
                Ok(list)
            }
            "receive" => {
                // A new wallet gives out no address until it has its passphrase and recovery words
                // (the desktop's address screens wait the same way, recovery::addresses_held).
                let info = self.rpc.call("getwalletinfo", vec![]).await?;
                if self.store.dir.parent().is_some_and(|app_dir| crate::recovery::addresses_held(&info, app_dir)) {
                    return Err(crate::recovery::WALLET_NOT_SET_UP.into());
                }
                let r = self.rpc.call("getnewaddress", vec![json!(""), json!("legacy")]).await?;
                if let (Some(app_dir), Some(a)) = (self.store.dir.parent(), r.as_str()) {
                    crate::given::record(app_dir, "freebank", a, None, &format!("phone: {}", self.device_name(dev)));
                }
                // And the wallet's member addresses, for being paid in a members-only house's notes (v0.2.8).
                let rpc = self.rpc.clone();
                let members = hosted::member_addresses(move |m, p| {
                    let rpc = rpc.clone();
                    async move { rpc.call(m, p).await.map_err(|e| e.plain()) }
                })
                .await;
                Ok(json!({"address": r.as_str().ok_or("bad address")?, "members": members}))
            }
            "status" => {
                let r = self.rpc.call("getblockchaininfo", vec![]).await?;
                let synced = node_synced(&r);
                let left = self.devices.lock().unwrap().devices.iter().find(|d| d.id == dev).map(|d| d.left_on(self.today()));
                let key = self.passkey_of(dev);
                let mut st = json!({
                    "blocks": r["blocks"], "synced": synced, "limit_left": to_ecx(left.unwrap_or(0)),
                    "face_id": key.is_some(), "face_id_sends": key.is_some_and(|k| k.sends),
                    // v0.2.5: this desktop answers notes, houses and the note actions.
                    "credit": true,
                    // Turning Face ID on here waits for another phone's approval first (security review M2).
                    "add_asks": self.first_passkey_asks(dev),
                    // v0.7.13: how long a block takes on this network, for the phone's waits (ux, 12-02).
                    "block_wait": crate::network::current().block_wait,
                    // v0.7.14: what notes are counted in here ("mg" or "sat"), for a wallet that holds none yet (ux,
                    // 12-03: "0.00 sECX in uxtwo's notes" on a gram chain).
                    "note_unit": if r["note_unit"].as_str() == Some("mg") { "mg" } else { "sat" },
                });
                // Over Nostr (v0.6.0): the relays, so a phone follows a changed list.
                if self.np_of(dev).is_some() {
                    st["relays"] = json!(self.nostr_relays());
                }
                Ok(st)
            }
            "notes" => self.notes().await,
            // Hosted wallets (v0.2.8): this wallet's members-only houses, and an invite into one.
            "houses-mine" => self.houses_mine().await,
            // A phone moving a hosted wallet to this computer says so first (the re-review of v0.2.8, N3): the desktop
            // shows the address, and says whether it is this wallet's, so a wrong computer can't take the money unseen.
            "move-notice" => {
                let address = a["address"].as_str().unwrap_or("").trim().to_string();
                let mine = self.rpc.call("getaddressinfo", vec![json!(address)]).await.is_ok_and(|i| i["ismine"] == true);
                self.events.emit(
                    EV_MOVE_NOTICE,
                    json!({"device": self.device_name(dev), "address": address, "house_name": a["house_name"], "mine": mine}),
                );
                Ok(json!({"mine": mine}))
            }
            "invite" => self.invite(ch, dev, a).await,
            "houses" => {
                let r = self.rpc.call("listhouses", vec![]).await?;
                let grams = self.grams().await?;
                Ok(Value::Array(r.as_array().map(|v| v.as_slice()).unwrap_or(&[]).iter().map(|h| house_view_in(h, grams)).collect()))
            }
            "send" | "note-send" | "note-redeem" | "note-demand" => {
                // Signed by this phone's own Face ID: the desktop's approval needn't ask for it again (security review M1).
                let face_id = self.passkey_of(dev).is_some_and(|k| k.sends);
                if face_id {
                    self.check_assertion(ch, dev, "send", &a["auth"], None)?;
                }
                let kind = Kind::from_method(m).expect("one of the four");
                let r = if kind == Kind::Send {
                    self.send(dev, req, face_id).await
                } else {
                    self.note_action(dev, req, kind, face_id).await
                };
                // A held send remembers the session that asked (N1).
                if let Some(confirm) = r.as_ref().ok().and_then(|v| v["pending"].as_str()) {
                    if let Some(h) = self.held.lock().unwrap().iter_mut().find(|h| h.confirm == confirm) {
                        h.ch = ch;
                    }
                }
                r
            }
            _ => Err("unknown method".into()),
        }
    }

    // ----- Face ID: passkeys -----------------------------------------------------------------

    /// A phone's Nostr key, if it paired over Nostr (owner's or hosted).
    fn np_of(&self, dev: &str) -> Option<String> {
        if let Some(hid) = hosted::hosted_id(dev) {
            return self.hosted.lock().unwrap().phones.iter().find(|h| h.id == hid).and_then(|h| h.np.clone());
        }
        self.devices.lock().unwrap().devices.iter().find(|d| d.id == dev).and_then(|d| d.np.clone())
    }

    /// The origin and relying party a phone's Face ID belongs to: the page it paired on, the phone page's address. (Over
    /// the old relay, until v0.6.8, it was the relay's host; a phone paired there can't connect now.)
    fn page_origin(&self) -> Option<(String, String)> {
        webauthn::origin_for_page(&self.page())
    }

    fn passkey_of(&self, dev: &str) -> Option<store::Passkey> {
        if let Some(hid) = hosted::hosted_id(dev) {
            return self.hosted_get(hid).and_then(|h| h.passkey);
        }
        self.devices.lock().unwrap().devices.iter().find(|d| d.id == dev).and_then(|d| d.passkey.clone())
    }

    /// Keep (or drop) a phone's passkey: an owner's or a hosted one.
    fn set_passkey(&self, dev: &str, key: Option<store::Passkey>) -> Result<(), String> {
        if let Some(hid) = hosted::hosted_id(dev) {
            self.with_hosted(hid, |h| h.passkey = key)?;
            self.events.emit(EV_CHANGED, json!({}));
            return Ok(());
        }
        self.with_device(dev, |d| d.passkey = key)
    }

    /// Change a device and save the list.
    fn with_device(&self, dev: &str, f: impl FnOnce(&mut Device)) -> Result<(), String> {
        let mut devs = self.devices.lock().unwrap();
        let d = devs.get_mut(dev).ok_or("This phone was removed on the desktop.")?;
        f(d);
        self.store.save_devices(&devs)?;
        drop(devs);
        self.events.emit(EV_CHANGED, json!({}));
        Ok(())
    }

    fn with_passkey(&self, dev: &str, f: impl FnOnce(&mut store::Passkey)) -> Result<(), String> {
        let mut found = false;
        self.with_device(dev, |d| {
            if let Some(k) = d.passkey.as_mut() {
                found = true;
                f(k);
            }
        })?;
        if found { Ok(()) } else { Err("This phone has no Face ID set up.".into()) }
    }

    /// The session may use the narrow door: its phone has no passkey, or the session proved it lately
    /// (within `VERIFIED_IDLE_SECS` of its last request and `VERIFIED_MAX_SECS` of the proof). Each
    /// request that passes counts as use.
    fn verified(&self, ch: u64, dev: &str) -> bool {
        let Some(has_key) = self.device_has_passkey(dev) else { return false };
        if !has_key {
            return true;
        }
        let now = self.now();
        let mut auth = self.auth.lock().unwrap();
        let Some(s) = auth.get_mut(&ch) else { return false };
        match s.verified {
            Some((at, used)) if now <= used + VERIFIED_IDLE_SECS && now <= at + VERIFIED_MAX_SECS => {
                s.verified = Some((at, now));
                true
            }
            _ => {
                s.verified = None;
                false
            }
        }
    }

    /// Whether the device has a passkey; None if it is gone.
    fn device_has_passkey(&self, dev: &str) -> Option<bool> {
        if let Some(hid) = hosted::hosted_id(dev) {
            return self.hosted_get(hid).filter(|h| !h.remove).map(|h| h.passkey.is_some());
        }
        self.devices.lock().unwrap().devices.iter().find(|d| d.id == dev).map(|d| d.passkey.is_some())
    }

    /// May this session hear its phone's news (held sends' outcomes)? Without a passkey, yes; with
    /// one, only once it proved it and the proof hasn't lapsed (I4). Reading doesn't count as use.
    fn may_hear(&self, ch: u64, dev: &str) -> bool {
        match self.device_has_passkey(dev) {
            None => false,
            Some(false) => true,
            Some(true) => {
                let now = self.now();
                self.auth.lock().unwrap().get(&ch).and_then(|s| s.verified).is_some_and(|(at, used)| {
                    now <= used + VERIFIED_IDLE_SECS && now <= at + VERIFIED_MAX_SECS
                })
            }
        }
    }

    /// The session proved the passkey just now: if it is still the session whose challenge was used.
    fn mark_verified(&self, ch: u64, gen: u64) {
        let now = self.now();
        if let Some(s) = self.auth.lock().unwrap().get_mut(&ch).filter(|s| s.gen == gen) {
            s.verified = Some((now, now));
        }
    }

    /// `auth-start`: a fresh challenge for this session and purpose.
    fn auth_start(&self, ch: u64, dev: &str, a: &Value) -> Result<Value, String> {
        let purpose = a["for"].as_str().unwrap_or("");
        if !matches!(purpose, "open" | "send" | "add" | "change" | "invite") {
            return Err("for is open, send, add, change or invite".into());
        }
        let mut c = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut c);
        let mut auth = self.auth.lock().unwrap();
        let s = auth.get_mut(&ch).ok_or("no session")?;
        s.challenges.insert(purpose.to_string(), (c, self.now() + CHALLENGE_SECS));
        drop(auth);
        let mut reply = json!({"challenge": crypto::b64u(&c)});
        if let Some(k) = self.passkey_of(dev) {
            reply["cred"] = json!(k.cred);
        }
        Ok(reply)
    }

    /// Check an assertion over this session's live challenge for `purpose`, which it uses up either
    /// way. With the phone's stored passkey (its counter checked and updated under one lock, I3), or
    /// `new_pk` (a passkey being added). The new counter, and the session generation it belongs to.
    fn check_assertion(&self, ch: u64, dev: &str, purpose: &str, x: &Value, new_pk: Option<&[u8]>) -> Result<(u32, u64), String> {
        let live = {
            let mut auth = self.auth.lock().unwrap();
            auth.get_mut(&ch).map(|s| (s.challenges.remove(purpose), s.gen))
        };
        let Some((Some((challenge, until)), gen)) = live else { return Err(ERR_AUTH_FAILED.into()) };
        if self.now() > until {
            return Err(ERR_AUTH_FAILED.into());
        }
        let (origin, rp_id) = self.page_origin().ok_or(ERR_AUTH_FAILED)?;
        let part = |k: &str| crypto::unb64u(x[k].as_str().unwrap_or("")).map_err(|_| ERR_AUTH_FAILED.to_string());
        let (ad, cdj, sig) = (part("ad")?, part("cdj")?, part("sig")?);
        let check = |pk: &[u8], stored: u32| {
            webauthn::verify(pk, &rp_id, &origin, &challenge, &ad, &cdj, &sig, stored).map_err(|_| ERR_AUTH_FAILED.to_string())
        };
        if let Some(pk) = new_pk {
            return check(pk, 0).map(|c| (c, gen));
        }
        self.check_stored(dev, &challenge, x).map(|c| (c, gen))
    }

    /// An assertion over `challenge` by `dev`'s stored passkey; its signature counter is kept.
    fn check_stored(&self, dev: &str, challenge: &[u8; 32], x: &Value) -> Result<u32, String> {
        let (origin, rp_id) = self.page_origin().ok_or(ERR_AUTH_FAILED)?;
        let part = |k: &str| crypto::unb64u(x[k].as_str().unwrap_or("")).map_err(|_| ERR_AUTH_FAILED.to_string());
        let (ad, cdj, sig) = (part("ad")?, part("cdj")?, part("sig")?);
        if let Some(hid) = hosted::hosted_id(dev) {
            let mut list = self.hosted.lock().unwrap();
            let key = list.phones.iter_mut().find(|h| h.id == hid).and_then(|h| h.passkey.as_mut()).ok_or("This phone has no Face ID set up.")?;
            let count = webauthn::verify(&crypto::unb64u(&key.pk)?, &rp_id, &origin, challenge, &ad, &cdj, &sig, key.count)
                .map_err(|_| ERR_AUTH_FAILED.to_string())?;
            if count != key.count {
                key.count = count;
                self.store.save_hosted(&list)?;
            }
            return Ok(count);
        }
        let mut devs = self.devices.lock().unwrap();
        let key = devs.get_mut(dev).and_then(|d| d.passkey.as_mut()).ok_or("This phone has no Face ID set up.")?;
        let count = webauthn::verify(&crypto::unb64u(&key.pk)?, &rp_id, &origin, challenge, &ad, &cdj, &sig, key.count)
            .map_err(|_| ERR_AUTH_FAILED.to_string())?;
        if count != key.count {
            key.count = count;
            self.store.save_devices(&devs)?;
        }
        Ok(count)
    }

    /// `auth`: the session proves the phone's passkey.
    fn auth_open(&self, ch: u64, dev: &str, a: &Value) -> Result<Value, String> {
        let (_, gen) = self.check_assertion(ch, dev, "open", a, None)?;
        self.mark_verified(ch, gen);
        // The restart notices and held sends' outcomes it didn't hear before proving the passkey (I4, N1), and the
        // approvals waiting for it.
        self.tell_restart(ch, dev);
        self.replay_finals(ch, dev);
        self.tell_approvals(ch, dev);
        self.tell_allows(ch, dev);
        Ok(json!({}))
    }

    /// `passkey-add`: keep a new passkey once an assertion shows it works. Replacing one takes the old
    /// one too, now: an assertion over a "change" challenge in `a.auth` (M1).
    fn passkey_add(&self, ch: u64, dev: &str, a: &Value) -> Result<Value, String> {
        if !self.verified(ch, dev) {
            return Err(ERR_AUTH_NEEDED.into());
        }
        if self.passkey_of(dev).is_some() {
            self.check_assertion(ch, dev, "change", &a["auth"], None)?;
        }
        let pk = crypto::unb64u(a["pk"].as_str().unwrap_or("")).map_err(|_| "bad key")?;
        if pk.len() != 65 || p256::ecdsa::VerifyingKey::from_sec1_bytes(&pk).is_err() {
            return Err("That isn't a P-256 passkey.".into());
        }
        let cred = a["cred"].as_str().unwrap_or("");
        if !(1..=1023).contains(&crypto::unb64u(cred).map(|c| c.len()).unwrap_or(0)) {
            return Err("bad credential id".into());
        }
        let sends = a["sends"].as_bool().unwrap_or(false);
        let (count, gen) = self.check_assertion(ch, dev, "add", a, Some(&pk))?;
        let key = store::Passkey { pk: crypto::b64u(&pk), cred: cred.to_string(), sends, count, added: self.now() };
        self.set_passkey(dev, Some(key))?;
        self.mark_verified(ch, gen);
        Ok(json!({}))
    }

    /// Desktop Settings: "Remove Face ID" for a phone that lost its passkey.
    pub fn remove_passkey(&self, dev: &str) -> Result<(), String> {
        // A hosted phone's too ("h:<id>"), for one that lost its passkey (security review of v0.2.8, info).
        self.set_passkey(dev, None)
    }

    /// The desktop's "Remove Face ID": while "Approve sends on my phone" is on, a phone approves it first, since that
    /// phone then opens and pays without Face ID (security re-review H1).
    pub async fn remove_passkey_asked(&self, dev: &str) -> Result<(), String> {
        if self.approve_over().is_some() && self.passkey_of(dev).is_some() {
            let text = format!("Remove Face ID from \"{}\": it then opens and pays without it", self.device_name(dev));
            self.request_approval(Approve::Change { text }).await?;
        }
        self.remove_passkey(dev)
    }

    fn device_name(&self, dev: &str) -> String {
        if let Some(hid) = hosted::hosted_id(dev) {
            return self.hosted_get(hid).map(|h| h.name).unwrap_or_default();
        }
        self.devices.lock().unwrap().devices.iter().find(|d| d.id == dev).map(|d| d.name.clone()).unwrap_or_default()
    }

    fn log(&self, dev: &str, name: &str, p: &Pending, result: &str, detail: Value) {
        let mut entry = json!({
            "time": self.now(), "device": dev, "name": name, "address": p.address,
            "amount": to_ecx(p.worth()), "result": result, "detail": detail,
        });
        with_kind(&mut entry, p.kind, p.house);
        with_grams(&mut entry, p);
        self.write_log(entry);
    }

    /// A held send's lines carry its id, so Settings lists it once, with its latest state.
    fn log_held(&self, h: &Held, result: &str, detail: Value) {
        let mut entry = json!({
            "time": self.now(), "device": h.device, "name": h.name, "address": h.address,
            "amount": to_ecx(h.pending().worth()), "result": result, "detail": detail, "held": h.confirm,
        });
        with_kind(&mut entry, h.kind, h.house);
        with_grams(&mut entry, &h.pending());
        self.write_log(entry);
    }

    fn write_log(&self, entry: Value) {
        // Not the sends that went through: their time could pick them out on the explorer.
        match entry["result"].as_str() {
            Some("sent") => {}
            r => crate::activity::note(&format!("phone send: {}", r.unwrap_or("?"))),
        }
        self.store.log_send(&entry);
        self.events.emit(EV_SEND, entry);
    }

    /// Take `sats` from the phone's allowance for `day` if it fits.
    fn reserve(&self, dev: &str, sats: u64, day: u64) -> bool {
        let mut devs = self.devices.lock().unwrap();
        let ok = devs.reserve(dev, sats, day);
        if ok {
            let _ = self.store.save_devices(&devs);
        }
        ok
    }

    /// Give back a reservation whose send didn't go out.
    fn release(&self, dev: &str, sats: u64, day: u64) {
        let mut devs = self.devices.lock().unwrap();
        devs.release(dev, sats, day);
        let _ = self.store.save_devices(&devs);
    }

    async fn send(&self, dev: &str, req: &Value, face_id: bool) -> Result<Value, String> {
        let a = &req["a"];
        let address = a["address"].as_str().unwrap_or("").trim().to_string();
        if !plausible_address(&address) {
            return Err("That isn't a FreeBank address (it starts with X).".into());
        }
        let sats = store::json_to_sats(&a["amount"])?;
        if sats == 0 {
            return Err("amount must be more than zero".into());
        }
        // The node's own check (checksum, network) before anything is reserved or held.
        let v = self.rpc.call("validateaddress", vec![json!(address)]).await?;
        if v["isvalid"] != true {
            return Err("That isn't a valid FreeBank address.".into());
        }
        self.act(dev, req, Pending { kind: Kind::Send, house: None, address, sats, price: None }, face_id).await
    }

    /// A phone's note action (v0.2.5): send notes of a house to an address, redeem them for sECX, or demand them. The
    /// amount is in sECX, as the desktop's Notes tab takes it (1 unit is 1 sat), and counts against the daily limit.
    /// Whether the node counts notes in mg (getblockchaininfo's `note_unit`, FreeBank v1.1.0 and later).
    async fn grams(&self) -> Result<bool, String> {
        let r = self.rpc.call("getblockchaininfo", vec![]).await.map_err(|e| e.plain())?;
        Ok(r["note_unit"].as_str() == Some("mg"))
    }

    async fn note_action(&self, dev: &str, req: &Value, kind: Kind, face_id: bool) -> Result<Value, String> {
        let a = &req["a"];
        let house = a["house"].as_u64().ok_or("Which house's notes?")?;
        // v0.7.2: on a gram-notes chain (or when the unit can't be read: refused) the page sends whole mg, and the notes
        // count against the daily limit at the house's highest ask in the last 30 days (Gold B, `rate_of`); a page that
        // sends an sECX amount there is refused.
        let (sats, price) = if self.grams().await? {
            let mg = a["units_mg"].as_u64().ok_or(ERR_PAGE_IN_SECX)?;
            (mg, Some(self.house_rate(house).await?.1.ok_or(ERR_NO_RATE)?))
        } else {
            (store::json_to_sats(&a["amount"])?, None)
        };
        if sats == 0 {
            return Err("amount must be more than zero".into());
        }
        let address = if kind == Kind::NoteSend {
            let address = a["address"].as_str().unwrap_or("").trim().to_string();
            if !plausible_address(&address) {
                return Err("That isn't a FreeBank address (it starts with X).".into());
            }
            let v = self.rpc.call("validateaddress", vec![json!(address)]).await?;
            if v["isvalid"] != true {
                return Err("That isn't a valid FreeBank address.".into());
            }
            address
        } else {
            String::new()
        };
        self.act(dev, req, Pending { kind, house: Some(house), address, sats, price }, face_id).await
    }

    /// A house's rate now (`gethousecapital`, Gold B): its bid, and the price a limit counts its notes at (`rate_of`).
    async fn house_rate(&self, house: u64) -> Result<(Option<u64>, Option<u64>), String> {
        let r = self.rpc.call("gethousecapital", vec![json!(house)]).await.map_err(|e| e.plain())?;
        Ok(rate_of(&r))
    }

    /// Pay `p` within the phone's limit, or hold it for the desktop (or, with the app closed, refuse it). A note
    /// action's fee and carriers count against the limit too (security review M3). `face_id`: this phone's Face ID
    /// signed it.
    async fn act(&self, dev: &str, req: &Value, p: Pending, face_id: bool) -> Result<Value, String> {
        let name = self.device_name(dev);
        let day = self.today();
        let cost = p.cost();
        if !self.reserve(dev, cost, day) {
            return self.hold_or_refuse(dev, &name, &p, req, "limit", face_id);
        }
        let paid = {
            let _gate = self.wallet_gate.lock().await;
            self.pay(&p, None).await
        };
        match paid {
            Ok(txid) => {
                self.log(dev, &name, &p, "sent", txid.clone());
                Ok(json!({"txid": txid}))
            }
            // Within the limit, but the wallet is locked and phone sends aren't on: the desktop
            // decides, and a send it confirms doesn't count against the limit.
            Err(Pay::Locked | Pay::WrongPassphrase) => {
                self.release(dev, cost, day);
                self.hold_or_refuse(dev, &name, &p, req, "locked", face_id)
            }
            Err(Pay::NotTried(e) | Pay::Failed(e)) => {
                self.release(dev, cost, day);
                let e = consolidate_hint(p.kind, e);
                self.log(dev, &name, &p, "failed", json!(e));
                Err(e)
            }
            // It may have gone out: it keeps its place in the phone's limit.
            Err(Pay::MayHaveGone) => {
                self.log(dev, &name, &p, "unknown", json!(ERR_MAY_HAVE_GONE));
                Err(ERR_MAY_HAVE_GONE.into())
            }
        }
    }

    /// The phone's Notes: each house's notes this wallet holds, with what can be done with them. freebankd lists them
    /// only with the wallet unlocked, so a locked wallet is unlocked with the phone-send passphrase for a moment, as for
    /// a send; without that passphrase the phone hears how to allow it.
    async fn notes(&self) -> Result<Value, String> {
        let mine = {
            let _gate = self.wallet_gate.lock().await;
            // Node v0.2.19 and later list notes with the wallet locked (v0.7.1: ask that first, so a phone sees its
            // notes without phone sends on); an older node says the wallet must be unlocked, and the read below does that.
            match self.rpc.call("listmynotes", vec![]).await {
                Ok(v) => return self.notes_answer(v).await,
                Err(e) if e.code == Some(RPC_WALLET_UNLOCK_NEEDED) => {}
                Err(e) => return Err(e.plain()),
            }
            let mut first = true;
            loop {
                let unlocked = match self.unlock_for_send(None).await {
                    Ok(u) => u,
                    Err(Pay::Locked | Pay::WrongPassphrase) => return Err(ERR_NOTES_LOCKED.into()),
                    Err(Pay::NotTried(e) | Pay::Failed(e)) => return Err(e),
                    Err(Pay::MayHaveGone) => return Err(ERR_MAY_HAVE_GONE.into()),
                };
                let r = self.rpc.call("listmynotes", vec![]).await;
                if unlocked {
                    self.lock_wallet().await;
                }
                match r {
                    Ok(v) => break v,
                    // Someone's unlock ran out between our look and the read: look again, once, as pay() does.
                    Err(e) if e.code == Some(RPC_WALLET_UNLOCK_NEEDED) && !unlocked && first => first = false,
                    Err(e) if e.code == Some(RPC_WALLET_UNLOCK_NEEDED) => return Err(ERR_NOTES_LOCKED.into()),
                    Err(e) => return Err(e.plain()),
                }
            }
        };
        self.notes_answer(mine).await
    }

    /// `listmynotes`' answer with the houses' names and states, and the chain's unit.
    async fn notes_answer(&self, mine: Value) -> Result<Value, String> {
        let houses = self.rpc.call("listhouses", vec![]).await.unwrap_or(Value::Null);
        // The unit unread is an error: a guess of sECX would show grams 100,000 times too small.
        let grams = self.grams().await?;
        let bids = self.bids_of(&mine, grams).await;
        Ok(notes_view_in(&mine, &houses, grams, &bids))
    }

    /// On a gram-notes chain, the bid of each house in `mine` (listmynotes) that has posted one: what the page prices
    /// notes at. A hosted wallet's notes need it too, or a shop's till can't count a payment in grams (ux, 12-02).
    pub(super) async fn bids_of(&self, mine: &Value, grams: bool) -> HashMap<u64, u64> {
        let mut bids = HashMap::new();
        if grams {
            let ids: std::collections::BTreeSet<u64> =
                mine.as_array().into_iter().flatten().filter_map(|n| n["house_id"].as_u64()).collect();
            for id in ids {
                if let Ok((Some(bid), _)) = self.house_rate(id).await {
                    bids.insert(id, bid);
                }
            }
        }
        bids
    }

    /// Hold a send for the desktop, or with the app closed (the background part), refuse it: nobody
    /// is there to confirm it.
    fn hold_or_refuse(&self, dev: &str, name: &str, p: &Pending, req: &Value, why: &str, face_id: bool) -> Result<Value, String> {
        if !self.background.load(Ordering::SeqCst) {
            return Ok(self.hold(dev, name, p, req, why, face_id));
        }
        self.log(dev, name, p, "refused", json!({"why": why, "app": "closed"}));
        Err(if why == "limit" { ERR_CLOSED_LIMIT } else { ERR_CLOSED_LOCKED }.into())
    }

    /// The background part runs this phone link (`background.rs`).
    pub fn set_background(&self, on: bool) {
        self.background.store(on, Ordering::SeqCst);
    }

    pub fn is_background(&self) -> bool {
        self.background.load(Ordering::SeqCst)
    }

    /// Daemon mode: `f` runs whenever a paired phone asks for anything, after its session and Face ID checked out.
    pub fn set_waker(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.waker.lock().unwrap() = Some(f);
    }

    /// What makes hosted wallets (v0.2.8). Without it, an allowed hosted phone's wallet fails to be made.
    pub fn set_maker(&self, m: Arc<dyn hosted::Maker>) {
        *self.maker.lock().unwrap() = Some(m);
    }

    /// Daemon mode: the node is starting (requests that need it are answered `ERR_STARTING`), or answers again.
    pub fn set_starting(&self, on: bool) {
        self.starting.store(on, Ordering::SeqCst);
    }

    /// Daemon mode: the node couldn't be started; requests that need it hear `why` until the next try.
    pub fn set_wake_failure(&self, why: Option<String>) {
        *self.wake_failure.lock().unwrap() = why;
    }

    fn wake(&self) {
        let f = self.waker.lock().unwrap().clone();
        if let Some(f) = f {
            f();
        }
    }

    /// Hold a send for the desktop. Returns the phone's reply.
    fn hold(&self, dev: &str, name: &str, p: &Pending, req: &Value, why: &str, face_id: bool) -> Value {
        let h = Held {
            confirm: hex::encode(&rand16()[..8]),
            device: dev.into(),
            name: name.into(),
            address: p.address.clone(),
            sats: p.sats,
            kind: p.kind,
            house: p.house,
            price: p.price,
            at: self.now(),
            why: why.into(),
            req_id: req["id"].clone(),
            face_id,
            busy: false,
            ch: 0,
            cleared: None,
        };
        self.held.lock().unwrap().push(h.clone());
        self.save_held();
        self.log_held(&h, "held", json!({"confirm": h.confirm, "why": why}));
        self.events.emit(EV_HELD, serde_json::to_value(h.view(self.held_ttl())).unwrap());
        json!({"pending": h.confirm, "why": why})
    }

    /// Write held.json: the held sends (except one being paid right now, so a crash mid-send never
    /// tells the phone "nothing was sent") and the restart notices still owed.
    fn save_held(&self) {
        let held: Vec<Held> = self.held.lock().unwrap().iter().filter(|h| !h.busy).cloned().collect();
        let cancelled = self.cancelled.lock().unwrap().clone();
        if let Err(e) = self.store.save_held(&HeldFile { held, cancelled }) {
            eprintln!("phone link: {e}");
        }
    }

    /// At start: every send still held when the app stopped is cancelled, never paid. Its phone is
    /// told on each new session until the send's time would have run out.
    fn cancel_after_restart(&self, saved: Vec<Held>) {
        let (now, ttl) = (self.now(), self.held_ttl());
        let had = {
            let mut c = self.cancelled.lock().unwrap();
            let had = !saved.is_empty() || !c.is_empty();
            c.extend(saved.iter().map(|h| Cancelled {
                confirm: h.confirm.clone(),
                device: h.device.clone(),
                at: h.at,
                req_id: h.req_id.clone(),
            }));
            c.retain(|x| now < x.at.saturating_add(ttl));
            had
        };
        for h in &saved {
            self.log_held(h, "cancelled", json!(ERR_RESTARTED));
        }
        if had {
            self.save_held();
        }
    }

    /// Drop held sends nobody answered in time, telling their phones, and forget restart notices
    /// whose time is up. The app runs this every second (`expire_forever`); the screens run it too.
    pub fn expire(&self) {
        self.expire_pairing();
        self.expire_hosted();
        self.close_idle_channels();
        self.settle_scheduled();
        let (now, ttl) = (self.now(), self.held_ttl());
        let gone: Vec<Held> = {
            let mut h = self.held.lock().unwrap();
            let (gone, keep) = h.drain(..).partition(|x| !x.busy && now >= x.at.saturating_add(ttl));
            *h = keep;
            gone
        };
        let forgot = {
            let mut c = self.cancelled.lock().unwrap();
            let before = c.len();
            c.retain(|x| now < x.at.saturating_add(ttl));
            c.len() != before
        };
        if gone.is_empty() && !forgot {
            return;
        }
        self.save_held();
        let msg = expired_text(ttl);
        for h in &gone {
            if let Some(c) = h.cleared {
                self.uncount(c);
            }
            self.final_reply(h, "err", json!(msg));
            self.log_held(h, "expired", json!(h.confirm));
        }
        if !gone.is_empty() {
            self.events.emit(EV_CHANGED, json!({}));
        }
    }

    /// Pair requests waiting on a code whose 5 minutes are up are refused.
    fn expire_pairing(&self) {
        let mut p = self.pairing.lock().unwrap();
        if p.asks.is_empty() || p.code.as_ref().is_some_and(|c| self.now() < c.expires) {
            return;
        }
        let gone: Vec<Ask> = p.asks.drain(..).collect();
        drop(p);
        self.refuse_asks(&gone);
    }

    /// Close phone channels that have had neither a session nor a waiting pair request for
    /// IDLE_CHANNEL_SECS since their first frame (P5).
    fn close_idle_channels(&self) {
        let now = self.now();
        let due: Vec<u64> = self
            .idle
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, since)| now >= since.saturating_add(IDLE_CHANNEL_SECS))
            .map(|(ch, _)| *ch)
            .collect();
        for ch in due {
            self.close_channel(ch);
        }
    }

    /// Expire held sends on time while the app runs.
    pub async fn expire_forever(self: Arc<Self>) {
        let mut t = tokio::time::interval(Duration::from_secs(1));
        loop {
            t.tick().await;
            self.expire();
        }
    }

    /// A held send's final reply (`ok` or `err`), under its request id and with its confirm id, to
    /// every live session of its phone.
    fn final_reply(&self, h: &Held, key: &str, value: Value) {
        let mut reply = json!({"id": h.req_id, "pending": h.confirm});
        reply[key] = value;
        let now = self.now();
        {
            let mut finals = self.finals.lock().unwrap();
            finals.retain(|(_, until, _)| now < *until);
            finals.push((h.device.clone(), now + self.held_ttl(), reply.clone()));
        }
        for ch in self.channels_of(&h.device) {
            // The session that asked always hears it; others only once they may (I4, N1).
            if ch == h.ch || self.may_hear(ch, &h.device) {
                self.send_sealed(ch, &reply);
            }
        }
    }

    /// Held sends' outcomes from the held time, to a session that reconnected (N1). The page takes only
    /// the ones it is still waiting for.
    fn replay_finals(&self, ch: u64, dev: &str) {
        let now = self.now();
        let replies: Vec<Value> = {
            let mut finals = self.finals.lock().unwrap();
            finals.retain(|(_, until, _)| now < *until);
            finals.iter().filter(|(d, _, _)| d == dev).map(|(_, _, r)| r.clone()).collect()
        };
        for r in replies {
            self.send_sealed(ch, &r);
        }
    }

    pub fn held(&self) -> Vec<HeldView> {
        self.expire();
        let ttl = self.held_ttl();
        self.held.lock().unwrap().iter().map(|h| h.view(ttl)).collect()
    }

    /// A held send's amount and its fee allowance against the wallet's spendable balance. Only sends: a note action
    /// pays from notes, and its fee is small. A balance that can't be read lets the payment try, as before.
    async fn enough_for(&self, confirm: &str) -> Result<(), String> {
        let p = {
            let held = self.held.lock().unwrap();
            let h = held.iter().find(|h| h.confirm == confirm).ok_or("That send is no longer waiting.")?;
            h.pending()
        };
        if p.kind != Kind::Send {
            return Ok(());
        }
        let Ok(bal) = self.rpc.call("getbalance", vec![]).await else { return Ok(()) };
        let Ok(have) = store::json_to_sats(&bal) else { return Ok(()) };
        // Its amount alone: the fee the node picks is smaller than any allowance, so a send of nearly everything can
        // still go.
        let need = p.cost();
        if have < need {
            return Err(format!(
                "Not enough sECX: the wallet has {} and this payment is {}, before its fee. Decline it, or add coins and \
                 try again; it's still waiting.",
                to_ecx(have),
                to_ecx(need)
            ));
        }
        Ok(())
    }

    /// A held note action, just before the desktop pays it (v0.7.2): the chain must still count notes the way it did when
    /// the phone asked (its `price` says grams), and on grams its worth is re-priced at the house's rate now (`rate_of`),
    /// so the desktop's day count and "Approve sends on my phone" see today's figure; with no rate posted it waits.
    async fn recheck_held(&self, confirm: &str) -> Result<(), String> {
        let p = {
            let held = self.held.lock().unwrap();
            held.iter().find(|h| h.confirm == confirm).ok_or("That send is no longer waiting.")?.pending()
        };
        if p.kind == Kind::Send {
            return Ok(());
        }
        let grams = self.grams().await?;
        if grams != p.price.is_some() {
            return Err("The chain counts notes differently from when the phone asked: ask again from the phone.".into());
        }
        if grams {
            let house = p.house.ok_or("Which house's notes?")?;
            let now = self.house_rate(house).await?.1.ok_or(ERR_NO_RATE)?;
            if let Some(h) = self.held.lock().unwrap().iter_mut().find(|h| h.confirm == confirm) {
                h.price = Some(now);
            }
        }
        Ok(())
    }

    /// Take a held send out, unless the desktop is paying it right now.
    fn take_held(&self, confirm: &str) -> Result<Held, String> {
        let h = {
            let mut held = self.held.lock().unwrap();
            let i = held.iter().position(|h| h.confirm == confirm).ok_or("That send is no longer waiting.")?;
            if held[i].busy {
                return Err("That send is being paid right now.".into());
            }
            held.remove(i)
        };
        self.save_held();
        Ok(h)
    }

    /// "Approve sends on my phone", before the desktop pays held payment `confirm` (security review M1): one the asking
    /// phone's own Face ID signed goes ahead; any other counts against the day's amount, or over it waits for a phone's
    /// approval. Once per hold: a try again with the passphrase doesn't ask twice.
    async fn clear_held(&self, confirm: &str) -> Result<(), String> {
        let (skip, p) = {
            let held = self.held.lock().unwrap();
            let h = held.iter().find(|h| h.confirm == confirm).ok_or("That send is no longer waiting.")?;
            let p = h.pending();
            (h.face_id || h.cleared.is_some(), p)
        };
        if skip {
            return Ok(());
        }
        let c = self.clear_desktop(p.desk_cost(), p.approve()).await?;
        let kept = match self.held.lock().unwrap().iter_mut().find(|h| h.confirm == confirm) {
            Some(h) => {
                h.cleared = Some(c);
                true
            }
            None => false,
        };
        if !kept {
            self.uncount(c);
            return Err("That send is no longer waiting.".into());
        }
        Ok(())
    }

    /// Mark a held send as being paid (or not any more). Returns what it pays.
    fn set_busy(&self, confirm: &str, busy: bool) -> Result<Pending, String> {
        let r = {
            let mut held = self.held.lock().unwrap();
            let h = held.iter_mut().find(|h| h.confirm == confirm).ok_or("That send is no longer waiting.")?;
            if busy && h.busy {
                return Err("That send is being paid right now.".into());
            }
            h.busy = busy;
            h.pending()
        };
        self.save_held();
        Ok(r)
    }

    /// The desktop's answer to a held send. The phone gets its final reply under the request's
    /// own id, with the confirm id, on every live session it has. A confirmed send doesn't count
    /// against the phone's limit. A locked wallet is unlocked for this one send with `pass`, or
    /// else with the phone-send passphrase; with neither, nothing happens and `need_passphrase`
    /// says so. A wrong `pass` is an error, and the send keeps waiting.
    pub async fn confirm_send(
        &self,
        confirm: &str,
        allow: bool,
        pass: Option<Zeroizing<String>>,
    ) -> Result<Confirmed, String> {
        self.expire();
        if !allow {
            let h = self.take_held(confirm)?;
            if let Some(c) = h.cleared {
                self.uncount(c);
            }
            self.log_held(&h, "declined", Value::Null);
            self.final_reply(&h, "err", json!(ERR_DECLINED));
            self.events.emit(EV_CHANGED, json!({}));
            return Ok(Confirmed { txid: None, need_passphrase: false });
        }
        // Not enough sECX for a send: said before a phone is asked or the passphrase is (v0.2.6, the UX walk-through:
        // the passphrase came first, then the payment failed and its dialog closed without a word). It keeps waiting.
        self.enough_for(confirm).await?;
        self.recheck_held(confirm).await?;
        self.clear_held(confirm).await?;
        let _gate = self.wallet_gate.lock().await;
        // Busy while the wallet is unlocked and paid from: expiry and revoke leave it alone.
        let pending = self.set_busy(confirm, true)?;
        let one_off = pass.as_ref().map(|p| p.as_str()).filter(|p| !p.is_empty());
        let paid = match self.pay(&pending, one_off).await {
            Err(Pay::Locked) => {
                let _ = self.set_busy(confirm, false);
                return Ok(Confirmed { txid: None, need_passphrase: true });
            }
            Err(Pay::WrongPassphrase) => {
                let _ = self.set_busy(confirm, false);
                return Err(format!("{ERR_WRONG_PASSPHRASE} The payment is still waiting."));
            }
            Err(Pay::NotTried(e)) => {
                let _ = self.set_busy(confirm, false);
                return Err(format!("{e} The payment is still waiting."));
            }
            Ok(txid) => Ok(txid),
            Err(Pay::Failed(e)) => Err(consolidate_hint(pending.kind, e)),
            Err(Pay::MayHaveGone) => Err(ERR_MAY_HAVE_GONE.to_string()),
        };
        let h = {
            let mut held = self.held.lock().unwrap();
            let i = held.iter().position(|h| h.confirm == confirm).expect("a busy hold stays");
            held.remove(i)
        };
        self.save_held();
        // A payment that may have gone out keeps its "Approve sends on my phone" count.
        let unknown = matches!(&paid, Err(e) if e == ERR_MAY_HAVE_GONE);
        if let (Err(_), Some(c), false) = (&paid, h.cleared, unknown) {
            self.uncount(c);
        }
        let result = match paid {
            Ok(txid) => {
                self.log_held(&h, "sent", txid.clone());
                self.final_reply(&h, "ok", json!({"txid": txid}));
                Ok(Confirmed { txid: txid.as_str().map(String::from), need_passphrase: false })
            }
            Err(e) => {
                self.log_held(&h, if unknown { "unknown" } else { "failed" }, json!(e));
                self.final_reply(&h, "err", json!(e));
                Err(e)
            }
        };
        self.events.emit(EV_CHANGED, json!({}));
        result
    }

    // ----- the wallet ------------------------------------------------------------------------

    async fn wallet_state(&self) -> Result<Wallet, RpcFail> {
        let w = self.rpc.call("getwalletinfo", vec![]).await?;
        Ok(match w.get("unlocked_until").map(|v| v.as_u64()) {
            None => Wallet::Plain,
            Some(Some(0)) | Some(None) => Wallet::Locked,
            Some(Some(t)) => Wallet::Unlocked(t),
        })
    }

    async fn lock_wallet(&self) {
        if let Err(e) = self.rpc.call("walletlock", vec![]).await {
            // Its short unlock runs out on its own.
            eprintln!("phone link: walletlock failed: {}", e.message);
        }
    }

    /// Use the app's one relock guard, shared with the screens' unlocks.
    pub fn share_relock_guard(&self, g: Arc<crate::wallet::RelockGuard>) {
        *self.relock.lock().unwrap() = g;
    }

    /// Unlock with the typed `pass`: a wallet the saved words made opens with their key (`crate::wallet_pass`), and
    /// one not moved to it yet (the desktop's next unlock moves it) with `pass` itself. Gives back what opened it.
    async fn unlock_wallet(&self, pass: &str, secs: u64) -> Result<Zeroizing<String>, RpcFail> {
        if let Some(key) = self.words_key(pass).await {
            match self.unlock_once(&key, secs).await {
                Ok(()) => return Ok(key),
                Err(e) if e.code == Some(RPC_WALLET_PASSPHRASE_INCORRECT) => {}
                Err(e) => return Err(e),
            }
        }
        self.unlock_once(pass, secs).await.map(|()| Zeroizing::new(pass.to_string()))
    }

    /// The words' key for the main wallet, when FreeBank's copy of the words opens with `pass` and the wallet is theirs.
    async fn words_key(&self, pass: &str) -> Option<Zeroizing<String>> {
        let dir = self.store.dir.parent().filter(|d| crate::wallet_pass::words_saved(d))?;
        let info = self.rpc.call("getwalletinfo", vec![]).await.ok()?;
        match crate::wallet_pass::for_wallet(dir, pass, &info).await {
            crate::wallet_pass::Saved::Key { key, .. } => Some(key),
            _ => None,
        }
    }

    /// One `walletpassphrase`, through the relock guard (`crate::wallet::RelockGuard` explains the
    /// freebankd deadlock it avoids).
    async fn unlock_once(&self, pass: &str, secs: u64) -> Result<(), RpcFail> {
        let guard = self.relock.lock().unwrap().clone();
        self.rpc.unlock(&guard, None, pass, secs).await.map(|_| ())
    }

    /// Pay from the node's wallet. An encrypted, locked wallet is unlocked for the send with
    /// `one_off` or else the phone-send passphrase, and locked again straight after; a wallet
    /// that was already unlocked is left as it was. The caller holds the wallet gate.
    async fn pay(&self, p: &Pending, one_off: Option<&str>) -> Result<Value, Pay> {
        let mut first = true;
        loop {
            let unlocked = self.unlock_for_send(one_off).await?;
            let (address, sats, house) = (json!(p.address), p.sats, json!(p.house));
            let r = match p.kind {
                Kind::Send => self.rpc.call("sendtoaddress", vec![address, json!(to_ecx(sats))]).await,
                Kind::NoteSend => self.rpc.call("transfernote", vec![house, json!(sats), json!(NOTE_FEE), address]).await,
                Kind::NoteRedeem => self.rpc.call("redeemnote", vec![house, json!(sats), json!(NOTE_FEE)]).await,
                Kind::NoteDemand => self.rpc.call("demandnote", vec![house, json!(sats), json!(NOTE_FEE)]).await,
            };
            if unlocked {
                self.lock_wallet().await;
            }
            match r {
                // The note calls answer {"txid": …}; sendtoaddress, the txid itself.
                Ok(v) => return Ok(v.get("txid").cloned().unwrap_or(v)),
                // Someone's unlock ran out between our look and the send: look again, once.
                Err(e) if e.code == Some(RPC_WALLET_UNLOCK_NEEDED) && !unlocked && first => first = false,
                Err(e) if e.code == Some(RPC_WALLET_UNLOCK_NEEDED) => return Err(Pay::Locked),
                Err(e) if e.maybe => return Err(Pay::MayHaveGone),
                Err(e) => return Err(Pay::Failed(e.plain())),
            }
        }
    }

    /// Ready the wallet to pay. Ok(true) when this unlocked it: the caller locks it again.
    async fn unlock_for_send(&self, one_off: Option<&str>) -> Result<bool, Pay> {
        match self.wallet_state().await.map_err(|e| Pay::NotTried(e.plain()))? {
            Wallet::Plain | Wallet::Unlocked(_) => Ok(false),
            Wallet::Locked => {
                // A one-off passphrase is typed for this send; the stored one is what opened the wallet when phone
                // sends were turned on (the words' key, or the passphrase itself).
                let stored = self.pass.lock().unwrap().clone();
                let r = match (one_off, stored) {
                    (Some(p), _) => self.unlock_wallet(p, SEND_UNLOCK_SECS).await.map(|_| ()),
                    (None, Some(p)) => match self.unlock_once(&p, SEND_UNLOCK_SECS).await {
                        // The wallet moved to the words' key since (the desktop's unlock moves it): keep the key.
                        Err(e) if e.code == Some(RPC_WALLET_PASSPHRASE_INCORRECT) => match self.words_key(&p).await {
                            Some(key) => {
                                let r = self.unlock_once(&key, SEND_UNLOCK_SECS).await;
                                if r.is_ok() {
                                    *self.pass.lock().unwrap() = Some(key);
                                }
                                r
                            }
                            None => Err(e),
                        },
                        r => r,
                    },
                    (None, None) => return Err(Pay::Locked),
                };
                match r {
                    Ok(()) => Ok(true),
                    Err(e) if e.code == Some(RPC_WALLET_PASSPHRASE_INCORRECT) && one_off.is_some() => {
                        Err(Pay::WrongPassphrase)
                    }
                    Err(e) if e.code == Some(RPC_WALLET_PASSPHRASE_INCORRECT) => {
                        // The passphrase changed since phone sends were turned on: they are off now.
                        self.forget_passphrase();
                        Err(Pay::Locked)
                    }
                    Err(e) => Err(Pay::NotTried(e.plain())),
                }
            }
        }
    }

    /// Turn on "Let my phone send while FreeBank is open": check `pass` against the wallet and keep
    /// it in memory. A locked wallet is unlocked for a second and locked again; an unlocked one is
    /// checked by unlocking it again until the same time, and stays unlocked.
    pub async fn phone_send_on(&self, pass: Zeroizing<String>) -> Result<(), String> {
        if pass.is_empty() {
            return Err("Enter the wallet's passphrase.".into());
        }
        let _gate = self.wallet_gate.lock().await;
        let mut waited = false;
        let (secs, relock) = loop {
            match self.wallet_state().await? {
                Wallet::Plain => return Err(ERR_NOT_ENCRYPTED.into()),
                Wallet::Locked => break (1, true),
                Wallet::Unlocked(t) => {
                    let left = t.saturating_sub(self.now());
                    // Someone's unlock is about to run out: let the node relock first (the
                    // deadlock `crate::wallet::RelockGuard` explains), then check on the locked wallet.
                    if !waited && Duration::from_secs(left) <= RELOCK_MARGIN {
                        waited = true;
                        tokio::time::sleep(Duration::from_secs(left) + RELOCK_MARGIN).await;
                        continue;
                    }
                    break (left.max(1), false);
                }
            }
        };
        let opened = match self.unlock_wallet(pass.as_str(), secs).await {
            Ok(k) => k,
            Err(e) if e.code == Some(RPC_WALLET_PASSPHRASE_INCORRECT) => return Err(ERR_WRONG_PASSPHRASE.into()),
            Err(e) => return Err(e.plain()),
        };
        if relock {
            self.lock_wallet().await;
        }
        *self.pass.lock().unwrap() = Some(opened);
        self.events.emit(EV_CHANGED, json!({}));
        Ok(())
    }

    /// Turn phone sends off: the passphrase is wiped from memory. Also run at quit, and when the last
    /// phone is revoked.
    pub fn forget_passphrase(&self) {
        let old = self.pass.lock().unwrap().take();
        if old.is_some() {
            drop(old);
            self.events.emit(EV_CHANGED, json!({}));
        }
    }

    /// A phone is paired: closing the app may keep it connected (background.rs).
    /// A paired phone that can reach this desktop: since v0.6.8 one paired over the old relay (no Nostr key) can't, so
    /// it counts for nothing here (the tests' simulated phone has no Nostr key either, and does).
    fn reachable(d: &Device) -> bool {
        d.np.is_some() || cfg!(test)
    }

    pub fn has_phones(&self) -> bool {
        self.devices.lock().unwrap().devices.iter().any(Self::reachable)
    }

    /// For the background part only (background.rs): a copy of the phone-send passphrase, if on.
    pub fn passphrase_for_handover(&self) -> Option<Zeroizing<String>> {
        self.pass.lock().unwrap().clone()
    }

    pub fn phone_send_is_on(&self) -> bool {
        self.pass.lock().unwrap().is_some()
    }

    pub async fn wallet_view(&self) -> WalletView {
        let phone_send = self.phone_send_is_on();
        let (encrypted, locked) = match self.wallet_state().await {
            Ok(Wallet::Plain) => (Some(false), false),
            Ok(Wallet::Locked) => (Some(true), true),
            Ok(Wallet::Unlocked(_)) => (Some(true), false),
            Err(_) => (None, false),
        };
        WalletView { encrypted, locked, phone_send }
    }
}

// ----- Approve on my phone (v0.2.5) ----------------------------------------------------------------

/// "Approve sends on my phone" (opt in; reworked after the v0.2.5 security
/// review). Once the desktop's payments in the last 24 hours would come to more than the
/// amount set, a paired phone's Face ID first, over a challenge made for that one approval. Every way the app pays
/// counts, fees included: Send, the credit tabs, and a phone's held payment confirmed here (unless that phone's own
/// Face ID signed it). What would weaken it asks a phone too: turning it off, a higher amount, pairing another phone, a
/// phone's first Face ID, showing the recovery words. The recovery words can turn it off or raise the amount without a
/// phone (one that was lost), but that waits a day, and the phones can cancel it. Revoking a phone or removing its Face
/// ID needs nothing: it can only make payments harder. It guards the app only: someone with this computer and the
/// wallet passphrase could still use the node directly, or copy the wallet, or edit FreeBank's files.
impl Phone {
    /// Over this many sats in a day, the desktop's payments need a phone's approval (None: off). A change the recovery
    /// words scheduled happens here once its day is up.
    pub fn approve_over(&self) -> Option<u64> {
        self.settle_scheduled();
        self.config.lock().unwrap().approve_over
    }

    /// The paired phones with Face ID: the ones that can approve.
    pub fn approvers(&self) -> usize {
        self.approver_ids().len()
    }

    fn approver_ids(&self) -> Vec<String> {
        self.devices.lock().unwrap().devices.iter().filter(|d| d.passkey.is_some() && Self::reachable(d)).map(|d| d.id.clone()).collect()
    }

    /// What the desktop paid within the day's amount in the last 24 hours (sats); older payments are forgotten.
    fn desk_total(c: &mut Config, now: u64) -> u64 {
        c.desk_spent.retain(|(at, _)| now < at.saturating_add(DAY_SECS));
        c.desk_spent.iter().fold(0u64, |t, (_, s)| t.saturating_add(*s))
    }

    /// How much more the desktop can pay today without asking (sats); None when it is off.
    pub fn desk_left(&self) -> Option<u64> {
        let over = self.approve_over()?;
        let mut c = self.config.lock().unwrap();
        Some(over.saturating_sub(Self::desk_total(&mut c, self.now())))
    }

    /// Let a desktop payment costing `sats` through. Within the day's amount it counts now (`uncount` gives it back if
    /// the payment doesn't go out); over it, a phone approves `what` first, and then it doesn't count.
    pub async fn clear_desktop(&self, sats: u64, what: Approve) -> Result<Cleared, String> {
        let Some(over) = self.approve_over() else { return Ok(Cleared::Off) };
        {
            let now = self.now();
            let mut c = self.config.lock().unwrap();
            if Self::desk_total(&mut c, now).saturating_add(sats) <= over {
                c.desk_spent.push((now, sats));
                self.store.save_config(&c)?;
                return Ok(Cleared::Counted { at: now, sats });
            }
        }
        self.request_approval(what).await?;
        Ok(Cleared::Approved)
    }

    /// A payment `clear_desktop` counted went out costing `sats` more than it counted (a fee the wallet set as it built
    /// the transaction): the rest counts now. It has gone, so there is nothing to ask.
    pub fn count_more(&self, cleared: &Cleared, sats: u64) {
        let Cleared::Counted { .. } = cleared else { return };
        if sats == 0 {
            return;
        }
        let now = self.now();
        let mut c = self.config.lock().unwrap();
        c.desk_spent.push((now, sats));
        let _ = self.store.save_config(&c);
    }

    /// A payment `clear_desktop` counted didn't go out: it no longer counts.
    pub fn uncount(&self, cleared: Cleared) {
        let Cleared::Counted { at, sats } = cleared else { return };
        let mut c = self.config.lock().unwrap();
        if let Some(i) = c.desk_spent.iter().position(|&e| e == (at, sats)) {
            c.desk_spent.remove(i);
            let _ = self.store.save_config(&c);
        }
    }

    /// Set "Approve sends on my phone" (`over` in sats, None: off). On, or a lower amount: at once, once a phone has
    /// Face ID; a change the recovery words scheduled is dropped. Off, or a higher amount: at once with a phone's
    /// approval, or with the recovery words (`words_ok`: given, and this wallet's) a day from now, unless a phone or
    /// this desktop cancels it first: then the answer is when (`Some(due)`, unix seconds).
    pub async fn set_approve_over(&self, over: Option<u64>, words_ok: bool) -> Result<Option<u64>, String> {
        let now_over = self.approve_over();
        if over.is_some() && self.approvers() == 0 {
            return Err("Turn Face ID on in FreeBank on your phone first (its Settings): the phone approves these payments.".into());
        }
        let weaker = match (now_over, over) {
            (Some(_), None) => true,
            (Some(a), Some(b)) => b > a,
            _ => false,
        };
        if weaker && words_ok {
            return self.schedule(over).map(Some);
        }
        if weaker {
            let text = match over {
                None => "Turn \"Approve sends on my phone\" off: the desktop stops asking your phones".to_string(),
                Some(b) => format!(
                    "Ask your phones only when the desktop pays more than {} sECX in a day (now {} sECX)",
                    to_ecx(b),
                    to_ecx(now_over.unwrap_or(0))
                ),
            };
            self.request_approval(Approve::Change { text }).await?;
        }
        {
            let mut c = self.config.lock().unwrap();
            c.approve_over = over;
            if over.is_none() {
                c.desk_spent.clear();
            }
            self.store.save_config(&c)?;
        }
        self.drop_scheduled();
        self.events.emit(EV_CHANGED, json!({}));
        Ok(None)
    }

    /// The node wallet's key id (getwalletinfo's hdmasterkeyid), if it has one: what the recovery words must make.
    pub async fn hd_seed_id(&self) -> Result<Option<String>, String> {
        let w = self.rpc.call("getwalletinfo", vec![]).await.map_err(|e| e.plain())?;
        Ok(w["hdmasterkeyid"].as_str().map(String::from))
    }

    /// The change the recovery words scheduled, if any.
    pub fn scheduled(&self) -> Option<store::Scheduled> {
        self.settle_scheduled();
        self.config.lock().unwrap().scheduled.clone()
    }

    /// The recovery words' way: `over` happens a day from now. Every phone that can approve hears it now, or at its
    /// next session, and can cancel it.
    fn schedule(&self, over: Option<u64>) -> Result<u64, String> {
        let due = self.now() + WORDS_WAIT_SECS;
        self.drop_scheduled();
        {
            let mut c = self.config.lock().unwrap();
            c.scheduled = Some(store::Scheduled { over, due });
            self.store.save_config(&c)?;
        }
        crate::activity::note("phone approval: recovery words used; the change waits a day");
        self.post_scheduled();
        self.events.emit(EV_CHANGED, json!({}));
        Ok(due)
    }

    fn scheduled_id(due: u64) -> String {
        format!("words-{due}")
    }

    /// The scheduled change as a card for the phones that can approve (at start, too): approving makes it now,
    /// declining cancels it.
    fn post_scheduled(&self) {
        let Some(s) = self.config.lock().unwrap().scheduled.clone() else { return };
        let devices = self.approver_ids();
        let id = Self::scheduled_id(s.due);
        let mut challenge = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut challenge);
        let what = Approve::Scheduled { over: s.over, due: s.due };
        self.approvals
            .lock()
            .unwrap()
            .insert(id.clone(), Approval { challenge, devices: devices.clone(), expires: s.due, what, done: None });
        self.tell_live(&id, &devices);
    }

    /// Make the scheduled change once its day is up.
    fn settle_scheduled(&self) {
        let due = self.config.lock().unwrap().scheduled.as_ref().map(|s| s.due);
        if due.is_some_and(|d| self.now() >= d) {
            self.apply_scheduled();
        }
    }

    /// Make the scheduled change now (its day is up, or a phone approved it).
    fn apply_scheduled(&self) {
        let s = {
            let mut c = self.config.lock().unwrap();
            let Some(s) = c.scheduled.take() else { return };
            c.approve_over = s.over;
            if s.over.is_none() {
                c.desk_spent.clear();
            }
            let _ = self.store.save_config(&c);
            s
        };
        crate::activity::note("phone approval: the recovery words' change was made");
        self.end_approval(&Self::scheduled_id(s.due));
        self.events.emit(EV_CHANGED, json!({}));
    }

    /// Forget the scheduled change (cancelled, made at once, or replaced): its cards go.
    fn drop_scheduled(&self) -> Option<store::Scheduled> {
        let s = {
            let mut c = self.config.lock().unwrap();
            let s = c.scheduled.take();
            if s.is_some() {
                let _ = self.store.save_config(&c);
            }
            s
        };
        if let Some(s) = &s {
            self.end_approval(&Self::scheduled_id(s.due));
        }
        s
    }

    /// Cancel the scheduled change: this desktop's Cancel, or a phone's Decline.
    pub fn cancel_scheduled(&self) {
        if self.drop_scheduled().is_some() {
            crate::activity::note("phone approval: the recovery words' change was cancelled");
            self.events.emit(EV_CHANGED, json!({}));
        }
    }

    /// Ask the phones with Face ID to approve `what`, and wait for the first answer (or the time to run out). Their live
    /// sessions that passed Face ID hear it now; one that passes it in the meantime hears it then.
    pub async fn request_approval(&self, what: Approve) -> Result<(), String> {
        let devices = self.approver_ids();
        if devices.is_empty() {
            return Err(ERR_NO_APPROVER.into());
        }
        let id = hex::encode(&rand16()[..8]);
        let mut challenge = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut challenge);
        let secs = self.approve_secs.load(Ordering::SeqCst);
        let expires = self.now() + secs;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let text = what.text();
        self.approvals
            .lock()
            .unwrap()
            .insert(id.clone(), Approval { challenge, devices: devices.clone(), expires, what, done: Some(tx) });
        crate::activity::note("phone approval: asked");
        self.events.emit(EV_APPROVAL, json!({"id": id, "text": text, "expires": expires}));
        self.tell_live(&id, &devices);
        let r = match tokio::time::timeout(Duration::from_secs(secs), rx).await {
            Ok(Ok(r)) => r,
            _ => Err(ERR_APPROVE_TIMEOUT.to_string()),
        };
        self.end_approval(&id);
        crate::activity::note(if r.is_ok() { "phone approval: approved" } else { "phone approval: not approved" });
        r
    }

    /// Approval `id`, to the live sessions of `devices` that passed their Face ID: not to someone holding the unlocked
    /// phone without it (security review L1).
    fn tell_live(&self, id: &str, devices: &[String]) {
        let live: Vec<(u64, String)> = self
            .chans
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (_, dev))| devices.contains(dev))
            .map(|(ch, (_, dev))| (*ch, dev.clone()))
            .collect();
        for (ch, dev) in live {
            if !self.may_hear(ch, &dev) {
                continue;
            }
            if let Some(m) = self.approval_msg(id, &dev) {
                self.send_sealed(ch, &m);
            }
        }
    }

    /// What phone `dev` is shown for approval `id`: what it is, the challenge its Face ID signs, and the seconds left
    /// (the phone counts from when it hears them: its clock may differ, security review L6).
    fn approval_msg(&self, id: &str, dev: &str) -> Option<Value> {
        let cred = self.passkey_of(dev)?.cred;
        let now = self.now();
        let map = self.approvals.lock().unwrap();
        let a = map.get(id)?;
        let (kind, amount, address, text) = match &a.what {
            Approve::Send { sats, address } => ("send", json!(to_ecx(*sats)), address.clone(), Value::Null),
            Approve::Action { text, sats } => ("action", sats.map_or(Value::Null, |s| json!(to_ecx(s))), String::new(), json!(text)),
            Approve::Change { text } => ("change", Value::Null, String::new(), json!(text)),
            Approve::Scheduled { over, .. } => {
                ("scheduled", over.map_or(Value::Null, |b| json!(to_ecx(b))), String::new(), json!(a.what.text()))
            }
        };
        Some(json!({"approve": {
            "id": id, "what": kind, "amount": amount, "address": address, "text": text,
            "challenge": crypto::b64u(&a.challenge), "cred": cred, "expires": a.expires,
            "secs": a.expires.saturating_sub(now),
        }}))
    }

    /// A session of `dev` that just passed Face ID hears each approval still waiting for it.
    fn tell_approvals(&self, ch: u64, dev: &str) {
        let now = self.now();
        let ids: Vec<String> = self
            .approvals
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, a)| a.devices.iter().any(|d| d == dev) && now < a.expires)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(m) = self.approval_msg(&id, dev) {
                self.send_sealed(ch, &m);
            }
        }
    }

    /// `approve`: a phone's answer to an approval, `{id, auth}` (Face ID over its challenge) or `{id, decline: true}`
    /// (from a session that passed Face ID). A proof that doesn't check out is refused and the approval keeps waiting.
    /// For the recovery words' change, approving makes it now and declining cancels it.
    fn approve_answer(&self, ch: u64, dev: &str, a: &Value) -> Result<Value, String> {
        let id = a["id"].as_str().ok_or("Which approval?")?;
        let gone = || ERR_APPROVE_GONE.to_string();
        let (challenge, ok_dev, live, scheduled) = {
            let map = self.approvals.lock().unwrap();
            let ap = map.get(id).ok_or_else(gone)?;
            (
                ap.challenge,
                ap.devices.iter().any(|d| d == dev),
                self.now() <= ap.expires,
                matches!(ap.what, Approve::Scheduled { .. }),
            )
        };
        if !ok_dev {
            return Err("This phone can't answer that approval.".into());
        }
        if !live {
            return Err(gone());
        }
        let decline = a["decline"] == true;
        if decline {
            // Someone holding the unlocked phone without its Face ID can't decline either (security review L1).
            if !self.may_hear(ch, dev) {
                return Err(ERR_AUTH_NEEDED.into());
            }
        } else {
            self.check_stored(dev, &challenge, &a["auth"])?;
        }
        if scheduled {
            // The change this card showed, not one made since.
            let same = self.config.lock().unwrap().scheduled.as_ref().is_some_and(|s| Self::scheduled_id(s.due) == id);
            if !same {
                return Err(gone());
            }
            if decline {
                self.cancel_scheduled();
            } else {
                self.apply_scheduled();
            }
            return Ok(json!({}));
        }
        let answer = if decline { Err(ERR_APPROVE_DECLINED.to_string()) } else { Ok(()) };
        let done = self.approvals.lock().unwrap().get_mut(id).and_then(|ap| ap.done.take()).ok_or_else(gone)?;
        let _ = done.send(answer);
        Ok(json!({}))
    }

    /// The desktop stops waiting for approval `id` ("Cancel" on its waiting screen).
    pub fn cancel_approval(&self, id: &str) {
        let done = self.approvals.lock().unwrap().get_mut(id).and_then(|a| a.done.take());
        if let Some(done) = done {
            let _ = done.send(Err(ERR_APPROVE_CANCELLED.into()));
        }
    }

    /// Forget approval `id`: its phones' cards go, and the desktop's waiting screen.
    fn end_approval(&self, id: &str) {
        let Some(a) = self.approvals.lock().unwrap().remove(id) else { return };
        let live: Vec<u64> = self
            .chans
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (_, dev))| a.devices.contains(dev))
            .map(|(ch, _)| *ch)
            .collect();
        for ch in live {
            self.send_sealed(ch, &json!({"approve-done": id}));
        }
        if !matches!(a.what, Approve::Scheduled { .. }) {
            self.events.emit(EV_APPROVAL, json!({"id": id, "done": true}));
        }
    }

    /// The approvals the desktop is waiting for now, for its screen after a reload: `{id, text, expires}`. Not the
    /// recovery words' change: Settings shows that one.
    pub fn approvals_waiting(&self) -> Vec<Value> {
        let now = self.now();
        self.approvals
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, a)| now <= a.expires && !matches!(a.what, Approve::Scheduled { .. }))
            .map(|(id, a)| json!({"id": id, "text": a.what.text(), "expires": a.expires}))
            .collect()
    }

    /// While it is on, a phone's first Face ID would make it an approver, so another approver agrees first (security
    /// review M2). Ok once one has, in the last 10 minutes. Otherwise that approval is asked now (once at a time), and
    /// the phone hears to try again after it.
    fn first_passkey_allowed(self: &Arc<Self>, dev: &str) -> Result<(), String> {
        // A hosted phone never approves the owner's payments (v0.2.8).
        if hosted::hosted_id(dev).is_some() || self.approve_over().is_none() || self.passkey_of(dev).is_some() {
            return Ok(());
        }
        if self.grants.lock().unwrap().get(dev).is_some_and(|&until| self.now() <= until) {
            return Ok(());
        }
        if self.approvers() == 0 {
            return Err(ERR_ADD_NO_APPROVER.into());
        }
        // Said no, or not answered: not asked again for 10 minutes (security re-review L6).
        if self.grant_refused.lock().unwrap().get(dev).is_some_and(|&until| self.now() < until) {
            return Err(ERR_ADD_REFUSED.into());
        }
        if self.granting.lock().unwrap().insert(dev.to_string()) {
            let (me, dev) = (self.clone(), dev.to_string());
            let (name, added, seen) = {
                let devs = self.devices.lock().unwrap();
                let d = devs.devices.iter().find(|d| d.id == dev);
                (d.map(|d| d.name.clone()).unwrap_or_default(), d.map_or(0, |d| d.added), d.and_then(|d| d.last_seen))
            };
            tokio::spawn(async move {
                let text = format!(
                    "Let \"{name}\" (paired {}, last seen {}) approve the desktop's payments too: it is turning Face ID on",
                    store::day_text(added),
                    seen.map_or("never".to_string(), store::day_text)
                );
                if me.request_approval(Approve::Change { text }).await.is_ok() {
                    let until = me.now() + GRANT_SECS;
                    me.grants.lock().unwrap().insert(dev.clone(), until);
                } else {
                    let until = me.now() + GRANT_SECS;
                    me.grant_refused.lock().unwrap().insert(dev.clone(), until);
                }
                me.granting.lock().unwrap().remove(&dev);
            });
        }
        Err(ERR_ADD_ASKED.into())
    }

    /// Whether `dev` would be asked to wait for another phone before turning Face ID on (its Settings say so first).
    fn first_passkey_asks(&self, dev: &str) -> bool {
        self.approve_over().is_some()
            && self.passkey_of(dev).is_none()
            && self.grants.lock().unwrap().get(dev).is_none_or(|&until| self.now() > until)
    }

    #[cfg(test)]
    fn set_approve_secs(&self, secs: u64) {
        self.approve_secs.store(secs, Ordering::SeqCst);
    }
}

// ----- The credit tabs' payments, for "Approve sends on my phone" ---------------------------------

/// collectclaims' claims, for its approval line: the named ones, or (none named) the node's pick of up to 100.
fn claims_words(v: Option<&Value>) -> String {
    match v.and_then(Value::as_array).map(Vec::len) {
        Some(1) => "1 registered claim".into(),
        Some(n) => format!("{n} registered claims"),
        None => "up to 100 registered claims".into(),
    }
}

/// The credit calls that sign with the wallet (security review M1): each costs at least its fee.
pub const CREDIT_PAYMENTS: &[&str] = &[
    "mintnote",
    "transfernote",
    "redeemnote",
    "demandnote",
    // v0.7.5: a protest or a claim pays only its fee (the notes are re-issued unchanged, or burned for sECX).
    "protestnote",
    "claimnote",
    // Node v1.2.12: a collect of registered claims pays its fee; the claims are paid from the house's escrow.
    "collectclaims",
    "registerhouse",
    "attesthouse",
    "swapnote",
    "createpool",
    "addpoolliquidity",
    "removepoolliquidity",
    "issuebill",
    "endorsebill",
    "retirebill",
    "claimbillescrow",
    // Node v0.2.21: recording the house's mint keyset pays a fee.
    "registertokenkeyset",
    // Node v0.2.19, members-only houses: each pays a fee.
    "addhousemembers",
    "removehousemembers",
    "purgehousemembers",
    // Gram nodes: a token's one pool against sECX, and a token sent to an address (send_token's own command; the
    // generic path never takes sendissued). Since Gold B (node v1.2.0) these are dollar tokens: gold tokens live on
    // Ethereum, not on FreeBank.
    "swaptoken",
    "addtokenliquidity",
    "removetokenliquidity",
    "sendissued",
    // Gold B (node v1.2.0), Run a house: the key that signs the house's rates, and a rate posted with it. Each pays a
    // fee; nothing else leaves the wallet.
    "sethouseratekey",
    "posthouserate",
    // Settlement between houses (node v0.2.22): starting and joining a round, each paying a fee. Funding and signing a
    // round have their own commands (house.rs netting_fund, netting_sign), held there.
    "createnetting",
    "joinnetting",
];

/// The node's fee for a token or house-rate call that leaves it out (0.001 sECX, the node's ParseFee default).
const TOKEN_FEE_DEFAULT_SATS: u64 = 100_000;

/// What a credit payment's cost is read with besides its arguments, as the desktop finds them before asking.
#[derive(Debug, Clone, Default)]
pub struct CreditFacts {
    /// The bill's amount (getbill), for endorsebill and retirebill.
    pub bill: Option<u64>,
    /// The node counts notes, bills and gold tokens in mg (getblockchaininfo's `note_unit`, the gram-notes release).
    pub grams: bool,
    /// The price a note or bill counts at, sats per gram (Gold B, node v1.2.0: the house's highest ask in the last 30
    /// days, `rate_of`; a bill's is its reference house's). None: none, or not a note or bill call.
    pub price: Option<u64>,
    /// The token's pool, (units, sats), for swaptoken and addtokenliquidity.
    pub pool: Option<(u64, u64)>,
    /// The token's ticker, for the words.
    pub ticker: Option<String>,
}

/// A house's rate under Gold B (node v1.2.0), from `gethousecapital`: (its bid, what it pays a gram now; the price
/// limits count its notes at, its highest ask in the last 30 days, which can't be pushed down the way a rate can be
/// cut at once). None: no rate posted.
pub fn rate_of(cap: &Value) -> (Option<u64>, Option<u64>) {
    let n = |k: &str| cap[k].as_u64().filter(|&p| p > 0);
    let bid = n("bid");
    (bid, n("ask_30d_high").or(n("ask")).or(bid))
}

/// A bill's face from getbill, in the note unit: `face_mg` (whole mg) on a gram node (FreeBank v1.1.0 and later),
/// `amount` (8-decimal sECX) before. A `face_mg` that isn't a whole number reads as nothing, so a phone is asked.
pub fn bill_face(b: &Value) -> Option<u64> {
    match b.get("face_mg") {
        Some(v) if !v.is_null() => v.as_u64(),
        _ => store::json_to_sats(&b["amount"]).ok(),
    }
}

/// `units` at `sats` per `per` units, rounded up; None if `per` is 0.
fn worth(units: u64, sats: u64, per: u64) -> Option<u64> {
    (per > 0).then(|| ((units as u128 * sats as u128).div_ceil(per as u128)).min(u64::MAX as u128) as u64)
}

/// mg in grams with three decimals: 1500 -> "1.500".
fn grams_of(mg: u64) -> String {
    format!("{}.{:03}", mg / 1000, mg % 1000)
}

/// What a credit call from the desktop's tabs costs this wallet (sats) and how a phone is asked about it; None for the
/// calls that pay nothing. Counted: the fee, and whatever leaves the wallet for someone else or a pool: notes sent,
/// what goes into a swap or a pool, a bill's bond, a bill handed on or paid (`bill`: its amount, from getbill). A cost
/// that can't be read from the call counts as more than any day's amount, so a phone is asked.
#[cfg(test)]
pub fn credit_payment(method: &str, p: &[Value], bill: Option<u64>) -> Option<(u64, Approve)> {
    credit_payment_with(method, p, &CreditFacts { bill, ..CreditFacts::default() })
}

/// credit_payment with what the node said besides. On a gram node, notes and bills count at what they're worth in
/// sECX at their house's highest ask in the last 30 days (Gold B, `rate_of`), and a token sold at its pool's price.
/// Where the cost can't be read (no rate posted, a token sent on, an add to a pool, which the node prices from pending
/// trades with no cap), a phone is asked.
pub fn credit_payment_with(method: &str, p: &[Value], f: &CreditFacts) -> Option<(u64, Approve)> {
    if !CREDIT_PAYMENTS.contains(&method) {
        return None;
    }
    if f.grams || matches!(method, "swaptoken" | "addtokenliquidity" | "removetokenliquidity" | "sendissued") {
        return Some(gram_payment(method, p, f));
    }
    let bill = f.bill;
    let units = |i: usize| p.get(i).and_then(Value::as_u64);
    let ecx = |i: usize| p.get(i).and_then(|v| store::json_to_sats(v).ok());
    let id = |i: usize| p.get(i).and_then(Value::as_u64).map_or("?".to_string(), |n| n.to_string());
    let claims = |i: usize| claims_words(p.get(i));
    let e = |s: Option<u64>| s.map_or("?".to_string(), |s| to_ecx(s).to_string());
    // The fee is the last argument, except where optional ones follow it: transfernote's and mintnote's (house, units,
    // fee, address), registerhouse's (tier, threshold, classid, denommg, pledges, fee, type; node v0.2.19) and
    // retirebill's (id, fee, notes; node v0.2.27).
    let fee = match method {
        "transfernote" | "mintnote" | "demandnote" | "claimnote" | "collectclaims" => p.get(2),
        "retirebill" | "protestnote" => p.get(1),
        "registerhouse" | "issuebill" => p.get(5),
        _ => p.last(),
    };
    let fee = fee.and_then(|v| store::json_to_sats(v).ok());
    let (out, text): (Option<u64>, String) = match method {
        "transfernote" => {
            let to = p.get(3).and_then(Value::as_str).unwrap_or("");
            let out = if to.is_empty() { Some(0) } else { units(1) };
            let to = if to.is_empty() { "this wallet".to_string() } else { to.to_string() };
            (out.map(|o| o + NOTE_CARRIER_SATS), format!("Send {} sECX of house #{}'s notes to {to}", e(units(1)), id(0)))
        }
        "swapnote" => (units(2), format!("Swap {} sECX in pool #{}", e(units(2)), id(0))),
        "createpool" => (
            units(1).zip(units(2)).map(|(a, b)| a.saturating_add(b)),
            format!("Create pool #{} with {} sECX of notes and {} sECX", id(0), e(units(1)), e(units(2))),
        ),
        "addpoolliquidity" => (
            units(1).zip(units(2)).map(|(a, b)| a.saturating_add(b)),
            format!("Add {} sECX of notes and {} sECX to pool #{}", e(units(1)), e(units(2)), id(0)),
        ),
        "issuebill" => (ecx(2), format!("Issue a bill for {} sECX, bonded with {} sECX", e(ecx(1)), e(ecx(2)))),
        "endorsebill" => (bill, format!("Hand bill #{} ({} sECX) to another holder", id(0), e(bill))),
        // In notes or in sECX, the face leaves the wallet either way (a note unit is a sat of sECX at par).
        "retirebill" => match units(2).filter(|&n| n > 0) {
            None => (bill, format!("Retire bill #{}: pay its holder {} sECX", id(0), e(bill))),
            Some(n) => (bill, format!("Repay bill #{}: {} sECX, up to {} of it in the house's own notes", id(0), e(bill), e(Some(n)))),
        },
        // Minted to this wallet: only the fee. Minted to an address (node v0.2.19), the notes leave this wallet's house
        // to someone who can redeem them from its reserves: they count (security review of v0.2.6, M1).
        "mintnote" => match p.get(3).and_then(Value::as_str).filter(|a| !a.is_empty()) {
            None => (Some(0), format!("Mint house #{}'s notes", id(0))),
            Some(to) => (units(1), format!("Mint {} sECX of house #{}'s notes to {to}", e(units(1)), id(0))),
        },
        "redeemnote" => (Some(NOTE_CARRIER_SATS), format!("Redeem {} sECX of house #{}'s notes", e(units(1)), id(0))),
        // v0.7.5: a protest re-issues the demanded notes unchanged; a claim burns notes for their share of the escrow.
        // Only the fee leaves the wallet.
        "protestnote" => (Some(0), format!("Protest the unpaid demand on house #{}'s notes", id(0))),
        "claimnote" => (Some(0), format!("Claim {} sECX of house #{}'s notes from its escrow", e(units(1)), id(0))),
        "collectclaims" => (Some(0), format!("Collect {} at house #{} from its escrow", claims(1), id(0))),
        // A demand with a payout address (pre-authorised): the discharge, the notes' worth, goes to that address.
        "demandnote" => match p.get(3).and_then(Value::as_str).filter(|a| !a.is_empty()) {
            None => (Some(NOTE_CARRIER_SATS), format!("Demand {} sECX of house #{}'s notes", e(units(1)), id(0))),
            Some(to) => (
                units(1).map(|u| u.saturating_add(NOTE_CARRIER_SATS)),
                format!("Demand {} sECX of house #{}'s notes, paid to {to}", e(units(1)), id(0)),
            ),
        },
        "registerhouse" => {
            // Its pledges, an array of sECX amounts (security re-review L1).
            let pledged = p.get(4).and_then(Value::as_array).and_then(|a| {
                a.iter().try_fold(0u64, |t, v| store::json_to_sats(v).ok().map(|s| t.saturating_add(s)))
            });
            (pledged, format!("Register a house, pledging {} sECX", e(pledged)))
        }
        "attesthouse" => (Some(0), format!("Attest house #{}'s reserves", id(0))),
        // Settlement between houses: starting or joining a round pays fees (moving the house's notes onto one key
        // first, and the round's own fee for the house that starts it); what a house pays in the round counts when it
        // funds and signs (house.rs).
        "createnetting" => (Some(0), format!("Start a netting round as house #{}", id(0))),
        "joinnetting" => (Some(0), format!("Join a netting round as house #{}", id(0))),
        "registertokenkeyset" => (Some(0), format!("Record house #{}'s token keyset", id(0))),
        "removepoolliquidity" => (Some(0), format!("Take liquidity out of pool #{}", id(0))),
        "claimbillescrow" => (Some(0), format!("Claim bill #{}'s bond", id(0))),
        "addhousemembers" | "removehousemembers" => {
            let n = p.get(1).and_then(Value::as_array).map_or(0, |a| a.len());
            let (verb, to) = if method == "addhousemembers" { ("Add", "to") } else { ("Remove", "from") };
            (Some(0), format!("{verb} {n} member{} {to} house #{}", if n == 1 { "" } else { "s" }, id(0)))
        }
        "purgehousemembers" => (Some(0), format!("Clear removed members' records from house #{}", id(0))),
        _ => (None, method.to_string()),
    };
    let cost = out.zip(fee).map_or(u64::MAX, |(o, f)| o.saturating_add(f));
    Some((cost, Approve::Action { text, sats: (cost != u64::MAX).then_some(cost) }))
}

/// A credit payment on a gram node: amounts in mg, worth sats at a price.
fn gram_payment(method: &str, p: &[Value], f: &CreditFacts) -> (u64, Approve) {
    let units = |i: usize| p.get(i).and_then(Value::as_u64);
    let id = |i: usize| p.get(i).and_then(Value::as_u64).map_or("?".to_string(), |n| n.to_string());
    let claims = |i: usize| claims_words(p.get(i));
    let g = |n: Option<u64>| n.map_or("?".to_string(), grams_of);
    let e = |s: Option<u64>| s.map_or("?".to_string(), |s| to_ecx(s).to_string());
    let at_price = |mg: Option<u64>| mg.zip(f.price).and_then(|(m, pr)| worth(m, pr, 1000));
    // A token's worth: its pool's price (Gold B: tokens on FreeBank are dollar tokens, with no gram price).
    let token_worth = |n: Option<u64>| n.zip(f.pool).and_then(|(n, (u, s))| worth(n, s, u));
    let tk = f.ticker.clone().unwrap_or_else(|| {
        let t = p.first().and_then(Value::as_str).unwrap_or("?");
        format!("token {}…", t.chars().take(8).collect::<String>())
    });
    // The fee: where the note calls put it, or a token call's optional last argument (the node's default if left out).
    let fee_at = |i: usize| match p.get(i) {
        None => Some(TOKEN_FEE_DEFAULT_SATS),
        Some(v) => store::json_to_sats(v).ok(),
    };
    let fee = match method {
        "transfernote" | "mintnote" => p.get(2).and_then(|v| store::json_to_sats(v).ok()),
        "demandnote" | "claimnote" | "collectclaims" => fee_at(2),
        "protestnote" => fee_at(1),
        "swaptoken" | "sendissued" | "posthouserate" => fee_at(3),
        "addtokenliquidity" | "removetokenliquidity" | "sethouseratekey" => fee_at(2),
        "retirebill" => p.get(1).and_then(|v| store::json_to_sats(v).ok()),
        // issuebill's fee is its 6th argument: Gold B (node v1.2.0) adds the reference house after it.
        "registerhouse" | "issuebill" => p.get(5).and_then(|v| store::json_to_sats(v).ok()),
        _ => p.last().and_then(|v| store::json_to_sats(v).ok()),
    };
    let (out, text): (Option<u64>, String) = match method {
        "transfernote" => {
            let to = p.get(3).and_then(Value::as_str).unwrap_or("");
            if to.is_empty() {
                (Some(NOTE_CARRIER_SATS), format!("Move {} g of house #{}'s notes within this wallet", g(units(1)), id(0)))
            } else {
                (at_price(units(1)).map(|o| o.saturating_add(NOTE_CARRIER_SATS)), format!("Send {} g of house #{}'s notes to {to}", g(units(1)), id(0)))
            }
        }
        "mintnote" => match p.get(3).and_then(Value::as_str).filter(|a| !a.is_empty()) {
            None => (Some(0), format!("Mint house #{}'s notes", id(0))),
            Some(to) => (at_price(units(1)), format!("Mint {} g of house #{}'s notes to {to}", g(units(1)), id(0))),
        },
        "redeemnote" => (Some(NOTE_CARRIER_SATS), format!("Redeem {} g of house #{}'s notes", g(units(1)), id(0))),
        "protestnote" => (Some(0), format!("Protest the unpaid demand on house #{}'s notes", id(0))),
        "claimnote" => (Some(0), format!("Claim {} g of house #{}'s notes from its escrow", g(units(1)), id(0))),
        "collectclaims" => (Some(0), format!("Collect {} at house #{} from its escrow", claims(1), id(0))),
        "demandnote" => match p.get(3).and_then(Value::as_str).filter(|a| !a.is_empty()) {
            None => (Some(NOTE_CARRIER_SATS), format!("Demand {} g of house #{}'s notes", g(units(1)), id(0))),
            Some(to) => (
                at_price(units(1)).map(|o| o.saturating_add(NOTE_CARRIER_SATS)),
                format!("Demand {} g of house #{}'s notes, paid to {to}", g(units(1)), id(0)),
            ),
        },
        "registerhouse" => {
            let pledged = p.get(4).and_then(Value::as_array).and_then(|a| {
                a.iter().try_fold(0u64, |t, v| store::json_to_sats(v).ok().map(|s| t.saturating_add(s)))
            });
            (pledged, format!("Register a house, pledging {} sECX", e(pledged)))
        }
        "attesthouse" => (Some(0), format!("Attest house #{}'s reserves", id(0))),
        // Settlement between houses: starting or joining a round pays fees (moving the house's notes onto one key
        // first, and the round's own fee for the house that starts it); what a house pays in the round counts when it
        // funds and signs (house.rs).
        "createnetting" => (Some(0), format!("Start a netting round as house #{}", id(0))),
        "joinnetting" => (Some(0), format!("Join a netting round as house #{}", id(0))),
        "registertokenkeyset" => (Some(0), format!("Record house #{}'s token keyset", id(0))),
        "claimbillescrow" => (Some(0), format!("Claim bill #{}'s bond", id(0))),
        "addhousemembers" | "removehousemembers" => {
            let n = p.get(1).and_then(Value::as_array).map_or(0, |a| a.len());
            let (verb, to) = if method == "addhousemembers" { ("Add", "to") } else { ("Remove", "from") };
            (Some(0), format!("{verb} {n} member{} {to} house #{}", if n == 1 { "" } else { "s" }, id(0)))
        }
        "purgehousemembers" => (Some(0), format!("Clear removed members' records from house #{}", id(0))),
        "swaptoken" => match p.get(1).and_then(Value::as_str) {
            Some("sell") => (token_worth(units(2)), format!("Sell {} units of {tk} in its pool", units(2).map_or("?".into(), |n| n.to_string()))),
            Some("buy") => (units(2), format!("Buy {tk} with {} sECX in its pool", e(units(2)))),
            _ => (None, format!("Swap {tk} in its pool")),
        },
        // The node takes the sECX side at the pool's ratio as pending trades leave it. With max_sats (node v1.1.0; 0 or
        // left out: no bound) it takes at most that, so the add counts the token's worth and that; without, the sECX
        // side can't be read from here, so a phone is asked.
        "addtokenliquidity" => match p.get(3).and_then(Value::as_u64).filter(|&m| m > 0) {
            Some(most) => (
                token_worth(units(1)).map(|w| w.saturating_add(most)),
                format!("Add {} units of {tk} and at most {} sECX to its pool", units(1).map_or("?".into(), |n| n.to_string()), e(Some(most))),
            ),
            None => {
                let with = units(1).zip(f.pool).and_then(|(n, (u, s))| worth(n, s, u));
                (None, format!("Add {} units of {tk} and about {} sECX (at the pool's price when it goes in) to its pool", units(1).map_or("?".into(), |n| n.to_string()), e(with)))
            }
        },
        "removetokenliquidity" => (Some(0), format!("Take {} shares out of {tk}'s pool", units(1).map_or("?".into(), |n| n.to_string()))),
        // Gold B (node v1.2.0): the house's rate key (house, pubkey, fee) and a rate (house, bid, ask, fee), in sats a
        // gram. Only the fee leaves the wallet.
        "sethouseratekey" => (Some(0), format!("Set house #{}'s rate key", id(0))),
        "posthouserate" => (
            Some(0),
            format!("Post house #{}'s rate: it pays {} sECX a gram and asks {} sECX", id(0), e(units(1)), e(units(2))),
        ),
        // A token sent on: its coin's sECX goes with it; the token itself (a dollar token since Gold B) has no gram
        // price, so a phone is asked unless the limit is off.
        "sendissued" => {
            let to = p.get(2).and_then(Value::as_str).unwrap_or("?");
            (None, format!("Send {} units of {tk} to {to}", units(1).map_or("?".into(), |n| n.to_string())))
        }
        // Bills on a gram node: the face is whole mg (`face_mg`), paid in sECX at the reference house's highest ask in
        // the last 30 days (Gold B); the bond is sECX.
        "issuebill" => {
            let face = p.get(1).and_then(Value::as_u64);
            let bond = p.get(2).and_then(|v| store::json_to_sats(v).ok());
            (bond, format!("Issue a bill for {} g, bonded with {} sECX", g(face), e(bond)))
        }
        "endorsebill" => (at_price(f.bill), format!("Hand bill #{} ({} g) to another holder", id(0), g(f.bill))),
        // The sECX part is paid at the reference house's ask plus retirebill's margin (its 4th argument, 0-2,500 bps,
        // default 50: SA-W6, node v1.2.2), rounded up; whoever holds the bill from node v1.2.3.
        "retirebill" => {
            let margin = units(3).unwrap_or(50).min(2_500);
            let cost = f.bill.zip(f.price).and_then(|(m, pr)| worth(m, pr.saturating_mul(10_000 + margin), 10_000_000));
            let plus = if margin > 0 { format!(" plus {}%", margin as f64 / 100.0) } else { String::new() };
            (cost, format!("Repay bill #{}: {} g, paid in sECX at its reference house's rate{plus}", id(0), g(f.bill)))
        }
        _ => (None, method.to_string()),
    };
    let cost = out.zip(fee).map_or(u64::MAX, |(o, f)| o.saturating_add(f));
    (cost, Approve::Action { text, sats: (cost != u64::MAX).then_some(cost) })
}
