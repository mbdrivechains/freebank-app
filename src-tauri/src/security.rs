//! Settings > Security (v0.2.0): the app checks its own setup at launch and on demand. Each check
//! says what it found, why it matters and how to fix it; red ones also show on Home until fixed.
//! The checks only read: files, settings, the wallet's state, and TCP connects to this computer's
//! own network addresses. They never change anything.
//!
//! Also here: the allowlist for `rpc_call`, the screens' generic path to the node.

use crate::commands::ClientState;
use crate::node::{self, NodeManager, Settings};
use crate::wallet::WalletStatus;
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, State};

// ---------------------------------------------------------------------------------------------
// rpc_call's allowlist
// ---------------------------------------------------------------------------------------------

/// What the screens may ask the node through `rpc_call`: every call they make today (a test finds them
/// in every file under src/: fbCall("…"), and rpc_call with a literal method), plus read-only calls.
/// Everything else is refused. The wallet-sensitive calls (walletpassphrase, encryptwallet, sethdseed,
/// dumpprivkey, dumpwallet, importprivkey, importwallet, backupwallet, signmessage,
/// signrawtransactionwithwallet, bumpfee, rescanblockchain, …) and `stop` go through their own Rust
/// commands, or nowhere. Names are matched exactly, as the node matches them.
pub const RPC_ALLOWED: &[&str] = &[
    // The screens' calls today. The credit actions sign with the wallet, so a locked wallet
    // refuses them until the unlock prompt (src/lib/wallet.ts) has asked for the passphrase.
    "getblockcount",
    "getblockheader",
    "getnetworkinfo",
    "gettransaction",
    "listmynotes",
    "mintnote",
    "transfernote",
    "redeemnote",
    "demandnote",
    // v0.7.5: a holder's protest of a demand the house let lapse unpaid, and a claim on a failed house's escrow.
    "protestnote",
    "claimnote",
    // Node v1.2.12, the family rules: a failed house's claims are paid in two steps. claimnote registers; collectclaims
    // pays registered claims from the escrow (anyone may send it; this wallet pays the fee); getfailedclaims lists them.
    "collectclaims",
    "getfailedclaims",
    "listhouses",
    "registerhouse",
    "attesthouse",
    // Node v0.2.19: members-only and redeem-only houses (the list is public; the rest are the house's own changes).
    "listhousemembers",
    "addhousemembers",
    "removehousemembers",
    "purgehousemembers",
    "listpools",
    "listmylp",
    "swapnote",
    "createpool",
    "addpoolliquidity",
    "removepoolliquidity",
    "listmybills",
    // Repay in notes (v0.4.9): the wallet's coins of the lending house's notes, to work out what the node will burn.
    "listnotecoins",
    "getnewbillpubkey",
    "issuebill",
    "endorsebill",
    "retirebill",
    "claimbillescrow",
    // Node v0.2.21, Run a house: the house's mint keyset recorded on chain. (A batch lock goes through house.rs's
    // own commands: approvenotelock's answer is a signed lock, which never comes here.)
    "registertokenkeyset",
    "gettokenclaims",
    // Node v0.2.22, settlement between houses: netting. A round is a hex blob passed between houses. Signing
    // (signnetting) goes through house.rs's netting_sign, which checks the round's stage first.
    "createnetting",
    "joinnetting",
    "decodenetting",
    // The Deposit panel (a new deposit address; it can't move coins) and the balance card's
    // pending line.
    "getdepositaddress",
    "getwalletinfo",
    // Read-only: the chain and the node.
    "getbestblockhash",
    "getblock",
    "getblockchaininfo",
    "getblockhash",
    "getchaintips",
    "getconnectioncount",
    "getmempoolinfo",
    "getmempoolentry",
    "getrawmempool",
    "getrawtransaction",
    "gettxout",
    "decoderawtransaction",
    "decodescript",
    "estimatesmartfee",
    "validateaddress",
    "getaddressinfo",
    "uptime",
    "getmainchainblockcount",
    // Read-only: the wallet.
    "getbalance",
    "getunconfirmedbalance",
    "listtransactions",
    "listsinceblock",
    "listunspent",
    "listmywithdrawals",
    "getwithdrawal",
    // Read-only: FreeBank's houses, pools and bills.
    "gethouse",
    "getpool",
    "getbill",
    "listbills",
    // Read-only, gram nodes: a house's capital and rate (Gold B, node v1.2.0: escrow, till, bid and ask, the per-note
    // card), and the tokens and token pools.
    "gethousecapital",
    "getissuedtoken",
    "listtokenpools",
    // Gram nodes, the Pools segment's tokens: the wallet's token coins (read-only), and a token's one pool
    // against sECX (swap, add, take out), which sign with the wallet like the credit actions and pay only the wallet.
    // (Sending a token to an address is a send: it belongs with send.rs, behind phone approval, not here.)
    "listissued",
    "swaptoken",
    "addtokenliquidity",
    "removetokenliquidity",
    // Gold B (node v1.2.0), Run a house: the key that signs the house's rates, and a rate posted with it (signed by the
    // wallet, behind phone approval like the other credit actions).
    "sethouseratekey",
    "posthouserate",
];

/// Refuse a method the screens may not call (see RPC_ALLOWED).
pub fn allow_rpc(method: &str) -> Result<(), String> {
    if RPC_ALLOWED.contains(&method) {
        Ok(())
    } else {
        Err(format!(
            "The app's screens can't use the FreeBank node call \"{}\": it isn't on the app's list of allowed calls.",
            method.chars().take(64).collect::<String>()
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// The checks
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Info,
    Warn,
    Red,
}

/// One line of the Security page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    /// Stable, for the screens: wallet, rpc, zmq, p2p, backups, signature, files, stack.
    pub id: &'static str,
    pub level: Level,
    pub title: String,
    /// What was found and why it matters.
    pub detail: String,
    /// How to fix it; empty when there is nothing to do.
    pub fix: String,
    /// Files the screen can show in the file manager (`security_reveal`): unencrypted backups and
    /// moved-aside wallets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Of `files`, those to keep: the newest backup of each wallet that has several (plain_wallet_backups_check).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
}

impl Check {
    fn new(id: &'static str, level: Level, title: impl Into<String>, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            id,
            level,
            title: title.into(),
            detail: detail.into(),
            fix: fix.into(),
            files: Vec::new(),
            keep: Vec::new(),
        }
    }
}

/// "Stop, then Start" on the Node tab, for the node the app runs; a node another program runs is
/// restarted there.
const RESTART: &str = "then restart the FreeBank node (the Node tab's Stop, then Start; a node another program started is restarted there)";

// ---- The wallet's passphrase ----

/// `status`: None when the app isn't connected to a node yet.
pub fn wallet_check(status: &Result<Option<WalletStatus>, String>) -> Check {
    const ID: &str = "wallet";
    match status {
        Ok(Some(s)) if s.encrypted => Check::new(
            ID,
            Level::Ok,
            "Your wallet has a passphrase",
            "Nobody can spend your coins without it or your recovery words, not even someone who copies the wallet file.",
            "",
        ),
        Ok(Some(_)) => Check::new(
            ID,
            Level::Red,
            "Your wallet has no passphrase",
            "Anyone who can use this computer, or who gets a copy of the wallet file, can spend your coins.",
            "Set a passphrase for your wallet in Settings. FreeBank then asks for it before each payment.",
        ),
        Ok(None) => Check::new(ID, Level::Info, "Wallet not checked yet", "FreeBank isn't connected to your FreeBank node yet.", ""),
        Err(e) => Check::new(
            ID,
            Level::Info,
            "Wallet not checked",
            format!("Your FreeBank node didn't answer ({}). FreeBank checks again when you press Check again.", e),
            "",
        ),
    }
}

// ---- freebank.conf ----

/// The lines of freebank.conf the checks read. freebankd (Core 0.16) reads `key=value` lines; `#`
/// starts a comment anywhere on a line, and the first of several values is the one it uses.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Conf {
    pub rpcbind: Vec<String>,
    pub rpcallowip: Vec<String>,
    /// zmqpub*= lines: (option, address)
    pub zmq: Vec<(String, String)>,
    pub listen: Option<bool>,
    /// An rpcpassword= or rpcauth= line: then the file holds a login.
    pub rpc_login: bool,
    /// bind= and whitebind= lines: where the peer port listens.
    pub bind: Vec<String>,
}

impl Conf {
    /// Every bind= line keeps the peer port on this computer (and there is at least one).
    pub fn peers_local_only(&self) -> bool {
        !self.bind.is_empty()
            && self.bind.iter().all(|b| {
                // whitebind=perm@host:port: the address after the permissions.
                let addr = b.rsplit('@').next().unwrap_or(b);
                is_loopback_host(host_part(addr))
            })
    }
}

/// Core's InterpretBool: empty is true, else the leading number is.
/// As the node (0.16) reads a yes or no: empty is yes, else atoi(v) != 0, which skips leading spaces, takes one sign,
/// then the digits up to the first that isn't ("+1" and "1-" are yes, "-0" and "x1" are no).
fn conf_bool(v: &str) -> bool {
    if v.is_empty() {
        return true;
    }
    let t = v.trim_start();
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    t.chars().take_while(|c| c.is_ascii_digit()).any(|c| c != '0')
}

/// A wallet's name to the node, from its path in the data folder: "savings" for wallets/savings/wallet.dat or
/// wallets/savings (the layout freebankd makes), or for a named file at the top; None for the main wallet.dat or a
/// wallet elsewhere.
fn node_wallet_name(datadir: &Path, w: &Path) -> Option<String> {
    let rel = w.strip_prefix(datadir.join("wallets")).or_else(|_| w.strip_prefix(datadir)).ok()?;
    let rel = if rel.file_name().is_some_and(|f| f == "wallet.dat") { rel.parent()? } else { rel };
    let name = rel.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

pub fn parse_conf(text: &str) -> Conf {
    let mut c = Conf::default();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            // The node (0.16) reads what follows a [section] line as that section's, and uses none of it.
            break;
        }
        if line.is_empty() {
            continue;
        }
        let (k, v) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (line, ""),
        };
        match k {
            "rpcbind" => c.rpcbind.push(v.to_string()),
            "rpcallowip" => c.rpcallowip.push(v.to_string()),
            "rpcpassword" | "rpcauth" => c.rpc_login = true,
            "listen" if c.listen.is_none() => c.listen = Some(conf_bool(v)),
            "bind" | "whitebind" => c.bind.push(v.to_string()),
            "nolisten" if c.listen.is_none() => c.listen = Some(!conf_bool(v)),
            k if k.starts_with("zmqpub") => c.zmq.push((k.to_string(), v.to_string())),
            _ => {}
        }
    }
    c
}

/// The host of "host", "host:port", "[v6]:port" or a bare IPv6 address (Core's SplitHostPort).
pub fn host_part(s: &str) -> &str {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match s.matches(':').count() {
        1 => s.split(':').next().unwrap_or(s),
        _ => s,
    }
}

/// Is `host` this computer's loopback (127.0.0.0/8, ::1, localhost)?
/// The host is this computer: loopback, or one of its own network addresses (`own`, from network_addresses).
pub fn on_this_computer(host: &str, own: &[IpAddr]) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    is_loopback_host(h) || h.parse::<IpAddr>().is_ok_and(|ip| own.contains(&ip))
}

pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

/// A ZMQ endpoint that stays on this computer: ipc:// and inproc://, or tcp:// on loopback (or the
/// loopback interface by name).
pub fn zmq_is_local(endpoint: &str) -> bool {
    let e = endpoint.trim();
    if e.starts_with("ipc://") || e.starts_with("inproc://") {
        return true;
    }
    let Some(rest) = e.strip_prefix("tcp://") else {
        return false;
    };
    // tcp://host:port, tcp://[v6]:port, tcp://iface;host:port (the part after ';' is what binds)
    let bind = rest.rsplit(';').next().unwrap_or(rest);
    let host = match bind.rsplit_once(':') {
        Some((h, _)) => h,
        None => bind,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "lo" || host == "lo0" || is_loopback_host(host)
}

/// RPC: answering on a network address is red, and so is a freebank.conf that opens it.
/// freebankd (httpserver.cpp) binds 127.0.0.1 and ::1 unless rpcallowip= is set. With rpcallowip=
/// alone it binds every address; with rpcbind= too, the addresses rpcbind names.
pub fn rpc_check(conf: &Conf, conf_path: &Path, port: u16, answering: &[SocketAddr]) -> Check {
    const ID: &str = "rpc";
    let conf_opens = !conf.rpcallowip.is_empty()
        && (conf.rpcbind.is_empty() || conf.rpcbind.iter().any(|b| !is_loopback_host(host_part(b))));
    let lines = if conf.rpcallowip.is_empty() && conf.rpcbind.is_empty() {
        None
    } else {
        Some(format!("Remove the rpcallowip= and rpcbind= lines from {}, {}.", conf_path.display(), RESTART))
    };
    if !answering.is_empty() {
        return Check::new(
            ID,
            Level::Red,
            "RPC is open to your network",
            format!(
                "Port {} controls your FreeBank node and its wallet, and it answers at {}. Unless a firewall blocks it, \
                 other computers can reach it and try to log in.",
                port,
                list_addrs(answering)
            ),
            lines.unwrap_or_else(|| {
                "Restart the FreeBank node without -rpcallowip and -rpcbind options: it then answers on this computer only.".into()
            }),
        );
    }
    if conf_opens {
        return Check::new(
            ID,
            Level::Red,
            "freebank.conf opens RPC to your network",
            format!(
                "Its rpcallowip= line makes the FreeBank node answer on {} when it starts. RPC controls your FreeBank node and its \
                 wallet, so other computers could reach it and try to log in.",
                if conf.rpcbind.is_empty() { "every network address".to_string() } else { conf.rpcbind.join(", ") }
            ),
            lines.unwrap_or_default(),
        );
    }
    let ignored = if !conf.rpcbind.is_empty() && conf.rpcallowip.is_empty() {
        " (freebankd ignores the rpcbind= line in freebank.conf without an rpcallowip= line)"
    } else {
        ""
    };
    Check::new(
        ID,
        Level::Ok,
        "RPC answers on this computer only",
        format!(
            "Port {}, which controls your FreeBank node and its wallet, is closed to other computers{}.",
            port, ignored
        ),
        "",
    )
}

pub fn zmq_check(conf: &Conf, conf_path: &Path) -> Check {
    const ID: &str = "zmq";
    if conf.zmq.is_empty() {
        return Check::new(ID, Level::Ok, "ZMQ is off", "Your FreeBank node publishes no ZMQ feeds.", "");
    }
    let open: Vec<String> = conf
        .zmq
        .iter()
        .filter(|(_, a)| !zmq_is_local(a))
        .map(|(k, a)| format!("{}={}", k, a))
        .collect();
    if open.is_empty() {
        return Check::new(
            ID,
            Level::Ok,
            "ZMQ stays on this computer",
            "Your FreeBank node's ZMQ feeds are bound to this computer only.",
            "",
        );
    }
    Check::new(
        ID,
        Level::Warn,
        "ZMQ is open to your network",
        format!(
            "{} publishes each block and transaction your FreeBank node sees to anyone who connects. It can't touch \
             your coins, but it tells others when you pay.",
            open.join(", ")
        ),
        format!(
            "In {}, bind each ZMQ line to tcp://127.0.0.1:<port> (or remove it), {}.",
            conf_path.display(),
            RESTART
        ),
    )
}

pub fn p2p_check(conf: &Conf, port: u16) -> Check {
    if conf.listen == Some(false) {
        return Check::new(
            "p2p",
            Level::Info,
            "Your FreeBank node takes no incoming peers",
            "freebank.conf says listen=0: your FreeBank node connects out to other FreeBank nodes, and nothing connects in.",
            "",
        );
    }
    if conf.peers_local_only() {
        return Check::new(
            "p2p",
            Level::Info,
            "Your FreeBank node takes peers from this computer only",
            "freebank.conf binds the peer port to this computer: your FreeBank node connects out to other FreeBank nodes, and only \
             programs on this computer can connect in.",
            "",
        );
    }
    Check::new(
        "p2p",
        Level::Info,
        "The peer port is public, by design",
        format!(
            "Your FreeBank node swaps blocks and transactions with other FreeBank nodes on port {}, on every network this \
             computer is on. That is how the network works; the port gives no access to your wallet.",
            port
        ),
        "",
    )
}

// ---- Wallet backups the app made ----

/// "Back up wallet" saves into Documents (or home) as FreeBank-wallet-<time>[-…].dat
/// (node/obliterate.rs); each backup is also listed in <app data>/backups.json.
pub const BACKUPS_FILE: &str = "backups.json";
const BACKUP_PREFIX: &str = "FreeBank-wallet-";

/// What a wallet file is, as far as its encryption goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletFile {
    /// It has a master key record ("mkey"): its keys are encrypted with a passphrase.
    Encrypted,
    Unencrypted,
    /// Not a wallet (not a Berkeley DB or SQLite file).
    NotAWallet,
}

/// Is `path` a wallet, and is it encrypted? An encrypted Core wallet holds an "mkey" record (the
/// master key, encrypted with the passphrase); one without it keeps its keys in the clear ("key" records). In a Berkeley
/// DB wallet (the FreeBank node's kind) only the records' own keys are read (`BdbRecords`), never the bytes inside a
/// record: the wallet keeps every transaction that pays it whole, and anyone who pays it chooses what its scripts hold.
pub fn wallet_file(path: &Path) -> std::io::Result<WalletFile> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut head = [0u8; 16];
    if f.read_exact(&mut head).is_err() {
        return Ok(WalletFile::NotAWallet);
    }
    let magic = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);
    let bdb = magic == 0x0005_3162 || magic == 0x6231_0500;
    if !bdb && &head != b"SQLite format 3\0" {
        return Ok(WalletFile::NotAWallet);
    }
    if bdb {
        let mut first = head.to_vec();
        first.resize(24, 0);
        if f.read_exact(&mut first[16..]).is_err() {
            return Ok(WalletFile::NotAWallet);
        }
        let Some((big, size)) = bdb_layout(&first) else {
            return Ok(WalletFile::NotAWallet);
        };
        let mut page = first;
        page.resize(size, 0);
        let mut records = BdbRecords::default();
        let mut at = 24;
        loop {
            match f.read_exact(&mut page[at..]) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e),
            }
            bdb_page(&page, big, &mut records);
            if records.key {
                break;
            }
            at = 0;
        }
        return Ok(match records.encrypted() {
            Some(true) => WalletFile::Encrypted,
            _ => WalletFile::Unencrypted,
        });
    }
    // An SQLite wallet: the FreeBank node never makes one, so this is a guess from the bytes, as before.
    // The record's key: the string "mkey" as Core serialises it (length 4, then the letters).
    const MKEY: &[u8] = b"\x04mkey";
    let mut buf = vec![0u8; 1 << 20];
    let mut carry: Vec<u8> = head.to_vec();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&buf[..n]);
        if carry.windows(MKEY.len()).any(|w| w == MKEY) {
            return Ok(WalletFile::Encrypted);
        }
        let keep = carry.len().saturating_sub(MKEY.len() - 1);
        carry.drain(..keep);
    }
    Ok(if carry.windows(MKEY.len()).any(|w| w == MKEY) { WalletFile::Encrypted } else { WalletFile::Unencrypted })
}

/// What a Berkeley DB wallet's records are, read from the records' keys on its btree leaf pages. A record's key starts
/// with its type as Core serialises it (a length byte, then the name); the bytes inside a record's value never count.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BdbRecords {
    /// An "mkey" record: the master key, encrypted with the passphrase.
    pub mkey: bool,
    /// A "key" record: a private key in the clear.
    pub key: bool,
    /// An "hdchain" record: an HD wallet.
    pub hdchain: bool,
}

impl BdbRecords {
    /// Some(false) when any key is in the clear (even beside an "mkey"), Some(true) with an "mkey" and none in the clear,
    /// None with neither.
    pub(crate) fn encrypted(&self) -> Option<bool> {
        if self.key {
            Some(false)
        } else if self.mkey {
            Some(true)
        } else {
            None
        }
    }
}

/// A Berkeley DB btree file's byte order (true: big-endian) and page size, from its first page: the magic at byte 12, the
/// page size at byte 20. None if it isn't one, or its page size isn't one Berkeley DB uses (a power of two, 512 to 64 KiB).
pub(crate) fn bdb_layout(first: &[u8]) -> Option<(bool, usize)> {
    let word = |i: usize| -> Option<[u8; 4]> { first.get(i..i + 4)?.try_into().ok() };
    let big = match u32::from_le_bytes(word(12)?) {
        0x0005_3162 => false,
        0x6231_0500 => true,
        _ => return None,
    };
    let size = if big { u32::from_be_bytes(word(20)?) } else { u32::from_le_bytes(word(20)?) } as usize;
    (size.is_power_of_two() && (512..=65536).contains(&size)).then_some((big, size))
}

/// Adds one page's records to `r`. On a btree leaf page (type 5 at byte 25) the entries (their count at byte 20) are
/// offsets after the 26-byte header, keys and values in turn; an item is its length (2 bytes), its type (1: in the page;
/// deleted, duplicate and overflow items are skipped) and its bytes. Anything that doesn't fit the page is skipped.
pub(crate) fn bdb_page(page: &[u8], big: bool, r: &mut BdbRecords) {
    const HEADER: usize = 26;
    const LEAF: u8 = 5;
    const IN_PAGE: u8 = 1;
    if page.len() < HEADER || page[25] != LEAF {
        return;
    }
    let half = |i: usize| -> Option<usize> {
        let b: [u8; 2] = page.get(i..i + 2)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) } as usize)
    };
    let Some(entries) = half(20) else { return };
    for i in (0..entries).step_by(2) {
        let Some(at) = half(HEADER + 2 * i) else { return };
        let (Some(len), Some(&kind)) = (half(at), page.get(at + 2)) else { continue };
        if kind != IN_PAGE {
            continue;
        }
        let Some(key) = page.get(at + 3..at + 3 + len) else { continue };
        if key.starts_with(b"\x04mkey") {
            r.mkey = true;
        } else if key.starts_with(b"\x03key") {
            r.key = true;
        } else if key == b"\x07hdchain" {
            r.hdchain = true;
        }
    }
}

/// The records of a whole Berkeley DB file held in memory (a backup chosen for restoring); None if it isn't one.
pub(crate) fn bdb_records(bytes: &[u8]) -> Option<BdbRecords> {
    let (big, size) = bdb_layout(bytes)?;
    let mut r = BdbRecords::default();
    for page in bytes.chunks_exact(size) {
        bdb_page(page, big, &mut r);
    }
    Some(r)
}

/// A Berkeley DB btree file as the FreeBank node writes a wallet: a first page with the magic and page size, then leaf
/// pages of (key, value) records, little-endian, 4 KiB pages. For tests.
#[cfg(test)]
pub(crate) fn test_bdb(records: &[(&[u8], &[u8])]) -> Vec<u8> {
    const SIZE: usize = 4096;
    let mut out = vec![0u8; SIZE];
    out[12..16].copy_from_slice(&0x0005_3162u32.to_le_bytes());
    out[20..24].copy_from_slice(&(SIZE as u32).to_le_bytes());
    out[25] = 9; // the btree meta page
    let mut rest = records;
    while !rest.is_empty() || out.len() == SIZE {
        let mut page = vec![0u8; SIZE];
        page[25] = 5;
        let (mut entries, mut top) = (0usize, SIZE);
        while let Some(((k, v), tail)) = rest.split_first() {
            let need = k.len() + v.len() + 6;
            if 26 + 2 * (entries + 2) + need > top {
                assert!(entries > 0, "a record too big for one test page");
                break;
            }
            for item in [*k, *v] {
                top -= item.len() + 3;
                page[top..top + 2].copy_from_slice(&(item.len() as u16).to_le_bytes());
                page[top + 2] = 1;
                page[top + 3..top + 3 + item.len()].copy_from_slice(item);
                page[26 + 2 * entries..28 + 2 * entries].copy_from_slice(&(top as u16).to_le_bytes());
                entries += 1;
            }
            rest = tail;
        }
        page[20..22].copy_from_slice(&(entries as u16).to_le_bytes());
        page[22..24].copy_from_slice(&(top as u16).to_le_bytes());
        out.extend_from_slice(&page);
    }
    out
}

/// `wallet_file`, remembered per file while its size and modification time stay the same: the checks run
/// on each visit to Home, and a wallet backup can be many megabytes.
pub fn wallet_file_cached(path: &Path) -> std::io::Result<WalletFile> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Seen = HashMap<PathBuf, (u64, std::time::SystemTime, WalletFile)>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    let meta = std::fs::metadata(path)?;
    let (len, modified) = (meta.len(), meta.modified()?);
    let seen = SEEN.get_or_init(Default::default);
    if let Some((l, m, w)) = seen.lock().unwrap().get(path) {
        if *l == len && *m == modified {
            return Ok(*w);
        }
    }
    let w = wallet_file(path)?;
    seen.lock().unwrap().insert(path.to_path_buf(), (len, modified, w));
    Ok(w)
}

/// The backups listed in <app data>/backups.json.
pub fn recorded_backups(app_dir: &Path) -> Vec<PathBuf> {
    std::fs::read(app_dir.join(BACKUPS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

/// Add freshly saved backups to <app data>/backups.json (0600), so later sessions check them too.
/// Nothing is written once "Obliterate" has run.
pub fn record_backups(mgr: &NodeManager, saved: &[String]) {
    if mgr.still_here().is_err() || saved.is_empty() {
        return;
    }
    let mut all: Vec<String> = recorded_backups(&mgr.app_dir)
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    for s in saved {
        if !all.contains(s) {
            all.push(s.clone());
        }
    }
    let _ = write_private(&mgr.app_dir.join(BACKUPS_FILE), &serde_json::to_vec_pretty(&all).unwrap_or_default());
}

/// Write a file only its owner can read (0600 on Unix), through a temporary file and a rename.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// FreeBank-wallet-*.dat files in `folder`, or in a FreeBank-wallet-* folder in it: the backups "Back up wallet" saved
/// there, this session or an earlier one (v0.1.1 didn't list them anywhere).
pub fn backups_in(folder: &Path) -> Vec<PathBuf> {
    let named = |dir: &Path| -> Vec<std::fs::DirEntry> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(BACKUP_PREFIX))
            .collect()
    };
    // A plain file only: a link stands for nothing it points at (security BK-1a: a hand-made link to the live wallet
    // would pass as its backup, and Obliterate would then remove the real one). DirEntry::file_type doesn't follow links.
    let is_dat =
        |e: &std::fs::DirEntry| e.file_name().to_string_lossy().ends_with(".dat") && e.file_type().is_ok_and(|t| t.is_file());
    let mut found: Vec<PathBuf> = Vec::new();
    for e in named(folder) {
        if is_dat(&e) {
            found.push(e.path());
        } else if e.file_type().is_ok_and(|t| t.is_dir()) {
            // A backup of several files has a folder of its own, named like them (v0.7.21).
            found.extend(named(&e.path()).iter().filter(|f| is_dat(f)).map(|f| f.path()));
        }
    }
    found.sort();
    found
}

/// `p` quoted for a POSIX shell, to paste into a terminal: in single quotes, each ' written as '\''.
fn shell_quoted(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "'\\''"))
}

/// Every backup the app knows it made that still exists, once each: listed in backups.json, or found
/// by name in the folders backups go to. (Obliterate's "Back up wallet" and Settings' backup both save
/// there, through node/obliterate.rs's backup_wallet.)
pub fn known_backups(recorded: &[PathBuf], folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let scanned: Vec<PathBuf> = folders.iter().flat_map(|f| backups_in(f)).collect();
    for p in recorded.iter().chain(scanned.iter()) {
        // A file itself, never a link to one (as backups_in and identical_copy have it).
        if !p.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let key = p.canonicalize().unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            all.push(p.clone());
        }
    }
    all
}

/// Wallet copies under the old lock once the main wallet has moved to the words' key (crate::wallet_pass, v0.7.20):
/// the app's backups written before the move (`older`), which open with the passphrase alone, and the wallets it moved
/// aside (`asides`), which keep whatever lock they had. Each is listed. `fix`: what's left to do (`copies_fix`).
pub fn older_copies_check(older: &[PathBuf], asides: &[PathBuf], fix: &CopiesFix) -> Option<Check> {
    let n = older.len() + asides.len();
    if n == 0 {
        return None;
    }
    let mut detail = String::from("FreeBank now locks your wallet with a stronger key, made from your recovery words.");
    // Said as the risk, not as a convenience (ux, v0.7.20).
    match older.len() {
        0 => {}
        1 => detail.push_str(
            " The backup listed was made before that: anyone who gets a copy of it can open it by guessing your \
             passphrase. A new backup opens only with your recovery words, anywhere but this computer.",
        ),
        _ => detail.push_str(
            " The backups listed were made before that: anyone who gets a copy of one can open it by guessing your \
             passphrase. A new backup opens only with your recovery words, anywhere but this computer.",
        ),
    }
    match asides.len() {
        0 => {}
        1 => detail.push_str(
            " The wallet FreeBank moved aside keeps the lock it had: if it has your passphrase, a copy of it is the \
             easier way to guess that passphrase.",
        ),
        _ => detail.push_str(
            " The wallets FreeBank moved aside keep the locks they had: if one has your passphrase, a copy of it is the \
             easier way to guess that passphrase.",
        ),
    }
    let mut c = Check::new(
        "copies-before-key",
        Level::Warn,
        match (older.len(), asides.len()) {
            (1, 0) => "An older backup opens with your passphrase alone".to_string(),
            (_, 0) => format!("{} older backups open with your passphrase alone", n),
            (0, 1) => "A wallet FreeBank moved aside keeps its old lock".to_string(),
            (0, _) => format!("{} wallets FreeBank moved aside keep their old locks", n),
            _ => format!("{} older wallet copies keep the old lock", n),
        },
        detail,
        &match fix {
            // Only the files listed: files beside them from the same backup can be the backups of wallets that haven't
            // changed since, which still count (ux 114).
            CopiesFix::DeleteOnly => format!(
                "Your last backup has the stronger key. Delete only {} listed, unless {} coins your current wallet \
                 doesn't. Files beside {} from the same backup belong to other wallets and still count: keep them.",
                if n == 1 { "the copy" } else { "the copies" },
                if n == 1 { "it holds" } else { "one holds" },
                if n == 1 { "it" } else { "them" },
            ),
            CopiesFix::BackUpAgain => format!(
                "Once your recovery words are written down, back up your wallet again (Settings › Wallet › Back up). Then \
                 delete only {} listed, unless {} coins your current wallet doesn't.",
                if n == 1 { "the copy" } else { "the copies" },
                if n == 1 { "it holds" } else { "one holds" },
            ),
            CopiesFix::Unmoved(labels) => {
                let named = labels.iter().map(|l| format!("\u{201c}{}\u{201d}", l)).collect::<Vec<_>>().join(", ");
                let one = labels.len() == 1;
                format!(
                    "Your last backup still holds {} with your passphrase alone: {} to the stronger key the next time you \
                     unlock it (choose it at the top of the window). Then back up again, and delete only the copies \
                     listed, unless one holds coins your current wallet doesn't.",
                    named,
                    if one { "that wallet moves" } else { "each of those wallets moves" },
                )
            }
        },
    );
    c.files = older.iter().chain(asides).map(|p| p.to_string_lossy().into_owned()).collect();
    Some(c)
}

/// Wallets of another seed that open with the saved words' passphrase (`Record::same_pass`, v0.7.20), by name in the
/// node; `labels` names them as the screens do.
/// `s` with its first letter as a capital (the start of a sentence).
fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// `main`: the main wallet's name as the node gives it (rpc::main_wallet); recorded before that was known, it is
/// "wallet.dat". A name that is neither main nor one of the listed wallets (one forgotten since) isn't shown: it can't be
/// chosen at the top of the window.
pub fn same_pass_check(names: &[String], labels: &[crate::wallets::ExtraWallet], main: Option<&str>) -> Option<Check> {
    let shown: Vec<String> = names
        .iter()
        .filter_map(|n| match labels.iter().find(|w| &w.name == n) {
            Some(w) => Some(format!("\"{}\"", w.label)),
            None if main == Some(n.as_str()) || n == "wallet.dat" => Some("your main wallet".to_string()),
            None => None,
        })
        .collect();
    if shown.is_empty() {
        return None;
    }
    let one = shown.len() == 1;
    Some(Check::new(
        "same-pass",
        Level::Warn,
        if one { "A wallet shares your recovery words' passphrase".to_string() } else { format!("{} wallets share your recovery words' passphrase", shown.len()) },
        format!(
            "{} {} with the same passphrase as your recovery words, under the older, weaker lock. A copy of {} is the \
             easier way to guess that passphrase, and the passphrase opens your words.",
            capitalised(&shown.join(", ")),
            if one { "opens" } else { "open" },
            if one { "it" } else { "one" },
        ),
        format!(
            "Give your recovery words a new passphrase in Settings › Wallet › Change passphrase. {} the old one, which \
             then no longer opens your words.",
            if one { "That wallet keeps" } else { "Those wallets keep" }
        ),
    ))
}

/// Whether `path`, one of the app's backups, is a copy of a wallet the recovery words lock (the main one, and
/// `words-<i>`, see crate::wallet_pass), not of a wallet kept for a shop, a wallet opened from a file or an older data
/// folder's wallet: told by its name, which node/obliterate.rs's backup_wallet makes as
/// FreeBank-wallet-<time>[-<older folder>][-<the wallet's place in its data folder>][-<n>].dat, <time> being
/// YYYYMMDD-HHMMSS (or unix seconds), and -<n> added when the name was taken.
#[cfg(test)]
pub fn backup_of_words_wallet(path: &Path) -> bool {
    backup_words_index(path).is_some()
}

/// What follows the time in the name of a backup the app made, without ".dat": "" for the main wallet, else
/// "-<place>", maybe with the "-<n>" of a taken name. None for any other file.
fn after_stamp(path: &Path) -> Option<String> {
    let rest = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix(BACKUP_PREFIX))
        .and_then(|n| n.strip_suffix(".dat"))?;
    let b = rest.as_bytes();
    let dated = b.len() >= 15
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'-'
        && b[9..15].iter().all(u8::is_ascii_digit);
    let after = if dated { &rest[15..] } else { rest.trim_start_matches(|c: char| c.is_ascii_digit()) };
    (after.len() != rest.len()).then(|| after.to_string())
}

/// Whether the backup at `path` is one of the node's wallet whose place in the data folder is `label` (as
/// obliterate::wallet_label names it): "<time>-<label>", maybe with a "-<n>".
pub fn backup_is_of(path: &Path, label: &str) -> bool {
    let Some(after) = after_stamp(path) else { return false };
    match after.strip_prefix('-').and_then(|p| p.strip_prefix(label)) {
        Some("") => true,
        Some(n) => n.strip_prefix('-').is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())),
        None => false,
    }
}

/// Which of `labels` (the node's wallets' places and the older folders' names, as backups name them) the backup at
/// `path` is of: the longest that fits, since "<label>-<n>" may be another wallet's own name, "shop-2" beside "shop"
/// (security BK-2).
pub fn backup_owner<'a>(path: &Path, labels: &'a [String]) -> Option<&'a str> {
    labels.iter().filter(|l| backup_is_of(path, l)).max_by_key(|l| l.len()).map(String::as_str)
}

/// The words' wallet `path` (see `backup_of_words_wallet`) is a copy of, by its index (crate::wallet_pass): 0 for the
/// main wallet, i for `words-<i>`. None for any other wallet's backup.
pub fn backup_words_index(path: &Path) -> Option<u32> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let after = after_stamp(path)?;
    let after = after.as_str();
    let place = match after.strip_prefix('-') {
        Some(p) => p,
        None => return after.is_empty().then_some(0),
    };
    // The main wallet: no place, or only the -<n> of a taken name.
    if digits(place) {
        return Some(0);
    }
    // words-<i>, at the top of the data folder or in its wallets/, maybe with a -<n>.
    let i = place.strip_prefix("wallets-").unwrap_or(place).strip_prefix("words-")?;
    let mut parts = i.splitn(2, '-');
    let index = parts.next().filter(|i| digits(i))?.parse::<u32>().ok().filter(|i| *i > 0)?;
    parts.next().map_or(true, digits).then_some(index)
}

/// When the words' wallet of index `i` (0 the main one, i `words-<i>`) moved to its key, as `rec` has it. A words
/// wallet with no time of its own falls back on the main wallet's (it may have moved under v0.7.20, before each one's
/// time was kept).
pub fn moved_at(rec: &crate::recovery::Record, i: u32) -> Option<u64> {
    match i {
        0 => rec.wallet_key_at,
        _ => rec.words_key_at.get(&format!("words-{}", i)).copied().or(rec.wallet_key_at),
    }
}

/// The encrypted backups among `backups` of the wallets the recovery words lock (`backup_words_index`) last written
/// before their own wallet moved to its key (`moved_at`).
pub fn backups_before(backups: &[(PathBuf, WalletFile)], rec: &crate::recovery::Record) -> Vec<PathBuf> {
    backups
        .iter()
        .filter(|(_, w)| *w == WalletFile::Encrypted)
        .filter(|(p, _)| {
            let Some(moved) = backup_words_index(p).and_then(|i| moved_at(rec, i)) else { return false };
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|t| t.as_secs() < moved)
        })
        .map(|(p, _)| p.clone())
        .collect()
}

/// What the old-lock item tells someone to do (`older_copies_check`).
#[derive(Debug, Clone, PartialEq)]
pub enum CopiesFix {
    /// No backup since the last move yet: back up again, then delete the copies listed.
    BackUpAgain,
    /// The last backup came after every move: only the deleting is left.
    DeleteOnly,
    /// The last backup came after every move so far, but these wallets made from the words (by label) haven't moved
    /// yet, so it still holds them under the passphrase (security QD1-n2).
    Unmoved(Vec<String>),
}

/// The fix the old-lock item gives, from `rec` and the wallets made from the words beside the main one (`words`, as
/// Settings has them).
pub fn copies_fix(rec: &crate::recovery::Record, words: &[crate::wallets::ExtraWallet]) -> CopiesFix {
    let last = rec.backup_at;
    let after_all = last.is_some() && last >= rec.wallet_key_at && rec.words_key_at.values().all(|t| last >= Some(*t));
    if !after_all {
        return CopiesFix::BackUpAgain;
    }
    let unmoved: Vec<String> = words
        .iter()
        .filter(|w| w.kind == "words" && !rec.words_key_at.contains_key(&w.name))
        .map(|w| w.label.clone())
        .collect();
    if unmoved.is_empty() { CopiesFix::DeleteOnly } else { CopiesFix::Unmoved(unmoved) }
}

/// A backup of one of the node's wallets that has no passphrase itself (plain_wallet_backups_check).
#[derive(Debug, Clone, PartialEq)]
pub struct PlainBackup {
    pub path: PathBuf,
    /// The wallet's place in the node's folder (obliterate::wallet_label), unique to it: the files are grouped by this,
    /// never by the name shown, which two wallets can share (security BK-3).
    pub place: String,
    /// The wallet's name: its label in Your wallets, else its place in the node's folder.
    pub wallet: String,
    /// Whether Your wallets lists it (a wallet made in the node by hand isn't).
    pub listed: bool,
    /// The wallet of an older data folder (one set aside or left), not of the node's folder now: its backup may be the
    /// only copy of its keys.
    pub older: bool,
    /// When the file was written (seconds), to tell the newest of a wallet's backups.
    pub at: u64,
}

/// Backups of the node's wallets that have no passphrase themselves. They aren't leftovers from before a passphrase but
/// those wallets' backups, so they're to be kept somewhere only the owner can reach: the backups item told them to go
/// once a backup with a passphrase existed, which for these never comes (ux 115). Listed by wallet, newest first, and
/// the newest of a wallet with several marked to keep (ux, v0.7.22).
pub fn plain_wallet_backups_check(of: &[PlainBackup]) -> Option<Check> {
    if of.is_empty() {
        return None;
    }
    // One entry a wallet, told by its place (security BK-3); two wallets with the same name are named with their places.
    let mut places: Vec<&PlainBackup> = Vec::new();
    for b in of {
        if !places.iter().any(|w| w.place == b.place) {
            places.push(b);
        }
    }
    let names: Vec<String> = places
        .iter()
        .map(|w| {
            if places.iter().any(|o| o.place != w.place && o.wallet == w.wallet) {
                format!("{} ({})", w.wallet, w.place)
            } else {
                w.wallet.clone()
            }
        })
        .collect();
    let quoted = |n: &str| format!("\u{201c}{}\u{201d}", n);
    let listed = match names.as_slice() {
        [one] => quoted(one),
        [rest @ .., last] => format!(
            "{} and {}",
            rest.iter().map(|n| quoted(n)).collect::<Vec<_>>().join(", "),
            quoted(last)
        ),
        [] => String::new(),
    };
    let (n, one_wallet) = (of.len(), names.len() == 1);
    let title = match (n, one_wallet) {
        (1, _) => format!("The backup of {} has no passphrase", listed),
        (_, true) => format!("{} backups of {} have no passphrase", n, listed),
        _ => format!("{} backups of wallets with no passphrase", n),
    };
    let detail = format!(
        "{} {} no passphrase, so {} backup{} {} none either: anyone who can read {} can spend {} coins.",
        listed,
        if one_wallet { "has" } else { "have" },
        if one_wallet { "its" } else { "their" },
        if n == 1 { "" } else { "s" },
        if n == 1 { "has" } else { "have" },
        if n == 1 { "it" } else { "them" },
        if one_wallet { "that wallet's" } else { "those wallets'" },
    );
    let mut detail = detail;
    let unlisted: Vec<&str> =
        names.iter().zip(&places).filter(|(_, w)| !w.listed && !w.older).map(|(n, _)| n.as_str()).collect();
    let older: Vec<&str> = names.iter().zip(&places).filter(|(_, w)| w.older).map(|(n, _)| n.as_str()).collect();
    match older.as_slice() {
        [] => {}
        [one] => detail.push_str(&format!(" {} is the wallet of an older FreeBank data folder, not one of Your wallets.", quoted(one))),
        [rest @ .., last] => detail.push_str(&format!(
            " {} and {} are the wallets of older FreeBank data folders, not among Your wallets.",
            rest.iter().map(|n| quoted(n)).collect::<Vec<_>>().join(", "),
            quoted(last)
        )),
    }
    match unlisted.as_slice() {
        [] => {}
        [one] => detail.push_str(&format!(
            " {} is a wallet in your FreeBank node's folder, not one of Your wallets.",
            quoted(one)
        )),
        _ => detail.push_str(" Those are wallets in your FreeBank node's folder, not among Your wallets."),
    }
    // By wallet (its place), newest first; the newest of a wallet with several is the one to keep.
    let mut files: Vec<String> = Vec::new();
    let mut keep: Vec<String> = Vec::new();
    for w in &places {
        let mut mine: Vec<&PlainBackup> = of.iter().filter(|b| b.place == w.place).collect();
        mine.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.path.cmp(&a.path)));
        if mine.len() > 1 {
            keep.push(mine[0].path.to_string_lossy().into_owned());
        }
        files.extend(mine.iter().map(|b| b.path.to_string_lossy().into_owned()));
    }
    let several = !keep.is_empty();
    let why = if older.is_empty() {
        format!(
            "{} the backup{} of {} you still have",
            if n == 1 { "it's" } else { "they're" },
            if n == 1 { "" } else { "s" },
            if one_wallet { "a wallet" } else { "wallets" },
        )
    } else {
        format!("{} may be the only copy of {} keys", if n == 1 { "it" } else { "they" }, if one_wallet { "that wallet's" } else { "those wallets'" })
    };
    let fix = format!(
        "Keep {} where only you can reach {}, such as an encrypted USB drive. Don't delete {}: {}.{}",
        if n == 1 { "it" } else { "them" },
        if n == 1 { "it" } else { "them" },
        if n == 1 { "it" } else if several { "the newest of each (marked below)" } else { "them" },
        why,
        // A place can have held another wallet before (a Start over, a wallet removed): an older copy may be of that one.
        if several { " Older copies of the same wallet can go, unless one holds coins this wallet doesn't." } else { "" },
    );
    let mut c = Check::new("plain-wallets", Level::Warn, title, detail, fix);
    c.files = files;
    c.keep = keep;
    Some(c)
}

/// `backups`: each backup the app made and what it is, and each wallet a restore or setup moved aside
/// (`asides`, see `aside_wallets`). Red while any of them has no passphrase: its keys are in the clear.
pub fn backups_check(backups: &[(PathBuf, WalletFile)], asides: &[(PathBuf, WalletFile)]) -> Check {
    const ID: &str = "backups";
    let plain_in = |list: &[(PathBuf, WalletFile)]| -> Vec<String> {
        list.iter()
            .filter(|(_, w)| *w == WalletFile::Unencrypted)
            .map(|(p, _)| p.to_string_lossy().into_owned())
            .collect()
    };
    let plain = plain_in(backups);
    let plain_aside = plain_in(asides);
    let sealed = backups.iter().filter(|(_, w)| *w == WalletFile::Encrypted).count();
    if plain.is_empty() && plain_aside.is_empty() {
        let mut detail = match sealed {
            0 => "FreeBank hasn't found any wallet backup it made on this computer that lacks a passphrase.".to_string(),
            1 => "The wallet backup FreeBank made on this computer needs your passphrase to use.".to_string(),
            n => format!("The {} wallet backups FreeBank made on this computer need your passphrase to use.", n),
        };
        match asides.iter().filter(|(_, w)| *w == WalletFile::Encrypted).count() {
            0 => {}
            1 => detail.push_str(" The wallet FreeBank moved aside needs a passphrase too."),
            n => detail.push_str(&format!(" The {} wallets FreeBank moved aside need a passphrase too.", n)),
        }
        return Check::new(ID, Level::Ok, "No unencrypted wallet backups", detail, "");
    }
    let n = plain.len() + plain_aside.len();
    let them = |k: usize| if k == 1 { "it" } else { "them" };
    let title = match (plain.len(), plain_aside.len()) {
        (1, 0) => "An unencrypted wallet backup is on this computer".to_string(),
        (b, 0) => format!("{} unencrypted wallet backups are on this computer", b),
        (0, 1) => "An unencrypted wallet FreeBank moved aside is on this computer".to_string(),
        (0, a) => format!("{} unencrypted wallets FreeBank moved aside are on this computer", a),
        _ => format!("{} unencrypted wallet copies are on this computer", n),
    };
    let mut detail = Vec::new();
    if !plain.is_empty() {
        detail.push(format!(
            "FreeBank saved {} before your wallet had a passphrase.",
            if plain.len() == 1 { "this backup" } else { "these backups" }
        ));
    }
    if !plain_aside.is_empty() {
        detail.push(format!(
            "FreeBank moved {} aside when it set up or restored your wallet, and kept {} as it promised.",
            if plain_aside.len() == 1 { "this wallet" } else { "these wallets" },
            them(plain_aside.len())
        ));
    }
    detail.push(format!(
        "Anyone who can read {} can spend the coins its keys hold, even after you set a passphrase.",
        them(n)
    ));
    let fix = if plain_aside.is_empty() {
        format!(
            "Once you have a new backup made with your passphrase, delete {}, or move {} somewhere only you can \
             reach, such as an encrypted USB drive. FreeBank never deletes a backup by itself.",
            them(n),
            them(n)
        )
    } else {
        let mut fix = Vec::new();
        if !plain.is_empty() {
            fix.push(format!(
                "Once you have a new backup made with your passphrase, delete the unencrypted {}, or move {} \
                 somewhere only you can reach, such as an encrypted USB drive.",
                if plain.len() == 1 { "backup" } else { "backups" },
                them(plain.len())
            ));
        }
        let (w, k) = (if plain_aside.len() == 1 { "wallet" } else { "wallets" }, them(plain_aside.len()));
        fix.push(format!(
            "If the {} FreeBank moved aside may hold coins you still need, keep {} only somewhere like an \
             encrypted USB drive; otherwise delete {}. FreeBank never deletes {} by itself.",
            w, k, k, k
        ));
        fix.join(" ")
    };
    let mut c = Check::new(ID, Level::Red, title, detail.join(" "), fix);
    c.files = plain;
    c.files.extend(plain_aside);
    c
}

// ---- Wallets a restore or setup moved aside ----

/// The folders a restore or setup moved aside, once each: those Settings records (setup's moves of
/// an older data folder, and a restore's of the wallet it replaced, recovery/job.rs) and any named
/// <datadir>.old-<time>[-n] beside the data folder, recorded or not.
pub fn aside_folders(s: &Settings) -> Vec<PathBuf> {
    let datadir = PathBuf::from(&s.datadir);
    let mut found: Vec<PathBuf> = s.moved_aside.iter().map(PathBuf::from).collect();
    if let (Some(parent), Some(name)) = (datadir.parent(), datadir.file_name()) {
        let prefix = format!("{}.old-", name.to_string_lossy());
        let mut named: Vec<PathBuf> = std::fs::read_dir(parent)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_prefix(&prefix).is_some_and(crate::node::aside_stamp)
            })
            .map(|e| e.path())
            .collect();
        named.sort();
        found.extend(named);
    }
    // The data folder in use is never moved aside, even when Settings records it: pointing the data folder back at a
    // moved-aside folder is how an old wallet comes back. Nor is a folder that holds it.
    let live = datadir.canonicalize().unwrap_or_else(|_| datadir.clone());
    let mut kept: Vec<PathBuf> = Vec::new();
    for p in found.into_iter().filter(|p| p.is_dir()) {
        let holds_live = datadir.ancestors().chain(live.ancestors()).any(|a| same_place(a, &p));
        if !holds_live && !kept.iter().any(|k| same_place(k, &p)) {
            kept.push(p);
        }
    }
    kept
}

/// Whether two paths name the same file or folder: by device and inode where there are such (a case-insensitive disk
/// gives one folder several spellings, which real paths needn't make one), else by their real paths.
pub(crate) fn same_place(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return x.dev() == y.dev() && x.ino() == y.ino();
        }
    }
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    real(a) == real(b)
}

/// The wallet files in the folders a restore or setup moved aside: wallet.dat, wallets/, and named ones such as a
/// restore's wallet.dat.old-<time>, only those physically in the folder (node::wallet_files_in: not through its conf's
/// walletdir= or a link), and never one of the data folder in use's own.
pub fn aside_wallets(s: &Settings) -> Vec<PathBuf> {
    let live = node::wallet_files(Path::new(&s.datadir));
    aside_folders(s).iter().flat_map(|d| node::wallet_files_in(d)).filter(|p| !live.iter().any(|l| same_place(l, p))).collect()
}

/// The one of `known` that `want` names, compared as real paths: what "Show in folder" may open.
pub fn revealable(known: impl IntoIterator<Item = PathBuf>, want: &Path) -> Option<PathBuf> {
    let want = want.canonicalize().unwrap_or_else(|_| want.to_path_buf());
    known.into_iter().find(|p| p.canonicalize().map(|c| c == want).unwrap_or(false))
}

// ---- The node program's signature ----

/// Written into releases/<tag>/ once the archive has passed the signature and hash checks. The
/// panel asks the node manager, which also refuses to start a release without it.
#[cfg(test)]
pub const VERIFIED_MARK: &str = crate::node::install::VERIFIED;

pub fn signature_check(mgr: &NodeManager, installed_tag: Option<&str>) -> Check {
    const ID: &str = "signature";
    let Some(tag) = installed_tag else {
        return Check::new(
            ID,
            Level::Info,
            "FreeBank didn't install your FreeBank node's program",
            "Your FreeBank node runs a freebankd installed some other way, so the app can't vouch for it. FreeBank's \
             releases are at github.com/mbdrivechains/freebank, with checksums signed by the FreeBank release key.",
            "Check the signature of the release you run, as the FreeBank guide's \"Verify your download\" shows.",
        );
    };
    let bin = mgr.freebankd(tag);
    if !bin.is_file() {
        return Check::new(
            ID,
            Level::Info,
            "The FreeBank node's program is missing",
            format!("freebankd {} isn't in {} any more.", tag, mgr.release_dir(tag).display()),
            "Set FreeBank up again: it downloads the program and checks its signature.",
        );
    }
    if mgr.verified(tag) {
        return Check::new(
            ID,
            Level::Ok,
            "Your FreeBank node's program passed the signature check",
            format!(
                "FreeBank checked freebankd {} against the FreeBank release key and its signed checksums before \
                 installing it.",
                tag
            ),
            "",
        );
    }
    Check::new(
        ID,
        Level::Red,
        "Your FreeBank node's program wasn't signature-checked",
        format!(
            "freebankd {} in {} was installed before the app checked release signatures, so FreeBank can't vouch \
             for it and won't start it.",
            tag,
            mgr.release_dir(tag).display()
        ),
        "Download it again on the Node tab, or set FreeBank up again: either way FreeBank checks the signature \
         first. Your wallet and data folder stay.",
    )
}

// ---- Who else can read the keys on disk ----

/// Can another account on this computer read `path` (or list it, for a folder)? Its mode must let
/// the group or everyone read it, and every folder above must let them through: a private folder
/// anywhere above keeps it private. None for a private or missing path.
#[cfg(unix)]
pub fn readable_by_others(path: &Path) -> Option<&'static str> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    let (mut other, mut group) = (mode & 0o004 != 0, mode & 0o040 != 0);
    if !other && !group {
        return None;
    }
    let full = path.canonicalize().ok()?;
    for dir in full.ancestors().skip(1) {
        let m = std::fs::metadata(dir).ok()?.permissions().mode();
        other &= m & 0o001 != 0;
        // A group member passes with the folder's group bit, or with everyone's.
        group &= m & 0o011 != 0;
        if !other && !group {
            return None;
        }
    }
    Some(if other { "every account" } else { "your group" })
}

#[cfg(not(unix))]
pub fn readable_by_others(_path: &Path) -> Option<&'static str> {
    None
}

/// A secret on disk and the folder to make private to protect it.
#[derive(Debug, Clone)]
pub struct Secret {
    pub path: PathBuf,
    /// "chmod 700" this folder (or "chmod 600" the file when None).
    pub folder: Option<PathBuf>,
}

/// The files that hold keys or logins: the app's phone keys (<app data>/phone/ and its files), the
/// app seed (<app data>/wallet/seed.enc, when there is one), and in the node's data folder its RPC
/// cookie, its wallets, and freebank.conf when it holds a login (rpcpassword= or rpcauth=).
pub fn secrets(app_dir: &Path, datadir: &Path, conf: &Conf) -> Vec<Secret> {
    let mut out = Vec::new();
    let phone = app_dir.join("phone");
    if phone.is_dir() {
        out.push(Secret { path: phone.clone(), folder: Some(phone.clone()) });
        let mut files: Vec<PathBuf> = std::fs::read_dir(&phone)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        out.extend(files.into_iter().map(|path| Secret { path, folder: Some(phone.clone()) }));
    }
    let seed = app_dir.join("wallet").join("seed.enc");
    if seed.is_file() {
        out.push(Secret { path: seed, folder: Some(app_dir.join("wallet")) });
    }
    if datadir.is_dir() {
        let d = Some(datadir.to_path_buf());
        let cookie = datadir.join(".cookie");
        if cookie.is_file() {
            out.push(Secret { path: cookie, folder: d.clone() });
        }
        if conf.rpc_login {
            out.push(Secret { path: datadir.join("freebank.conf"), folder: d.clone() });
        }
        // A wallet in the data folder is closed off with it; one in a walletdir= elsewhere, with that folder.
        let walletdir = node::conf_walletdir(datadir);
        out.extend(node::wallet_files(datadir).into_iter().map(|path| {
            let folder = if path.starts_with(datadir) {
                datadir.to_path_buf()
            } else {
                walletdir.clone().filter(|w| path.starts_with(w)).or_else(|| path.parent().map(Path::to_path_buf)).unwrap_or_else(|| datadir.to_path_buf())
            };
            Secret { path, folder: Some(folder) }
        }));
    }
    out
}

/// `exposed`: each secret others can read, with who ("every account" / "your group").
pub fn files_check(exposed: &[(Secret, &'static str)]) -> Check {
    const ID: &str = "files";
    if exposed.is_empty() {
        return Check::new(
            ID,
            Level::Ok,
            "Your keys and logins on disk are private",
            "Only your account can read the FreeBank node's login cookie and wallet, and the app's phone keys and wallet seed.",
            "",
        );
    }
    let names: Vec<String> = exposed.iter().map(|(s, _)| s.path.to_string_lossy().into_owned()).collect();
    let everyone = exposed.iter().any(|(_, who)| *who == "every account");
    let mut fixes: Vec<String> = Vec::new();
    for (s, _) in exposed {
        let cmd = match &s.folder {
            Some(f) => format!("chmod 700 {}", shell_quoted(f)),
            None => format!("chmod 600 {}", shell_quoted(&s.path)),
        };
        if !fixes.contains(&cmd) {
            fixes.push(cmd);
        }
    }
    Check::new(
        ID,
        Level::Warn,
        "Other accounts on this computer can read some of your keys",
        format!(
            "{} can read {}. These hold keys or logins for your FreeBank node and wallet.",
            if everyone { "Every account on this computer" } else { "Accounts in your group" },
            names.join(", ")
        ),
        format!("In a terminal, run: {}", fixes.join("; ")),
    )
}

// ---- The eCash side: the enforcer and the eCash node ----

/// The eCash node (REST; Core serves REST on its RPC port) and the enforcer (gRPC), as the app
/// reaches them. On another computer: an info line. On this one but answering on a network
/// address as well: a warning, since the enforcer's wallet and the eCash node's RPC must not be
/// reachable by strangers. They are the stack's, not the app's, so the fix is theirs.
/// `own`: this computer's network addresses; the eCash side set at one of them runs here, not on another computer.
pub fn stack_check(rest: &str, enforcer: &str, own: &[IpAddr], rest_open: &[SocketAddr], enforcer_open: &[SocketAddr]) -> Check {
    const ID: &str = "stack";
    let remote: Vec<String> = [("The eCash node", rest), ("The enforcer", enforcer)]
        .iter()
        .filter(|(_, a)| !on_this_computer(host_part(a), own))
        .map(|(n, a)| format!("{} is at {}", n, a))
        .collect();
    if !enforcer_open.is_empty() || !rest_open.is_empty() {
        let mut found = Vec::new();
        if !enforcer_open.is_empty() {
            found.push(format!("the enforcer's gRPC port answers at {}", list_addrs(enforcer_open)));
        }
        if !rest_open.is_empty() {
            found.push(format!("the eCash node's RPC port answers at {}", list_addrs(rest_open)));
        }
        return Check::new(
            ID,
            Level::Warn,
            "The eCash side answers on your network",
            format!(
                "On this computer, {}. They belong to the eCash side (BitWindow runs them), not to FreeBank. The \
                 enforcer's wallet and the eCash node's controls must not be reachable by strangers.",
                found.join(", and ")
            ),
            "Bind them to 127.0.0.1 (the enforcer's --serve-grpc-addr, the eCash node's rpcbind), or block those \
             ports in your firewall.",
        );
    }
    if !remote.is_empty() {
        let (its, those) = if remote.len() == 1 { ("Its port belongs", "that port") } else { ("Their ports belong", "those ports") };
        return Check::new(
            ID,
            Level::Info,
            "The eCash side runs on another computer",
            format!(
                "{}. {} to the eCash side, not to FreeBank, and must not be reachable by strangers: the enforcer's \
                 gRPC controls its wallet.",
                remote.join("; "),
                its
            ),
            format!("Keep {} behind a firewall, or on a private network such as Tailscale.", those),
        );
    }
    Check::new(
        ID,
        Level::Ok,
        "The eCash side stays on this computer",
        format!(
            "FreeBank reaches the eCash node at {} and the enforcer at {}, and neither answers on your network.",
            rest, enforcer
        ),
        "",
    )
}

// ---- Network probes ----

fn list_addrs(a: &[SocketAddr]) -> String {
    a.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")
}

/// This computer's own addresses other than loopback: the ones other computers could use to reach
/// it. IPv6 link-local addresses are left out (dialling them needs an interface).
#[cfg(unix)]
pub fn network_addresses() -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    // SAFETY: getifaddrs hands back a list we only read, then free with freeifaddrs.
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut p = ifap;
        while !p.is_null() {
            let ifa = &*p;
            if !ifa.ifa_addr.is_null() {
                match (*ifa.ifa_addr).sa_family as i32 {
                    libc::AF_INET => {
                        let sa = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                        out.push(IpAddr::V4(Ipv4Addr::from(u32::from_be(sa.sin_addr.s_addr))));
                    }
                    libc::AF_INET6 => {
                        let sa = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                        out.push(IpAddr::V6(Ipv6Addr::from(sa.sin6_addr.s6_addr)));
                    }
                    _ => {}
                }
            }
            p = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    let mut keep: Vec<IpAddr> = Vec::new();
    for ip in out {
        let link_local = matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80);
        if !ip.is_loopback() && !ip.is_unspecified() && !link_local && !keep.contains(&ip) {
            keep.push(ip);
        }
    }
    keep
}

#[cfg(not(unix))]
pub fn network_addresses() -> Vec<IpAddr> {
    Vec::new()
}

/// Which of `addrs` accept a TCP connection on `port`, tried together, each for at most `wait`.
/// A connect to this computer's own address goes nowhere near the network, so it shows what a
/// program is bound to, not what a firewall lets through.
pub async fn answering(addrs: &[IpAddr], port: u16, wait: Duration) -> Vec<SocketAddr> {
    if port == 0 {
        return Vec::new();
    }
    let tries = addrs.iter().map(|ip| {
        let sa = SocketAddr::new(*ip, port);
        async move {
            match tokio::time::timeout(wait, tokio::net::TcpStream::connect(sa)).await {
                Ok(Ok(_)) => Some(sa),
                _ => None,
            }
        }
    });
    futures_util::future::join_all(tries).await.into_iter().flatten().collect()
}

/// A node error without its "RPC error <code>: " prefix, for a sentence.
fn plain_error(e: &str) -> String {
    let e = e.trim();
    match e.strip_prefix("RPC error") {
        Some(rest) => rest.split_once(": ").map(|(_, m)| m).unwrap_or(rest).trim().to_string(),
        None => e.to_string(),
    }
}

/// The port of a "host:port" endpoint, if it has one.
fn port_of(endpoint: &str) -> Option<u16> {
    endpoint.rsplit_once(':').and_then(|(_, p)| p.parse().ok())
}

// ---------------------------------------------------------------------------------------------
// The commands
// ---------------------------------------------------------------------------------------------

type Mgr = Arc<NodeManager>;

/// Where "Back up wallet" saves: Documents, else the home folder (node/commands.rs, wallet_backup).
/// Both are searched: a backup made while there was no Documents folder is in the home folder.
fn backup_folders(app: &AppHandle) -> Vec<PathBuf> {
    let path = app.path();
    let docs = path.document_dir().ok().filter(|d| d.is_dir());
    docs.into_iter().chain(path.home_dir().ok()).collect()
}

fn all_backups(app: &AppHandle, mgr: &NodeManager) -> Vec<PathBuf> {
    known_backups(&recorded_backups(&mgr.app_dir), &backup_folders(app))
}

/// Every check, worst first. `wallet`: the wallet's state from the node the app is connected to.
pub async fn run_checks(
    mgr: &NodeManager,
    s: &Settings,
    wallet: Result<Option<WalletStatus>, String>,
    backups: Vec<PathBuf>,
) -> Vec<Check> {
    let datadir = PathBuf::from(&s.datadir);
    let conf_path = datadir.join("freebank.conf");
    let conf = parse_conf(&std::fs::read_to_string(&conf_path).unwrap_or_default());

    // Connects to this computer's network addresses: the node's RPC, the enforcer and the eCash
    // node's port when they are on this computer (elsewhere, they aren't ours to probe).
    let addrs = network_addresses();
    let wait = Duration::from_millis(600);
    let local_port = |e: &str| if on_this_computer(host_part(e), &addrs) { port_of(e).unwrap_or(0) } else { 0 };
    let (rpc_open, enforcer_open, rest_open) = tokio::join!(
        answering(&addrs, s.rpc_port, wait),
        answering(&addrs, local_port(&s.enforcer), wait),
        answering(&addrs, local_port(&s.rest), wait),
    );

    let app_dir = mgr.app_dir.clone();
    let conf2 = conf.clone();
    let s2 = s.clone();
    let extra = s.extra_wallets.clone();
    let (scanned, scanned_asides, exposed, of_plain) = tokio::task::spawn_blocking(move || {
        let scan = |list: Vec<PathBuf>| -> Vec<(PathBuf, WalletFile)> {
            list.into_iter()
                .filter_map(|p| wallet_file_cached(&p).ok().map(|w| (p, w)))
                .filter(|(_, w)| *w != WalletFile::NotAWallet)
                .collect()
        };
        let mut scanned = scan(backups);
        let scanned_asides = scan(aside_wallets(&s2));
        // The node's own wallets beside the main one that have no passphrase: their backups are kept, not told to go
        // (plain_wallet_backups_check). A backup is matched against every name a backup can carry, the longest
        // winning (backup_owner), so another wallet's or an older folder's backup is never taken for one of these.
        let mut labels: Vec<String> = Vec::new();
        let mut plain_wallets: Vec<(String, String, bool)> = Vec::new();
        for w in crate::node::wallet_files(&datadir).into_iter().skip(1) {
            let label = crate::node::obliterate::wallet_label(&datadir, &w);
            if matches!(wallet_file_cached(&w), Ok(WalletFile::Unencrypted)) {
                let name = node_wallet_name(&datadir, &w);
                let listed = extra.iter().find(|e| e.name == label || name.as_deref() == Some(e.name.as_str()));
                let shown = listed.map_or_else(|| label.clone(), |e| e.label.clone());
                plain_wallets.push((label.clone(), shown, listed.is_some()));
            }
            labels.push(label);
        }
        // An older folder's backup that has no passphrase is kept too: that folder's wallet can be gone, and then the
        // backup is the only copy of its keys.
        let mut older_labels: Vec<String> = Vec::new();
        for d in s2.created().iter().chain(s2.moved_aside.iter()).map(PathBuf::from) {
            if d != datadir {
                if let Some(n) = d.file_name() {
                    let label = crate::node::obliterate::file_safe(n.to_string_lossy().trim_start_matches('.'));
                    labels.push(label.clone());
                    older_labels.push(label);
                }
            }
        }
        let mut of_plain = Vec::new();
        scanned.retain(|(p, w)| {
            let owner = (*w == WalletFile::Unencrypted).then(|| backup_owner(p, &labels)).flatten();
            let of = owner.and_then(|owner| {
                plain_wallets.iter().find(|(label, _, _)| label == owner).map(|(place, shown, listed)| (place.clone(), shown.clone(), *listed, false)).or_else(|| {
                    older_labels.iter().any(|l| l == owner).then(|| (format!("older:{owner}"), owner.to_string(), false, true))
                })
            });
            match of {
                Some((place, shown, listed, older)) => {
                    let at = std::fs::metadata(p)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs());
                    of_plain.push(PlainBackup { path: p.clone(), place, wallet: shown, listed, older, at });
                    false
                }
                None => true,
            }
        });
        let exposed: Vec<(Secret, &'static str)> = secrets(&app_dir, &datadir, &conf2)
            .into_iter()
            .filter_map(|s| readable_by_others(&s.path).map(|who| (s, who)))
            .collect();
        (scanned, scanned_asides, exposed, of_plain)
    })
    .await
    .unwrap_or_default();

    let mut checks = vec![
        wallet_check(&wallet),
        rpc_check(&conf, &conf_path, s.rpc_port, &rpc_open),
        zmq_check(&conf, &conf_path),
        p2p_check(&conf, s.p2p_port),
        backups_check(&scanned, &scanned_asides),
        signature_check(mgr, s.installed_tag.as_deref()),
        files_check(&exposed),
        stack_check(&s.rest, &s.enforcer, &addrs, &rest_open, &enforcer_open),
    ];
    let rec = crate::recovery::Record::load(&mgr.app_dir);
    let asides: Vec<PathBuf> = match rec.wallet_key_at {
        Some(_) => scanned_asides.iter().filter(|(_, w)| *w == WalletFile::Encrypted).map(|(p, _)| p.clone()).collect(),
        None => vec![],
    };
    let fix = copies_fix(&rec, &s.extra_wallets);
    checks.extend(older_copies_check(&backups_before(&scanned, &rec), &asides, &fix));
    checks.extend(same_pass_check(&rec.same_pass, &s.extra_wallets, crate::rpc::main_wallet().as_deref()));
    if let Some(c) = plain_wallet_backups_check(&of_plain) {
        // "No unencrypted wallet backups" wouldn't be true beside it.
        checks.retain(|k| !(k.id == "backups" && k.level == Level::Ok));
        checks.push(c);
    }
    // Worst first; the order above within a level.
    checks.sort_by(|a, b| b.level.cmp(&a.level));
    checks
}

/// Settings > Security, and Home's red items: every check, worst first.
#[tauri::command]
pub async fn security_check(
    app: AppHandle,
    mgr: State<'_, Mgr>,
    client: State<'_, ClientState>,
) -> Result<Vec<Check>, String> {
    let s = mgr.settings.lock().await.clone();
    let wallet = {
        // The main wallet, whichever the screens chose (v0.2.6, several wallets).
        let shared = client.lock().await;
        let mut c = shared.for_main();
        if !c.is_configured() {
            Ok(None)
        } else {
            match tokio::time::timeout(Duration::from_secs(10), crate::wallet::status(&mut c)).await {
                Ok(r) => r.map(Some).map_err(|e| plain_error(&e)),
                Err(_) => Err("it took too long".into()),
            }
        }
    };
    let backups = all_backups(&app, &mgr);
    Ok(run_checks(&mgr, &s, wallet, backups).await)
}

/// "Show in folder" for an unencrypted backup or moved-aside wallet: opens the folder it is in (and
/// selects it on a Mac). Only a backup the app knows it made, or a wallet in a folder a restore or
/// setup moved aside, is shown; any other path is refused.
#[tauri::command]
pub async fn security_reveal(app: AppHandle, mgr: State<'_, Mgr>, path: String) -> Result<(), String> {
    let s = mgr.settings.lock().await.clone();
    let known = revealable(all_backups(&app, &mgr).into_iter().chain(aside_wallets(&s)), Path::new(&path))
        .ok_or("FreeBank shows only the wallet backups it made and the wallets it moved aside.")?;
    reveal(&known)
}

fn reveal(file: &Path) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg("-R").arg(file);
        c
    } else {
        let folder = file.parent().ok_or("That backup has no folder.")?;
        let mut c = std::process::Command::new("xdg-open");
        c.arg(folder);
        c
    };
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't open the file manager: {}", e))?;
    // Reaped in the background so it doesn't linger.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests;
