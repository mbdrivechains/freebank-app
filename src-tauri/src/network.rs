//! The networks this app runs on (v0.5.0): beta as before, easynet (mbdrivechains' CPU-mined test network on eCash's
//! rules), mainnet from the fork, and any later test network. Each is a set of facts here, not code elsewhere.
//!
//! The app runs one network at a time, chosen at launch: `network.json` in the app's folder (FREEBANK_NETWORK for a
//! developer). Each network keeps its own app folder: beta's is the app's folder itself, as it always was, and the
//! others are `networks/<id>/` inside it, so their settings, wallets' records, receipts and phone pairings never mix.
//! Switching restarts the app (`switch`).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What kind of eCash chain a network's L1 is, for the app's eCash wallet: its address and key prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum L1Kind {
    /// Bitcoin's main prefixes (bc1…, xpub): eCash beta, and eCash mainnet.
    Main,
    /// Bitcoin's test prefixes (tb1…, tpub): easynet, which the enforcer runs as testnet4.
    Test,
}

/// Which FreeBank releases a network runs, and what its archive is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// v0.2.N, archive `<asset>-0.2.N-<triplet>.tar.gz` (beta).
    V02,
    /// v0.2.N, then v1.x.y from v1.0.1 (easynet, v0.6.10), each in its easynet build: v1.0.1 credits every deposit
    /// under eCash's new enforcer, a hard fork on easynet. Its v1.x count while they are pre-releases, as FreeBank keeps
    /// them until mainnet's switch-on.
    V02ThenV1,
    /// v1.x.y (mainnet).
    V1,
}

/// An eCash program the app can install for a network: one archive per platform, its sha256 pinned here (the
/// release's SHA256SUMS isn't signed, so the app trusts only these).
#[derive(Debug)]
pub struct Download {
    /// The archive's URL with `{platform}` for "x86_64-linux-gnu" or "universal-apple-darwin".
    pub url: &'static str,
    pub linux: &'static str,
    pub mac: &'static str,
}

/// A UTXO snapshot the network's node can start from (v0.5.1): the node then reaches the tip in about an hour and checks
/// the older history behind it in the background. The node itself refuses a file whose UTXO hash isn't the one compiled
/// into it for that height; the sha256 here only spares a wasted load.
#[derive(Debug)]
pub struct Snapshot {
    /// "ava", "ava935" (until v0.6.3 "ours", and "l2l" for LayerTwo Labs' copy of 935,000): what the screens and the
    /// settings call it.
    pub id: &'static str,
    /// Who publishes it, as the screens name it.
    pub source: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    pub height: u64,
    /// Its block, as `getchainstates` names a loaded snapshot.
    pub blockhash: &'static str,
    /// The network bytes the node wants in the file's header (v0.6.3). A file made on another network carries that
    /// network's (Bitcoin's in Ava Chow's files, alphanet's in LayerTwo Labs'), so the app writes these over them once the
    /// download is whole; `sha256` is of the file after that.
    pub network: [u8; 4],
}

/// The eCash node and enforcer the app installs and runs for a network itself (v0.5.0), and their default ports.
#[derive(Debug)]
pub struct Stack {
    /// The release, e.g. "easynet-3.1": its programs' folder name.
    pub tag: &'static str,
    /// The chain it runs, e.g. "easynet-3" (reset 3): its data folder's name. A new release on the same chain keeps the
    /// data; a reset (a new chain) starts a folder of its own.
    pub chain: &'static str,
    pub node: Download,
    pub enforcer: Download,
    /// The node's config section (`[easynet]`, `[main]`).
    pub section: &'static str,
    /// The folder inside its data folder the node keeps this chain's files in: "easynet"; "" for main, whose files are
    /// at the top.
    pub folder: &'static str,
    /// The transaction index (`txindex=1`). Not on beta: freebankd reads deposits from the block itself (v0.2.17), and
    /// on beta's chain the index alone is about 70 GB.
    pub txindex: bool,
    /// Snapshots to start from, the first that answers first (v0.5.1). None: a sync from the start.
    pub snapshots: &'static [Snapshot],
    /// The whole chain on disk once the node has every block, in GB of 10^9 bytes (as a Mac's Finder counts), for the disk
    /// check (a full beta node of ours, 2026-10-20: blocks 818 GiB and chainstate 11 GiB by `du -h`, so about 890 GB; no
    /// txindex).
    pub full_gb: u64,
    pub p2p: u16,
    pub rpc: u16,
    pub zmq: u16,
    /// The enforcer's gRPC and JSON-RPC. Not the enforcer's own defaults (50051, 8122): those are BitWindow's beta
    /// enforcer's, and both stacks may run on one computer.
    pub grpc: u16,
    pub erpc: u16,
    /// The enforcer's network flags.
    pub enforcer_args: &'static [&'static str],
    /// Peers the node asks first (`addnode=`): without them it waits a minute before trying its fixed seeds.
    pub seeds: &'static [&'static str],
}

#[derive(Debug)]
pub struct Network {
    /// "beta", "easynet", "mainnet": the app folder's name under networks/ (beta keeps the top), and network.json's word.
    pub id: &'static str,
    /// What the screens call it.
    pub name: &'static str,
    /// What the screens call its eCash chain.
    pub l1: &'static str,
    /// How long a payment waits for its FreeBank block, in words (v0.7.11, ux's FRICTION 9: easynet's came 13 to 44
    /// minutes apart, not ten).
    pub block_wait: &'static str,
    /// How long 6 FreeBank blocks take, in words: a deposit's wait before it can be spent, from node v1.2.11 (ux's note
    /// on v0.7.22 candidate 6: a newcomer can't turn 6 blocks into a wait).
    pub six_blocks_wait: &'static str,
    /// The same pace as minutes a FreeBank block takes, least to most (equal: about that long): Home's countdown to a
    /// deposit's spendable block turns N blocks into words from it, so that 6 reads as six_blocks_wait.
    pub block_minutes: (u32, u32),
    /// Offered by the network switch (mainnet: from fork day).
    pub ready: bool,
    /// FreeBank's own chain runs on this network. False: only the eCash wallet works (v0.7.5, eCash's mainnet while FreeBank
    /// isn't open there): the app never installs or starts freebankd there, and its FreeBank screens say it isn't open.
    pub freebank_on: bool,
    /// The network has closed, since when (in words): it is no longer offered, and an app still on it says so (v0.6.8:
    /// beta, closed 2026-10-26).
    pub closed: Option<&'static str>,
    // ---- The FreeBank node
    pub line: Line,
    /// The start of its archives' names: "freebank", or "freebank-easynet" (freebankd's easynet build, the same release).
    pub asset: &'static str,
    /// freebankd's network folder inside its -datadir: None on beta (its files are at the top), else the folder an
    /// easynet or mainnet build keeps its files in. The app's data folder setting is that folder itself.
    pub net_folder: Option<&'static str>,
    /// Where its data folder goes by default: freebankd's default for beta; beside it for the others (their own top, so
    /// removing one network's folder never takes another's wallets).
    pub datadir: fn() -> PathBuf,
    pub rpc_port: u16,
    pub p2p_port: u16,
    /// The L1 block freebankd is pinned to (-mainchainblockpin): eCash beta's fork block, easynet's genesis.
    pub pin_height: u64,
    pub pin_hash: &'static str,
    /// When its L1 last started again from its first block (unix time of the new genesis): a FreeBank folder holding a
    /// block older than this, and no other record of its chain, is the old chain's (node/restart.rs).
    pub restarted: Option<u64>,
    /// FreeBank's network bytes on this chain: each record in its block files starts with them. A folder whose first
    /// block file starts with other bytes holds an earlier FreeBank chain on the same eCash chain, and moves aside as an
    /// eCash reset's does (node/restart.rs). Easynet's fresh start on v1.1.0 (v0.7.0) moved them from fb4bea03 to
    /// fb4bea05, on v1.2.0, Gold B (v0.7.4), to fb4bea06, on v1.2.2 (v0.7.6: signatures name their network) to
    /// fb4bea07, and on v1.2.3 (v0.7.7) to fb4bea09. None: not checked.
    pub fb_magic: Option<[u8; 4]>,
    /// The oldest node release this network's chain runs on: an older installed release isn't started, and updating
    /// from it starts the new one (v0.7.0: easynet's new chain needs v1.1.0).
    pub min_tag: Option<&'static str>,
    /// When this network's FreeBank chain began (unix seconds, its first block after the genesis): a wallet payment in no
    /// block from before then is an earlier chain's, even with no record of a move (an older app's node update reindexes
    /// onto the new chain over the old one's block files, so nothing is moved aside). None: no such start.
    pub fb_since: Option<u64>,
    /// -mainchainchain, the L1 chain name freebankd checks; "" checks none.
    pub l1_chain: &'static str,
    /// The names its eCash node gives its chain (getblockchaininfo's `chain`).
    pub l1_names: &'static [&'static str],
    pub l1_kind: L1Kind,
    /// eCash's replay stamp on this chain: the nLockTime its node takes as final whatever the height, given an input
    /// below SEQUENCE_FINAL (`IsFinalTx`, src/consensus/tx_verify.cpp). 499999999 on beta (eCash's betanet branch);
    /// 499999998 on mainnet (eCash master 6e58233) and easynet (easynet-3.1 and 3.2). Each node refuses the other's as
    /// non-final (both checked on regtest, 2026-10-24).
    pub replay_locktime: u32,
    /// FreeBank's explorer for this network: tx links and the tip. None: the network has none.
    pub explorer: Option<&'static str>,
    /// The seed's coinbase tag, which nobody else may take.
    pub seed_tag: &'static str,
    /// FreeBank's faucet for this network (`POST` an address, v0.6.1), if it has one.
    pub faucet: Option<&'static str>,
    // ---- Where an eCash stack already running is looked for (BitWindow's, or one set up by hand)
    pub rest: &'static str,
    pub enforcer: &'static str,
    /// The stack the app can install for this network, if any.
    pub stack: Option<&'static Stack>,
}

fn freebank_default() -> PathBuf {
    if cfg!(target_os = "macos") {
        crate::node::home().join("Library/Application Support/FreeBank")
    } else {
        crate::node::home().join(".freebank")
    }
}

/// `~/.freebank-<id>/<folder>` (a Mac: `~/Library/Application Support/FreeBank-<id>/<folder>`).
fn beside(id: &str, folder: &str) -> PathBuf {
    let top = freebank_default();
    let name = format!("{}-{}", top.file_name().and_then(|n| n.to_str()).unwrap_or(".freebank"), id);
    top.with_file_name(name).join(folder)
}

fn easynet_datadir() -> PathBuf {
    beside("easynet", "easynet")
}

fn mainnet_datadir() -> PathBuf {
    beside("mainnet", "mainnet")
}

pub static BETA: Network = Network {
    id: "beta",
    name: "Beta",
    l1: "eCash beta",
    block_wait: "about ten minutes",
    six_blocks_wait: "about an hour",
    block_minutes: (10, 10),
    ready: true,
    freebank_on: true,
    closed: Some("26 October 2026"),
    line: Line::V02,
    asset: "freebank",
    net_folder: None,
    datadir: freebank_default,
    rpc_port: 8454,
    p2p_port: 8455,
    pin_height: 967_680,
    pin_hash: "00000000000000030101ba5cfea54b22becc79f95dc6040beb76e01dd9d04042",
    restarted: None,
    fb_magic: None,
    min_tag: None,
    fb_since: None,
    l1_chain: "main",
    l1_names: &["main"],
    l1_kind: L1Kind::Main,
    replay_locktime: 499_999_999,
    explorer: Some("https://explorer.ecxfreebank.com"),
    seed_tag: "ecxfreebank.com",
    faucet: None,
    rest: "127.0.0.1:18302",
    enforcer: "127.0.0.1:50051",
    stack: Some(&BETA_STACK),
};

/// easynet-3.1's enforcer: L2L's bip300301_enforcer at master 6e5f79f (2026-09-24) with mbdrivechains' fixes and the
/// easynet preset. It has L2L's `betanet` preset too, and runs beta with it (tested to beta's tip, 2026-10-19).
const ENFORCER_EASYNET_3_1: Download = Download {
    url: "https://github.com/mbdrivechains/bitcoin/releases/download/easynet-3.1/bip300301_enforcer-easynet-3.1-{platform}.tar.gz",
    linux: "324e2eef90704ccb3d3da47f57772284960cd3708bb691176bc58d15501a9706",
    mac: "f83640ad58f5eff94863afec7360705a649ef37826d0925618c19e0e16d01f34",
};

/// easynet-4.1's enforcer (2026-10-31): the ecash-mainnet-3 enforcer, built by easynet's release recipe; hashes from
/// easynet-4.1's SHA256SUMS. It and easynet-4.1's node go together: easynet-4's enforcer (until v0.6.12) can't read a
/// v1.2.0 node's mempool (Core 32 dropped `bip125-replaceable`) and stops serving templates.
const ENFORCER_EASYNET_4_1: Download = Download {
    url: "https://github.com/mbdrivechains/bitcoin/releases/download/easynet-4.1/bip300301_enforcer-easynet-4.1-{platform}.tar.gz",
    linux: "88a518ab0521abb604e688f84b9cfccf8a571eef70a7e2524e03cd612f8c34c1",
    mac: "1fc5cb480ce5910b6757cd68812dd4e0699399564b6cc101747126ed13d8348e",
};

/// Beta's network bytes: how its node's messages and its snapshots start (`pchMessageStart`, ec a5 b1 04).
const BETA_NETWORK: [u8; 4] = [0xec, 0xa5, 0xb1, 0x04];

/// beta's own stack (v0.5.1): mbdrivechains' node (eCash's betanet branch plus a snapshot entry; github.com/mbdrivechains/bitcoin,
/// its SHA256SUMS) and easynet-3.1's enforcer in its betanet preset. Since v0.6.3 the node is betanet-965000-1: the
/// branch plus Bitcoin Core's own 965,000 entry (Ava Chow's commit, cherry-picked unchanged), in place of
/// betanet-967000-1's 967,000 of ours. Its ports keep off BitWindow's beta node and enforcer, and off the eCash node's
/// own defaults (8532, 8533).
static BETA_STACK: Stack = Stack {
    tag: "betanet-965000-1",
    chain: "beta",
    node: Download {
        url: "https://github.com/mbdrivechains/bitcoin/releases/download/betanet-965000-1/bitcoin-betanet-965000-1-{platform}.tar.gz",
        linux: "ae56ef6e88a4352e02fcc1f7bf6730d96d643cfac18e372637f8ba90317e751e",
        mac: "5a9059c46cd65c73b8b17697a1dbfc4d205f5c176586a1deaf1282e96f5b871c",
    },
    enforcer: ENFORCER_EASYNET_3_1,
    section: "main",
    folder: "",
    txindex: false,
    snapshots: &[
        // Ava Chow's: Bitcoin Core's file for its own 965,000 entry (beta's chain is Bitcoin's up to the fork). As
        // downloaded its sha256 is 89351f71…7dda, with Bitcoin's network bytes.
        Snapshot {
            id: "ava",
            source: "Ava Chow",
            url: "https://achow101.com/files/utxo-snapshots/mainnet-965000-utxos.dat",
            sha256: "5583006dc2f191980b0df734e9f986cfd089e79c13d278597c1b78f88f8a657d",
            size: 9_468_312_119,
            height: 965_000,
            blockhash: "00000000000000000001595977e6000ce56129f5c9b4073e31ccc30b90b97da9",
            network: BETA_NETWORK,
        },
        // Ava Chow's file for Bitcoin Core 31.1's own 935,000 entry. As downloaded its sha256 is e572ddbe…d486, with
        // Bitcoin's network bytes. Until v0.6.3 this was LayerTwo Labs' copy (BitWindow's, for alphanet): the same file
        // with alphanet's bytes, which beta's node never loaded.
        Snapshot {
            id: "ava935",
            source: "Ava Chow",
            url: "https://achow101.com/files/utxo-snapshots/mainnet-935000-utxos.dat",
            sha256: "dd38115648221d796a42685d449b84e7ebf352a57bdda37679cece5f6137d1e0",
            size: 9_387_990_306,
            height: 935_000,
            blockhash: "0000000000000000000147034958af1652b2b91bba607beacc5e72a56f0fb5ee",
            network: BETA_NETWORK,
        },
    ],
    full_gb: 890,
    p2p: 38533,
    rpc: 38532,
    zmq: 38535,
    grpc: 38551,
    erpc: 38552,
    enforcer_args: &["--network-preset=betanet"],
    // The node's own seeds find beta's peers (tested 2026-10-19).
    seeds: &[],
};

/// easynet (reset 4, 2026-10-29): github.com/mbdrivechains/bitcoin, its SHA256SUMS. A new chain
/// from block 0 (network bytes ea5e4e04): a fast start, then eCash mainnet's difficulty rule from block 288. Its
/// enforcer is L2L's current one with easynet's 4 commits, which has no easynet preset: `--fork=ecash`, and it reads the
/// chain from the node (its data goes in `<data-dir>/ecash/testnet4/`). Its network bytes only matter to its wallet,
/// which the app leaves off. Flags are the easynet installer's (contrib/easynet/easynet.sh on the `easynet-4` branch). Until v0.6.8 it was reset 3
/// (easynet-3.2's node, 3.1's enforcer, chain easynet-3), whose data the app leaves where it is. Since v0.6.13 the
/// programs are easynet-4.1's (eCash v1.2.0's node, on Core 32.1, and the ecash-mainnet-3 enforcer) on the same chain,
/// so `chain` stays `easynet-4` and Settings' Update keeps the data. Since v0.7.19 the node is easynet-4.2's (tag
/// 0404337281): the same chain, with eCash's difficulty rule (ASERT) from block 6,624, which an easynet-4.1 node
/// doesn't follow. Since v0.7.22 it's easynet-4.3's: the same chain, with eCash v1.4.0's 4,032-block coinbase maturity
/// from block 6,912, a soft fork (a 4.2 node still follows; spending a block reward needs 4.3). Its enforcer stays
/// easynet-4.1's (4.2's and 4.3's are the same binary).
static EASYNET_STACK: Stack = Stack {
    tag: "easynet-4.3",
    chain: "easynet-4",
    node: Download {
        url: "https://github.com/mbdrivechains/bitcoin/releases/download/easynet-4.3/bitcoin-easynet-4.3-{platform}.tar.gz",
        linux: "0f1143230ae032ec28b1719d2c2694a6ff74b52ac85057dc04ef96f4a64eae5b",
        mac: "0680d7fd9827df0312a2fb81661f937ac4af912ced546a027cd1cfa31dbe5a4b",
    },
    enforcer: ENFORCER_EASYNET_4_1,
    section: "easynet",
    folder: "easynet",
    txindex: true,
    snapshots: &[],
    full_gb: 2,
    p2p: 28533,
    rpc: 28532,
    zmq: 28535,
    grpc: 28551,
    erpc: 28552,
    enforcer_args: &["--fork=ecash"],
    // easynet's public door (freebanktest, relayed to our easynet node): TRACKING.md.
    seeds: &["163.47.9.132:28533"],
};

pub static EASYNET: Network = Network {
    id: "easynet",
    name: "easynet",
    l1: "easynet",
    block_wait: "usually 10 to 40 minutes",
    six_blocks_wait: "usually 1 to 4 hours",
    block_minutes: (10, 40),
    ready: true,
    freebank_on: true,
    closed: None,
    line: Line::V02ThenV1,
    asset: "freebank-easynet",
    net_folder: Some("easynet"),
    datadir: easynet_datadir,
    rpc_port: 28454,
    p2p_port: 28455,
    pin_height: 0,
    // easynet-4's genesis (reset 4). Reset 3's was 00000001a4105dc3…9490: a FreeBank folder made on that chain moves
    // aside at its next start (node/restart.rs).
    pin_hash: "000000018a449eb24e2c55744a19ad02db5928fa89296f87cbb2059784b2b211",
    // easynet-4's genesis time (2026-10-29 05:11:59 UTC); the old chain's FreeBank blocks are all older.
    restarted: Some(1_793_250_719),
    // The fresh FreeBank chain of v1.2.3 (easynet only), on the same eCash chain: the consensus rules of 20 November
    // (magic fb4bea09, genesis a831f32f…, deposits from L1 2,935). Easynet's test builds ran it from 19 November, and
    // fb4bea08 briefly before it. v1.2.2's chain was fb4bea07, v1.2.0's fb4bea06, v1.1.0's fb4bea05.
    fb_magic: Some([0xfb, 0x4b, 0xea, 0x09]),
    min_tag: Some("v1.2.3"),
    // Block 1 of the v1.2.3 chain (1087a86f…, 2026-11-20 07:45 UTC); the v1.2.2 chain stopped before it.
    fb_since: Some(1_795_160_756),
    l1_chain: "",
    l1_names: &["easynet"],
    l1_kind: L1Kind::Test,
    replay_locktime: 499_999_998,
    // FreeBank's own explorer on easynet (the explorer session's, 2026-10-21); easy.ecxfreebank.com shows easynet's
    // eCash chain, not its FreeBank.
    explorer: Some("https://fbeasy.ecxfreebank.com"),
    seed_tag: "ecxfreebank.com",
    faucet: Some("https://faucet.ecxfreebank.com/faucet"),
    rest: "127.0.0.1:28532",
    enforcer: "127.0.0.1:28551",
    stack: Some(&EASYNET_STACK),
};

/// FreeBank mainnet: v1.x, data in its own `mainnet` folder, the same ports as beta. Not offered until
/// the fork; its pin and stack follow when eCash mainnet and its enforcer are out.
pub static MAINNET: Network = Network {
    id: "mainnet",
    name: "Mainnet",
    l1: "eCash",
    block_wait: "about ten minutes",
    six_blocks_wait: "about an hour",
    block_minutes: (10, 10),
    // v0.7.5: offered, with only the eCash wallet working while FreeBank isn't open on eCash's mainnet.
    ready: true,
    freebank_on: false,
    closed: None,
    line: Line::V1,
    asset: "freebank",
    net_folder: Some("mainnet"),
    datadir: mainnet_datadir,
    rpc_port: 8454,
    p2p_port: 8455,
    // eCash mainnet's block the FreeBank seed pins (freebankd 11-09, FB-14): the node has no built-in pin and refuses to
    // start without one, and the app checks an eCash node it's given against it.
    pin_height: 973_728,
    pin_hash: "0000000000000001441a6a4ae49d679d4a30581db3e3eaeeb2fba5da6dc146ed",
    restarted: None,
    fb_magic: None,
    min_tag: None,
    fb_since: None,
    l1_chain: "main",
    l1_names: &["main"],
    l1_kind: L1Kind::Main,
    replay_locktime: 499_999_998,
    explorer: None,
    seed_tag: "ecxfreebank.com",
    faucet: None,
    rest: "127.0.0.1:18302",
    enforcer: "127.0.0.1:50051",
    stack: None,
};

pub static ALL: &[&Network] = &[&BETA, &EASYNET, &MAINNET];

static CURRENT: OnceLock<&'static Network> = OnceLock::new();

/// The network this run of the app is on. Beta until `set` says otherwise (and in tests).
pub fn current() -> &'static Network {
    CURRENT.get().copied().unwrap_or(&BETA)
}

pub fn by_id(id: &str) -> Option<&'static Network> {
    ALL.iter().copied().find(|n| n.id == id)
}

/// Set the network once, at launch.
pub fn set(n: &'static Network) {
    let _ = CURRENT.set(n);
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Choice {
    network: String,
}

/// The network chosen for this computer: FREEBANK_NETWORK, else `network.json` in the app's top folder, else the
/// default. One that isn't ready (mainnet before the fork) or unknown counts as the default.
pub fn chosen(top: &Path) -> &'static Network {
    let word = std::env::var("FREEBANK_NETWORK").ok().filter(|w| !w.is_empty()).or_else(|| {
        std::fs::read(top.join("network.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Choice>(&b).ok())
            .map(|c| c.network)
    });
    word.as_deref().and_then(by_id).filter(|n| n.ready).unwrap_or_else(|| default_for(top))
}

/// With nothing chosen: beta where the app has run on beta (its settings are in the top folder; it says beta has closed
/// and offers easynet), else easynet, where a newcomer starts from v0.6.2: FreeBank sets it all up in minutes, and the
/// faucet gives test coins (in place of beta's demo).
fn default_for(top: &Path) -> &'static Network {
    if present(top, &BETA) {
        &BETA
    } else {
        &EASYNET
    }
}

/// The app folder of network `n`: the top folder for beta, `networks/<id>` inside it for the others.
pub fn app_dir(top: &Path, n: &Network) -> PathBuf {
    if n.id == BETA.id {
        top.to_path_buf()
    } else {
        top.join("networks").join(n.id)
    }
}

/// Network `n` has its data on this computer: its app folder holds its settings (an empty folder doesn't count).
pub fn present(top: &Path, n: &Network) -> bool {
    app_dir(top, n).join("settings.json").is_file()
}

/// The data folders of the other networks on this computer, from their settings (their default when they name none):
/// (name, folder). For the folder checks: one network's data folder must never hold another's.
pub fn other_datadirs(top: &Path, here: &Network) -> Vec<(&'static str, PathBuf)> {
    ALL.iter()
        .filter(|n| n.id != here.id && present(top, n))
        .map(|n| {
            let d = std::fs::read(app_dir(top, n).join("settings.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| v["datadir"].as_str().map(PathBuf::from))
                .unwrap_or_else(|| (n.datadir)());
            (n.name, d)
        })
        .collect()
}

/// One folder is the other, or holds it (compared as written and, where they exist, with links resolved).
pub fn nested(a: &Path, b: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let (ra, rb) = (real(a), real(b));
    a.starts_with(b) || b.starts_with(a) || ra.starts_with(&rb) || rb.starts_with(&ra)
}

/// The network an app folder belongs to (the phone link's background part is started with one).
pub fn of_app_dir(dir: &Path) -> &'static Network {
    let parent = dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str());
    match (parent, dir.file_name().and_then(|n| n.to_str())) {
        (Some("networks"), Some(id)) => by_id(id).unwrap_or(&BETA),
        _ => &BETA,
    }
}

/// Record the choice for the next launch.
pub fn choose(top: &Path, n: &Network) -> Result<(), String> {
    if !n.ready {
        return Err(format!("FreeBank doesn't run on {} yet.", n.name));
    }
    if let Some(when) = n.closed {
        return Err(format!("FreeBank's {} closed on {when}.", n.name.to_lowercase()));
    }
    std::fs::create_dir_all(top).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec_pretty(&Choice { network: n.id.into() }).map_err(|e| e.to_string())?;
    std::fs::write(top.join("network.json"), json).map_err(|e| e.to_string())
}

/// freebankd's data-folder arguments for the folder its files are in (the app's data folder setting). On beta that
/// folder is the -datadir. On a network with its own folder, the -datadir is the folder above it, and the config is
/// read from the folder itself, so freebank.conf sits with the rest of that network's files.
pub fn datadir_args(n: &Network, datadir: &Path) -> Vec<String> {
    match (n.net_folder, datadir.parent()) {
        (Some(f), Some(top)) if datadir.file_name().and_then(|x| x.to_str()) == Some(f) => vec![
            format!("-datadir={}", top.display()),
            format!("-conf={}", datadir.join("freebank.conf").display()),
        ],
        _ => vec![format!("-datadir={}", datadir.display())],
    }
}

/// A data folder someone chose for network `n`: on a network with its own folder, that folder inside it, unless the
/// choice already is one (freebankd always keeps that network's files in a folder of that name).
pub fn fit_datadir(n: &Network, chosen: &Path) -> PathBuf {
    match n.net_folder {
        Some(f) if chosen.file_name().and_then(|x| x.to_str()) != Some(f) => chosen.join(f),
        _ => chosen.to_path_buf(),
    }
}

/// The archive of FreeBank release `tag` for this network and platform triplet, or None for a tag of another line.
pub fn asset_name(n: &Network, tag: &str, triplet: &str) -> Option<String> {
    order(n, tag)?;
    Some(format!("{}-{}-{}.tar.gz", n.asset, tag.trim_start_matches('v'), triplet))
}

/// A release tag's place in this network's line, for "which is newer": (major, minor, patch). None for another line's.
pub fn order(n: &Network, tag: &str) -> Option<(u32, u32, u32)> {
    let mut parts = tag.strip_prefix('v')?.split('.');
    let v: Vec<u32> = (0..3).map(|_| parts.next()?.parse().ok()).collect::<Option<_>>()?;
    if parts.next().is_some() {
        return None;
    }
    let ok = match n.line {
        Line::V02 => v[0] == 0 && v[1] == 2,
        // v1.0.0 (mainnet's dormant release) came before the deposit fix.
        Line::V02ThenV1 => (v[0] == 0 && v[1] == 2) || (v[0] == 1 && (v[1], v[2]) >= (0, 1)),
        Line::V1 => v[0] == 1,
    };
    ok.then_some((v[0], v[1], v[2]))
}

/// Is `tag` older than the oldest release this network's chain runs on (`min_tag`)? A tag outside its line counts as
/// older.
pub fn below_min(n: &Network, tag: &str) -> bool {
    below_min_in(n, chain(n).as_ref(), tag)
}

fn below_min_in(n: &Network, c: Option<&Chain>, tag: &str) -> bool {
    min_tag_in(n, c).is_some_and(|m| order(n, tag) < order(n, &m))
}

/// The refusal to start a release older than `min_tag`: what to do about it.
pub fn too_old(n: &Network, tag: &str) -> String {
    too_old_in(n, chain(n).as_ref(), tag)
}

fn too_old_in(n: &Network, c: Option<&Chain>, tag: &str) -> String {
    format!(
        "FreeBank on {} started a new chain on {}, and your FreeBank node is {}. Update the FreeBank node: the new one starts by itself, and \
         the old chain's data moves aside. Your wallets keep their keys and addresses, but coins and payments on the old \
         chain don't carry over.",
        n.name,
        min_tag_in(n, c).as_deref().unwrap_or("a newer release"),
        tag
    )
}

/// The release the network's chain needs when `installed` is older than it (v0.7.10: the update alert says the node
/// was left on the old chain). None when the installed release runs the chain, or the network has no minimum.
pub fn needs(n: &Network, installed: &str) -> Option<String> {
    needs_in(n, chain(n).as_ref(), installed)
}

fn needs_in(n: &Network, c: Option<&Chain>, installed: &str) -> Option<String> {
    below_min_in(n, c, installed).then(|| min_tag_in(n, c)).flatten()
}

/// The oldest node release this network's chain runs on: the chain read from its newest release, else the built-in.
fn min_tag_in(n: &Network, c: Option<&Chain>) -> Option<String> {
    c.map(|c| c.min_tag.clone()).or(n.min_tag.map(String::from))
}

/// FreeBank's network bytes on this network's chain: the chain read from its newest release, else the built-in.
pub fn fb_magic(n: &Network) -> Option<[u8; 4]> {
    chain(n).map(|c| c.magic).or(n.fb_magic)
}

/// Easynet's FreeBank chain as its newest release names it (v0.7.8). Easynet runs FreeBank's latest code and starts a
/// fresh chain when it needs to; each easynet release from 22 November on carries `CHAIN_FILE`, listed in its signed
/// SHA256SUMS. The app reads it from the newest release once the signature checks out, so a fresh chain needs a node
/// release and no app release: the built-in `fb_magic` and `min_tag` are only the floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// All four of FreeBank's network bytes, as each record in its block files starts.
    pub magic: [u8; 4],
    /// The genesis block's hash, as `getblockhash 0` shows it.
    pub genesis: String,
    /// The oldest node release that runs this chain.
    pub min_tag: String,
}

/// The release file naming easynet's chain: four `key=value` lines (network, magic, genesis, min_tag, in that order,
/// LF), listed in the signed SHA256SUMS. A live contract like the archives' names: never renamed.
pub const CHAIN_FILE: &str = "EASYNET_CHAIN";

/// The chain read from a release, when it is newer than the built-in one.
static CHAIN: std::sync::RwLock<Option<Chain>> = std::sync::RwLock::new(None);

/// Set at launch when no kept chain checks out (none kept, or one that doesn't check out), until a release is read:
/// meanwhile FreeBank's chain data is never moved aside for its network bytes (node/restart.rs), since the built-in
/// ones may be older than the node's.
static CHAIN_DOUBT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// No kept chain checks out (`CHAIN_DOUBT`).
pub fn doubt_chain(n: &Network) {
    if reads_chain_file(n) {
        CHAIN_DOUBT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A release was read: its chain taken or kept out, or it names none (`CHAIN_DOUBT`).
pub fn clear_chain_doubt() {
    CHAIN_DOUBT.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// A chain file never names a chain newer than the release carrying it (freebankd's rel.sh makes sure of it too).
pub fn carried_by(n: &Network, c: &Chain, tag: &str) -> Result<(), String> {
    if order(n, &c.min_tag) > order(n, tag) {
        return Err(format!(
            "FreeBank {}'s {} names a chain from {}, a later release than itself, so it wasn't taken.",
            tag, CHAIN_FILE, c.min_tag
        ));
    }
    Ok(())
}

/// Is the chain in doubt (`CHAIN_DOUBT`)?
pub fn chain_in_doubt(n: &Network) -> bool {
    reads_chain_file(n) && CHAIN_DOUBT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Does this network take its chain from its releases? Easynet only, the network that restarts on fresh chains; never
/// mainnet, whose chain is the built-in one.
pub fn reads_chain_file(n: &Network) -> bool {
    n.id == EASYNET.id
}

/// The chain read from a release for this network, if any (none: the built-in one).
pub fn chain(n: &Network) -> Option<Chain> {
    if !reads_chain_file(n) {
        return None;
    }
    CHAIN.read().ok()?.clone()
}

/// FreeBank's other chains, which a chain file never names however it is signed: (name, network bytes, genesis), from
/// freebankd's chainparams. A data folder holding one of them is never moved aside for easynet (node/restart.rs).
pub const OTHER_CHAINS: &[(&str, [u8; 4], &str)] = &[
    ("beta", [0xfb, 0x4b, 0x18, 0x45], "359d17fc7cc60653fb72bbec271efab88af16ba9f15a55b060fe632c7de5e978"),
    ("mainnet", [0xfb, 0x4b, 0xec, 0x58], "6e5a41bcc2793325e79d952de3766989f70181294e32f19b10d4968b74d919fc"),
    ("regtest", [0xfb, 0x4b, 0x18, 0x47], "7e666f858e27e4d079ac93ac2cbee743a6cd96ec021bcafe0eb63768734a67b3"),
];

/// Which of FreeBank's other chains these network bytes are, if any.
pub fn other_chain(magic: [u8; 4]) -> Option<&'static str> {
    OTHER_CHAINS.iter().find(|c| c.1 == magic).map(|c| c.0)
}

/// `CHAIN_FILE`'s text, strictly: its four lines in order, this network's name, the bytes and the genesis in hex (none
/// of FreeBank's other chains), and an oldest release of this network's line. Err says what's wrong.
pub fn parse_chain(n: &Network, text: &str) -> Result<Chain, String> {
    let bad = |why: &str| format!("The release's {} isn't one the app can read ({}), so it wasn't taken.", CHAIN_FILE, why);
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = body.split('\n').collect();
    let &[network, magic, genesis, min_tag] = lines.as_slice() else {
        return Err(bad("not four lines"));
    };
    let value = |line: &str, key: &str| {
        line.strip_prefix(key).and_then(|v| v.strip_prefix('=')).map(str::to_string).ok_or_else(|| bad(&format!("no {key}")))
    };
    let hex_of = |v: String, len: usize, key: &str| {
        (v.len() == len && v.bytes().all(|b| b.is_ascii_hexdigit())).then(|| v.to_lowercase()).ok_or_else(|| bad(key))
    };
    let network = value(network, "network")?;
    if network != n.id {
        return Err(bad(&format!("it names {network}, not {}", n.id)));
    }
    let magic: [u8; 4] = hex::decode(hex_of(value(magic, "magic")?, 8, "magic")?)
        .ok()
        .and_then(|m| m.try_into().ok())
        .ok_or_else(|| bad("magic"))?;
    let genesis = hex_of(value(genesis, "genesis")?, 64, "genesis")?;
    if let Some(other) = OTHER_CHAINS.iter().find(|c| c.1 == magic || c.2 == genesis) {
        return Err(bad(&format!("it names FreeBank's {} chain", other.0)));
    }
    let min_tag = value(min_tag, "min_tag")?;
    order(n, &min_tag).ok_or_else(|| bad(&format!("{min_tag} isn't one of {}'s releases", n.name)))?;
    Ok(Chain { magic, genesis, min_tag })
}

/// Should `new` replace the chain in use (`now`; None: the built-in one)? A chain only moves forward: its oldest release
/// must be newer than the one in use. The same oldest release with the same bytes changes nothing; with other bytes
/// it's refused, as is an older one (a stale or replayed release) silently.
fn moves_forward(n: &Network, now: Option<&Chain>, new: &Chain) -> Result<bool, String> {
    let had = min_tag_in(n, now);
    let (was, is) = (had.as_deref().and_then(|t| order(n, t)), order(n, &new.min_tag));
    if is > was {
        return Ok(true);
    }
    let magic = now.map(|c| c.magic).or(n.fb_magic);
    if is == was && magic.is_some_and(|m| m != new.magic) {
        return Err(format!(
            "The release names {}'s chain on {} with other network bytes ({} rather than {}), so it wasn't taken.",
            n.name,
            new.min_tag,
            hex::encode(new.magic),
            hex::encode(magic.unwrap_or_default())
        ));
    }
    Ok(false)
}

/// Take `new` as this network's chain if it moves forward (`moves_forward`). Ok(true) when it was taken.
pub fn take_chain(n: &Network, new: Chain) -> Result<bool, String> {
    if !reads_chain_file(n) {
        return Ok(false);
    }
    let mut c = CHAIN.write().map_err(|_| "The chain record is unavailable.".to_string())?;
    let forward = moves_forward(n, c.as_ref(), &new)?;
    if forward {
        *c = Some(new);
    }
    clear_chain_doubt();
    Ok(forward)
}

/// What the screens need to know of the network (`network_info`).
#[derive(Debug, Serialize)]
pub struct Info {
    pub id: &'static str,
    pub name: &'static str,
    pub l1: &'static str,
    /// How long a payment waits for its FreeBank block, in words.
    pub block_wait: &'static str,
    /// How long 6 FreeBank blocks take, in words (a deposit's wait from node v1.2.11).
    pub six_blocks_wait: &'static str,
    /// Minutes a FreeBank block takes, least to most: `[10, 40]` on easynet, `[10, 10]` where it is about ten.
    pub block_minutes: (u32, u32),
    pub explorer: Option<&'static str>,
    /// The network has a faucet (`faucet_ask`).
    pub faucet: bool,
    /// The app can install this network's eCash node and enforcer itself.
    pub stack: bool,
    /// FreeBank's own chain runs here; false: the eCash wallet only (v0.7.5).
    pub freebank_on: bool,
    /// This network has closed, since when (in words): the screens say so and offer easynet.
    pub closed: Option<&'static str>,
    /// Every network, for the switch: (id, name, offered). A closed one only while the app is on it, not offered.
    pub all: Vec<(&'static str, &'static str, bool)>,
    /// The networks where FreeBank isn't open, only the eCash wallet (v0.7.5): the switch says so.
    pub ecash_only: Vec<&'static str>,
    /// FreeBank's chain here moves to new ones, named by its releases (`reads_chain_file`: easynet). v0.7.33: a node
    /// that hears nothing says a new chain's update would show in the app.
    pub new_chains: bool,
}

pub fn info() -> Info {
    info_for(current())
}

fn info_for(n: &'static Network) -> Info {
    Info {
        id: n.id,
        name: n.name,
        l1: n.l1,
        block_wait: n.block_wait,
        six_blocks_wait: n.six_blocks_wait,
        block_minutes: n.block_minutes,
        explorer: n.explorer,
        faucet: n.faucet.is_some(),
        stack: n.stack.is_some(),
        freebank_on: n.freebank_on,
        closed: n.closed,
        all: ALL.iter().filter(|x| x.closed.is_none() || x.id == n.id).map(|x| (x.id, x.name, x.ready && x.closed.is_none())).collect(),
        ecash_only: ALL.iter().filter(|x| !x.freebank_on).map(|x| x.id).collect(),
        new_chains: reads_chain_file(n),
    }
}

#[tauri::command]
pub fn network_info() -> Info {
    info()
}

/// Switch to network `id`: recorded for the next launch, then the app restarts on it. The node of the network left
/// behind stops as the app closes, unless "Keep running" keeps it (it has ports of its own, except mainnet's and beta's).
#[tauri::command]
pub async fn network_switch(app: tauri::AppHandle, mgr: tauri::State<'_, std::sync::Arc<crate::node::NodeManager>>, id: String) -> Result<(), String> {
    let n = by_id(&id).ok_or_else(|| format!("FreeBank doesn't know the network \"{}\".", id))?;
    if n.id == current().id {
        return Ok(());
    }
    mgr.still_here()?;
    // Not in the middle of work a restart would cut short (review finding 6).
    if let Some(why) = busy_with(&mgr) {
        return Err(format!("{} Then switch.", why));
    }
    let _busy = mgr.busy("Switching network…")?;
    let top = top_of(&mgr.app_dir);
    choose(&top, n)?;
    crate::activity::note(&format!("network: switching to {}", n.id));
    // A restart skips the app's exit: this network's node and stack stop here first, as when the app closes (unless
    // "Keep running" keeps them).
    crate::node::background::at_exit(&mgr).await;
    crate::stack::at_exit(&mgr).await;
    crate::front::mark(&top);
    app.restart();
}

/// Work under way that a switch (a restart) or Obliterate would cut short, in words; None when there is none.
pub fn busy_with(mgr: &crate::node::NodeManager) -> Option<&'static str> {
    if mgr.install.lock().unwrap().running {
        Some("FreeBank is being installed. Let it finish, or cancel it, first.")
    } else if mgr.update.lock().unwrap().running {
        Some("FreeBank is being updated. Let it finish first.")
    } else if mgr.app_updating.load(std::sync::atomic::Ordering::SeqCst) {
        Some("The FreeBank app is updating itself. Let it finish first.")
    } else if crate::stack::installing() {
        Some("The eCash node is being installed. Let it finish, or stop and delete it (Settings, Network), first.")
    } else if crate::recovery::job::progress().running {
        Some("FreeBank is working on your wallet (its passphrase, words or a restore). Let it finish first.")
    } else {
        None
    }
}

/// The app's top folder, from a network's app folder.
pub fn top_of(dir: &Path) -> PathBuf {
    let n = of_app_dir(dir);
    if n.id == BETA.id {
        dir.to_path_buf()
    } else {
        dir.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| dir.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders() {
        let top = Path::new("/a/app");
        assert_eq!(app_dir(top, &BETA), top);
        assert_eq!(app_dir(top, &EASYNET), Path::new("/a/app/networks/easynet"));
        assert_eq!(of_app_dir(top).id, "beta");
        assert_eq!(of_app_dir(&app_dir(top, &EASYNET)).id, "easynet");
        assert_eq!(of_app_dir(Path::new("/a/networks")).id, "beta");
        assert_eq!(top_of(&app_dir(top, &EASYNET)), top);
        assert_eq!(top_of(top), top);
    }

    #[test]
    fn each_chain_takes_its_own_replay_stamp() {
        // IsFinalTx: LOCKTIME_THRESHOLD - 1 on eCash's betanet branch, - 2 on its master and on easynet-3.1 and 3.2.
        assert_eq!(BETA.replay_locktime, 499_999_999);
        assert_eq!(EASYNET.replay_locktime, 499_999_998);
        assert_eq!(MAINNET.replay_locktime, 499_999_998);
    }

    #[test]
    fn the_choice_is_read_and_kept() {
        let d = std::env::temp_dir().join(format!("fbnet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(chosen(&d).id, "easynet", "a newcomer starts on easynet (v0.6.2)");
        assert!(choose(&d, &BETA).unwrap_err().contains("closed"), "beta closed on 26 October 2026 (v0.6.8)");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("network.json"), r#"{"network":"beta"}"#).unwrap();
        assert_eq!(chosen(&d).id, "beta", "an app on beta opens there and says it has closed");
        choose(&d, &EASYNET).unwrap();
        assert_eq!(chosen(&d).id, "easynet");
        // v0.7.5: mainnet is offered, with only the eCash wallet working until FreeBank opens there.
        choose(&d, &MAINNET).unwrap();
        assert_eq!(chosen(&d).id, "mainnet");
        assert!(!chosen(&d).freebank_on, "FreeBank isn't open on eCash's mainnet yet");
        choose(&d, &EASYNET).unwrap();
        std::fs::write(d.join("network.json"), r#"{"network":"nowhere"}"#).unwrap();
        assert_eq!(chosen(&d).id, "easynet");
        // Someone who has run the app on beta stays there, with nothing chosen, as before v0.6.2.
        std::fs::remove_file(d.join("network.json")).unwrap();
        std::fs::write(d.join("settings.json"), "{}").unwrap();
        assert_eq!(chosen(&d).id, "beta");
        std::fs::write(d.join("network.json"), r#"{"network":"nowhere"}"#).unwrap();
        assert_eq!(chosen(&d).id, "beta");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn beta_has_closed() {
        let on_beta = info_for(&BETA);
        assert_eq!(on_beta.closed, Some("26 October 2026"));
        assert_eq!(on_beta.all, vec![("beta", "Beta", false), ("easynet", "easynet", true), ("mainnet", "Mainnet", true)]);
        let on_easynet = info_for(&EASYNET);
        assert_eq!(on_easynet.closed, None);
        assert!(on_easynet.all.iter().all(|(id, ..)| *id != "beta"), "the switch no longer offers beta");
    }

    #[test]
    fn data_folders() {
        assert_eq!(datadir_args(&BETA, Path::new("/h/.freebank")), vec!["-datadir=/h/.freebank".to_string()]);
        assert_eq!(
            datadir_args(&EASYNET, Path::new("/h/.freebank-easynet/easynet")),
            vec!["-datadir=/h/.freebank-easynet".to_string(), "-conf=/h/.freebank-easynet/easynet/freebank.conf".to_string()]
        );
        assert_eq!(fit_datadir(&EASYNET, Path::new("/big/fb")), Path::new("/big/fb/easynet"));
        assert_eq!(fit_datadir(&EASYNET, Path::new("/big/fb/easynet")), Path::new("/big/fb/easynet"));
        assert_eq!(fit_datadir(&BETA, Path::new("/big/fb")), Path::new("/big/fb"));
        let e = (EASYNET.datadir)();
        assert_eq!(e.file_name().unwrap(), "easynet");
        assert_ne!(e.parent(), Some((BETA.datadir)().as_path()), "easynet's data isn't inside beta's folder");
        assert!(!e.starts_with((BETA.datadir)()));
    }

    #[test]
    fn releases() {
        assert_eq!(asset_name(&BETA, "v0.2.29", "x86_64-linux-gnu").as_deref(), Some("freebank-0.2.29-x86_64-linux-gnu.tar.gz"));
        assert_eq!(
            asset_name(&EASYNET, "v0.2.29", "arm64-apple-darwin").as_deref(),
            Some("freebank-easynet-0.2.29-arm64-apple-darwin.tar.gz")
        );
        assert_eq!(asset_name(&BETA, "v1.0.0", "x86_64-linux-gnu"), None, "beta never takes mainnet's line");
        assert_eq!(asset_name(&MAINNET, "v1.0.0", "x86_64-linux-gnu").as_deref(), Some("freebank-1.0.0-x86_64-linux-gnu.tar.gz"));
        assert_eq!(asset_name(&MAINNET, "v0.2.29", "x86_64-linux-gnu"), None);
        assert!(order(&BETA, "v0.2.29") > order(&BETA, "v0.2.9"));
        assert_eq!(order(&BETA, "v0.3.5"), None, "the retired Rust line");
        assert_eq!(order(&BETA, "v0.2.7.1"), None);
        assert!(order(&MAINNET, "v1.0.10") > order(&MAINNET, "v1.0.9"));
        assert!(order(&EASYNET, "v1.0.1") > order(&EASYNET, "v0.2.29"), "easynet moves on to v1.x (v0.6.10)");
        assert_eq!(order(&EASYNET, "v1.0.0"), None, "before the deposit fix");
        assert_eq!(
            asset_name(&EASYNET, "v1.0.1", "x86_64-linux-gnu").as_deref(),
            Some("freebank-easynet-1.0.1-x86_64-linux-gnu.tar.gz")
        );
    }

    #[test]
    fn easynets_new_chain_needs_v1_2_3() {
        assert!(below_min(&EASYNET, "v1.0.2") && below_min(&EASYNET, "v0.2.29") && below_min(&EASYNET, "v1.2.0"));
        assert!(below_min(&EASYNET, "v1.2.1") && below_min(&EASYNET, "v1.2.2"));
        assert!(!below_min(&EASYNET, "v1.2.3") && !below_min(&EASYNET, "v1.2.10") && !below_min(&EASYNET, "v1.3.0"));
        assert!(below_min(&EASYNET, "v0.3.5"), "outside the line counts as older");
        assert!(!below_min(&BETA, "v0.2.16") && !below_min(&MAINNET, "v1.0.0"), "no oldest release there");
        let said = too_old(&EASYNET, "v1.2.2");
        assert!(said.starts_with("FreeBank on easynet started a new chain on v1.2.3, and your FreeBank node is v1.2.2."), "{said}");
        assert_eq!(EASYNET.fb_magic, Some([0xfb, 0x4b, 0xea, 0x09]));
    }

    /// freebankd's EASYNET_CHAIN for v1.2.3, exactly (rel.sh 0a43bfa).
    const V123_CHAIN: &str = "network=easynet\nmagic=fb4bea09\n\
        genesis=a831f32fb91fbbe3307dbefe1d78db89b91e6ca8335cb0d6859d2683d06ad29c\nmin_tag=v1.2.3\n";

    fn ch(magic: u8, min_tag: &str) -> Chain {
        Chain { magic: [0xfb, 0x4b, 0xea, magic], genesis: "ab".repeat(32), min_tag: min_tag.into() }
    }

    #[test]
    fn easynets_chain_file_reads_strictly() {
        let c = parse_chain(&EASYNET, V123_CHAIN).unwrap();
        assert_eq!(c, Chain {
            magic: [0xfb, 0x4b, 0xea, 0x09],
            genesis: "a831f32fb91fbbe3307dbefe1d78db89b91e6ca8335cb0d6859d2683d06ad29c".into(),
            min_tag: "v1.2.3".into()
        });
        assert_eq!(parse_chain(&EASYNET, V123_CHAIN.trim_end()).unwrap(), c, "the last LF may be missing");
        assert_eq!(parse_chain(&EASYNET, &V123_CHAIN.replace("fb4bea09", "FB4BEA09")).unwrap(), c, "hex in capitals");
        let refused = |text: &str, why: &str| {
            let e = parse_chain(&EASYNET, text).unwrap_err();
            assert!(e.contains(why), "{text:?}: {e}");
        };
        refused(&V123_CHAIN.replace('\n', "\r\n"), "not easynet");
        refused(&format!("{V123_CHAIN}extra=1\n"), "four lines");
        refused(&format!("{V123_CHAIN}\n"), "four lines");
        refused(&V123_CHAIN.replace("network=easynet\nmagic=fb4bea09", "magic=fb4bea09\nnetwork=easynet"), "no network");
        refused(&V123_CHAIN.replace("network=easynet", "network=mainnet"), "names mainnet");
        refused(&V123_CHAIN.replace("magic=fb4bea09", "magic=fb4bea0"), "magic");
        refused(&V123_CHAIN.replace("magic=fb4bea09", "magic=fb4bea0z"), "magic");
        refused(&V123_CHAIN.replace("genesis=a8", "genesis=a"), "genesis");
        refused(&V123_CHAIN.replace("v1.2.3", "v0.3.5"), "releases");
        refused(&V123_CHAIN.replace("v1.2.3", "1.2.3"), "release");
        // Signed or not, never another FreeBank chain's bytes or genesis.
        refused(&V123_CHAIN.replace("fb4bea09", "fb4bec58"), "FreeBank's mainnet chain");
        refused(&V123_CHAIN.replace("fb4bea09", "fb4b1845"), "FreeBank's beta chain");
        refused(
            &V123_CHAIN.replace(
                "a831f32fb91fbbe3307dbefe1d78db89b91e6ca8335cb0d6859d2683d06ad29c",
                "6e5a41bcc2793325e79d952de3766989f70181294e32f19b10d4968b74d919fc",
            ),
            "FreeBank's mainnet chain",
        );
        assert_eq!(other_chain([0xfb, 0x4b, 0xec, 0x58]), Some("mainnet"));
        assert_eq!(other_chain([0xfb, 0x4b, 0xea, 0x09]), None);
    }

    #[test]
    fn a_chain_file_names_no_later_release_than_its_own() {
        assert!(carried_by(&EASYNET, &ch(0x0a, "v1.2.4"), "v1.2.4").is_ok());
        assert!(carried_by(&EASYNET, &ch(0x0a, "v1.2.4"), "v1.2.5").is_ok());
        assert!(carried_by(&EASYNET, &ch(0x0a, "v1.2.4"), "v1.2.3").unwrap_err().contains("a later release than itself"));
        assert!(carried_by(&EASYNET, &ch(0x0a, "v1.2.4"), "not-a-tag").is_err());
    }

    #[test]
    fn a_chain_only_moves_forward() {
        // From the built-in (v1.2.3, fb4bea09).
        assert_eq!(moves_forward(&EASYNET, None, &ch(0x09, "v1.2.3")), Ok(false), "the same chain");
        assert_eq!(moves_forward(&EASYNET, None, &ch(0x0a, "v1.2.4")), Ok(true), "a fresh chain");
        assert_eq!(moves_forward(&EASYNET, None, &ch(0x07, "v1.2.2")), Ok(false), "an older one, quietly kept out");
        assert!(moves_forward(&EASYNET, None, &ch(0x0a, "v1.2.3")).unwrap_err().contains("other network bytes"));
        // From one read before (v1.2.4, fb4bea0a): a stale or replayed release never takes it back.
        let now = ch(0x0a, "v1.2.4");
        assert_eq!(moves_forward(&EASYNET, Some(&now), &ch(0x09, "v1.2.3")), Ok(false));
        assert_eq!(moves_forward(&EASYNET, Some(&now), &ch(0x0a, "v1.2.4")), Ok(false));
        assert_eq!(moves_forward(&EASYNET, Some(&now), &ch(0x0b, "v1.3.0")), Ok(true));
        // What follows from it: v1.2.3 is too old, and says which release the chain needs.
        assert!(below_min_in(&EASYNET, Some(&now), "v1.2.3") && !below_min_in(&EASYNET, Some(&now), "v1.2.4"));
        // The update alert's words (v0.7.10): v1.2.3 is left behind and needs v1.2.4; v1.2.4 and later aren't.
        assert_eq!(needs_in(&EASYNET, Some(&now), "v1.2.3").as_deref(), Some("v1.2.4"));
        assert_eq!((needs_in(&EASYNET, Some(&now), "v1.2.4"), needs_in(&EASYNET, Some(&now), "v1.2.8")), (None, None));
        assert_eq!(needs_in(&MAINNET, None, "v1.2.3"), None);
        let said = too_old_in(&EASYNET, Some(&now), "v1.2.3");
        assert!(said.starts_with("FreeBank on easynet started a new chain on v1.2.4, and your FreeBank node is v1.2.3."), "{said}");
        // Only easynet reads chain files: elsewhere nothing is taken, and the built-in stays.
        assert!(reads_chain_file(&EASYNET) && !reads_chain_file(&MAINNET) && !reads_chain_file(&BETA));
        assert_eq!(take_chain(&MAINNET, ch(0x0a, "v1.2.4")), Ok(false));
        assert_eq!((chain(&MAINNET), fb_magic(&MAINNET), min_tag_in(&MAINNET, chain(&MAINNET).as_ref())), (None, None, None));
    }

    #[test]
    fn stacks_keep_off_bitwindows_ports() {
        for n in [&BETA, &EASYNET] {
            let s = n.stack.unwrap();
            for p in [s.grpc, s.erpc, s.rpc, s.p2p, s.p2p + 1, s.zmq] {
                // BitWindow's beta node and enforcer, FreeBank's own ports, the eCash node's defaults.
                assert!(![50051, 8122, 18301, 18302, 18303, 8454, 8455, 8532, 8533, 8534].contains(&p), "{} {p}", n.id);
            }
        }
        let s = EASYNET.stack.unwrap();
        assert_eq!(EASYNET.enforcer, format!("127.0.0.1:{}", s.grpc));
        assert_eq!(EASYNET.rest, format!("127.0.0.1:{}", s.rpc));
        // On beta, an eCash stack already running is still looked for where BitWindow's listens.
        assert_eq!(BETA.rest, "127.0.0.1:18302");
        assert_eq!(BETA.enforcer, "127.0.0.1:50051");
        // The two stacks never share a port, so both may run at once.
        let (b, e) = (BETA.stack.unwrap(), EASYNET.stack.unwrap());
        let ports = |s: &Stack| vec![s.p2p, s.p2p + 1, s.rpc, s.zmq, s.grpc, s.erpc];
        assert!(ports(b).iter().all(|p| !ports(e).contains(p)));
    }

    #[test]
    fn betas_snapshots() {
        let s = BETA.stack.unwrap();
        assert_eq!(s.snapshots.iter().map(|x| x.id).collect::<Vec<_>>(), ["ava", "ava935"], "Ava Chow's 965,000, then her 935,000");
        for x in s.snapshots {
            assert_eq!(x.sha256.len(), 64);
            assert_eq!(x.blockhash.len(), 64);
            assert!(x.height < BETA.pin_height, "a snapshot below FreeBank's pin block");
            assert!(x.size > 9_000_000_000);
            assert_eq!(x.network, [0xec, 0xa5, 0xb1, 0x04], "beta's network bytes");
        }
        assert!(!s.txindex && s.folder.is_empty() && s.section == "main");
        assert!(EASYNET.stack.unwrap().snapshots.is_empty());
    }
}
