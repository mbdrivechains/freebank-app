// API wrapper - supports both Tauri (desktop) and PWA (browser) modes

import { CONFIG_KEY } from "./brand";
import type { NettingRound } from "./netting";

/** What createnetting, joinnetting, fundnetting and signnetting answer: the round to pass on, or (starting or joining)
 *  "consolidating" with the transfers that first move the house's notes onto one key. signnetting adds this house's
 *  net and payment, and the txid once the last signature sends the round. */
export interface NettingAnswer {
  status: "created" | "joined" | "funded" | "signed" | "consolidating" | string;
  round?: string;
  txids?: string[];
  /** This house's net, in note units. */
  net?: number;
  /** What this house's coins pay, in sECX (its net debt, and the fee if it started the round). */
  pays?: number;
  fee?: number;
  expiryheight?: number;
  txid?: string;
}

export interface Transaction {
  txid: string;
  amount: number;
  confirmations: number;
  time: number;
  address: string | null;
  /** "send", "receive", or for a block this wallet won (bidding) "generate", "immature" (not yet spendable), "orphan". */
  category: "send" | "receive" | string;
  /** The block it is in, when confirmed. */
  blockheight?: number | null;
  /** The address's label: "sidechain" for a deposit address, "withdrawal refund" for a refund address (v0.3.0). */
  label?: string | null;
  /** A send's fee, sats. */
  fee?: number | null;
}

export interface BlockchainInfo {
  chain: string;
  blocks: number;
  headers: number;
  bestblockhash: string;
  difficulty: number;
  verification_progress: number;
}

/** A failed house's registered claim (node v1.2.12, getfailedclaims): the two-step form's first step. */
export interface FailedClaim {
  claim: string;          // its key, "txid:n" (the registration's)
  kind: string;           // "note" | "deposit"
  amount: number;         // note units, or a deposit's principal
  payout: string;         // the address the collect pays
  feebps: number;         // its relayer's share
  height: number;         // the block it was registered in
  collectheight: number;  // the block that paid it, 0 while unpaid
  entitlement?: number;   // sats before the relayer's share, once the house's snapshot exists
}

export interface FailedClaims {
  insolventsince: number;
  windowcloses: number;
  registered: number;
  paid: number;
  snapshot: boolean;
  list: FailedClaim[];
}

export interface ConnectionConfig {
  host: string;
  port: number;
  user: string;
  password: string;
}

export interface NoteHolding {
  house_id: number;
  units: number;
  demanded_units: number;
  coins: number;
  house_status: string; // effective status: o/s/d/i/w
  redeemable: boolean;
  redeemable_units?: number; // node v0.2.18: how many units can be redeemed now (while suspended, the demanded ones)
  demandable: boolean;
  house_tier?: number;
  house_minted_units?: number;
  // The formal-demand view (node B3): units under a pre-authorised demand, those already protested, and the height of
  // the oldest pre-authorised demand (its payment window counts from it).
  preauth_units?: number;
  protested_units?: number;
  oldest_demand_height?: number;
}

export interface House {
  id: number;
  classid: string;          // the note-class name
  tier: number;
  lambdax10?: number;       // leverage λ × 10 (tier's max notes per unit reserve); gone in node v1.2.0
  status: string;           // stored status
  effective_status: string; // consensus-operative status at the tip: open/stressed/deferred/insolvent/wounddown
  mintedunits: number;      // outstanding note liabilities (units, 1 = 1 sat)
  mintcapunits: number;     // max mintable given reserves
  activeescrow: number;     // pledged reserve (sECX)
  attestedratiobps?: number; // last attested reserve ratio (basis points); gone from node v1.1.0's gram chains on
  lastattestheight: number;
  lastattestreserves: number; // sECX
  denominationmggold: number; // unit-of-account label (mg gold); inert in v1
  defer_interest_bps?: number; // node v0.2.18: the yearly rate on demands queued while suspended (1000 = 10%)
  type?: HouseType;            // node v0.2.19 (absent before: open)
  member_records?: number;     // node v0.2.19, members and redeem houses: members listed, removed ones included
  depositunits?: number;       // deposit principal (note units: mg on a gram node)
  brassagebps?: number;        // the spread a redemption owes now; on a gram node (v1.1.0) 0 while the house is open,
                               // else from its counted till: 0 at or above 2% of its notes, rising to 4% (400) at 0.5%
  // Gold B (node v1.2.0): the protest, the cure (blocks) and the failure.
  tillratiobps?: number;
  protest_height?: number;
  cure_insolvent_height?: number;
  next_cure_height?: number;
  insolventheight?: number;
  [k: string]: unknown;
}

/** Node v0.2.19: "open" (anyone may hold its notes), "members" (its notes go only to its members) or "redeem"
 *  (members only, and notes pass only between the house and the holder). Fixed for the life of the house. */
export type HouseType = "open" | "members" | "redeem";

export const houseType = (h: House | undefined): HouseType => (h?.type === "members" || h?.type === "redeem" ? h.type : "open");

export interface HouseMember {
  address: string;
  added_height: number;
  /** 0: not removed. */
  removal_height: number;
  /** As of the next block. */
  active: boolean;
}

// A constant-product AMM pool: house notes on one side, base sECX on the other.
export interface Pool {
  pool_id: number;              // the house id this pool trades notes for
  house_id: number;
  fee_bps: number;              // swap fee (basis points)
  note_reserve: number;         // note units held by the pool
  btx_reserve: number;          // base sECX held by the pool (sats)
  lp_supply: number;            // total LP units outstanding
  locked_lp: number;            // permanently-locked LP units (bootstrap dust)
  spot_price_sats_x1e8: number; // marginal price, sats per note unit × 1e8
  createheight: number;
}

// This wallet's liquidity position in one pool.
export interface LpHolding {
  pool_id: number;
  lp_units: number;      // LP units this wallet holds
  lp_supply: number;     // total LP units outstanding
  share_bps: number;     // this wallet's pool share (basis points)
  my_note_units: number; // note units redeemable for lp_units at current reserves
  my_btx_sats: number;   // base sECX (sats) redeemable for lp_units at current reserves
  note_reserve: number;
  btx_reserve: number;
  fee_bps: number;
}

// A bill of exchange — the discount-house asset side. Pubkey-addressed (endorse
// to a holder pubkey). Status: a=active, r=retired, d=defaulted, x=disputed.
export interface Bill {
  id: number;
  bill_id: string;
  amount?: number;       // face amount (sECX), before FreeBank v1.1.0
  face_mg?: number;      // face in whole mg of gold, on gram nodes (FreeBank v1.1.0 and later)
  escrow: number;        // acceptor's escrow bond (sECX)
  status: string;        // a / r / d / x
  issued_height: number;
  maturity_height: number;
  grace_blocks: number;
  drawer_pubkey?: string;
  acceptor_pubkey?: string;
  holder_pubkey?: string;
  owner_house_id?: number; // the house whose loan book holds it (0: none); node v0.2.27 lets the drawee repay in its notes
  ref_house_id?: number;   // Gold B (node v1.2.0): the house whose 30-day highest ask a repayment in sECX is at
  roles?: string[];      // this wallet's role(s): holder / drawer / acceptor
  [k: string]: unknown;
}

/** The wallet's lock (Rust wallet_status). unlocked_until is unix seconds on the node's clock, 0 while
 *  locked, and always 0 for a wallet without a passphrase: check `encrypted` first. */
export interface WalletStatus {
  encrypted: boolean;
  unlocked_until: number;
}

/** gettransaction's answer, the fields the receipt uses. confirmations < 0: a conflicting
 *  transaction confirmed (it was replaced). */
export interface WalletTx {
  txid: string;
  confirmations: number;
  blockhash?: string;
  blocktime?: number;
  time: number;
  amount: number;
  fee?: number;
  "bip125-replaceable"?: string;
  [k: string]: unknown;
}

// Detect if running in Tauri
const isTauri = typeof window !== 'undefined' && '__TAURI__' in window;

// Storage for PWA mode connection config
let pwaConfig: ConnectionConfig | null = null;

// Load saved config from localStorage (PWA mode)
function loadSavedConfig(): ConnectionConfig | null {
  if (isTauri) return null;
  try {
    const saved = localStorage.getItem(CONFIG_KEY);
    if (saved) return JSON.parse(saved);
  } catch {}
  return null;
}

// Save config to localStorage (PWA mode)
function saveConfig(config: ConnectionConfig): void {
  if (!isTauri) {
    localStorage.setItem(CONFIG_KEY, JSON.stringify(config));
  }
}

// Expose the saved config so the UI can prefill the connect form.
export function getSavedConfig(): ConnectionConfig | null {
  return pwaConfig || loadSavedConfig();
}

// Make JSON-RPC call directly (PWA mode)
async function rpcCall(method: string, params: unknown[] = []): Promise<unknown> {
  const config = pwaConfig || loadSavedConfig();
  if (!config) {
    throw new Error('Not connected - configure RPC settings first');
  }

  const url = `http://${config.host}:${config.port}/`;
  const auth = btoa(`${config.user}:${config.password}`);

  const response = await fetch(url, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      'Authorization': `Basic ${auth}`,
    },
    body: JSON.stringify({
      jsonrpc: '1.0',
      id: 'pwa',
      method,
      params,
    }),
  });

  // Core answers RPC errors with HTTP 500 (404 for an unknown method) and a JSON body: read the body
  // first, and pass its code on the way the Rust commands do ("RPC error -13: …", lib/errors.ts).
  const data = await response.json().catch(() => null);
  if (data?.error) {
    throw new Error(`RPC error ${data.error.code}: ${data.error.message || 'unknown error'}`);
  }
  if (!response.ok || !data) {
    throw new Error(`HTTP error: ${response.status} ${response.statusText}`);
  }

  return data.result;
}

// Dynamic import for Tauri (only loads in Tauri environment)
export async function tauriInvoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke(cmd, args);
}

// Generic FreeBank RPC (notes/houses/pools/bills) — one path for both modes.
// Desktop routes through the Rust rpc_call passthrough; PWA fetches JSON-RPC directly.
export async function fbCall(method: string, params: unknown[] = []): Promise<unknown> {
  if (isTauri) return tauriInvoke('rpc_call', { method, params });
  return rpcCall(method, params);
}

export const api = {
  /** Check if running as PWA (not Tauri) */
  isPWA(): boolean {
    return !isTauri;
  },

  /** Connect to freebankd node */
  async connectNode(config: ConnectionConfig): Promise<boolean> {
    if (isTauri) {
      return tauriInvoke('connect_node', { config }) as Promise<boolean>;
    } else {
      // PWA mode - test connection with getblockchaininfo
      pwaConfig = config;
      try {
        await rpcCall('getblockchaininfo');
        saveConfig(config);
        return true;
      } catch (e) {
        pwaConfig = null;
        throw e;
      }
    }
  },

  /** Check connection status */
  async getConnectionStatus(): Promise<boolean> {
    if (isTauri) {
      return tauriInvoke('get_connection_status') as Promise<boolean>;
    } else {
      try {
        await rpcCall('getblockchaininfo');
        return true;
      } catch {
        return false;
      }
    }
  },

  /** Get blockchain info */
  async getBlockchainInfo(): Promise<BlockchainInfo> {
    if (isTauri) {
      return tauriInvoke('get_blockchain_info') as Promise<BlockchainInfo>;
    } else {
      return rpcCall('getblockchaininfo') as Promise<BlockchainInfo>;
    }
  },

  /** Get wallet balance */
  async getBalance(): Promise<number> {
    if (isTauri) {
      return tauriInvoke('get_balance') as Promise<number>;
    } else {
      return rpcCall('getbalance') as Promise<number>;
    }
  },

  /** Generate new receiving address */
  async getNewAddress(): Promise<string> {
    if (isTauri) {
      return tauriInvoke('get_new_address') as Promise<string>;
    } else {
      return rpcCall('getnewaddress', ['', 'legacy']) as Promise<string>;
    }
  },

  /** Send sECX to address: the browser build only. The desktop sends through send_prepare and send_confirm, which
   * "Approve sends on my phone" guards (it has no plain sendtoaddress command since v0.2.5). */
  async sendTransaction(address: string, amount: number): Promise<string> {
    if (isTauri) throw new Error('The desktop sends through Send.');
    return rpcCall('sendtoaddress', [address, amount]) as Promise<string>;
  },

  /** Send `units` mg of gold token `token` to an address (gram nodes). The desktop's send_token goes through "Approve
   * sends on my phone", at the token's worth at the gold price; the browser build calls the node itself. */
  async sendToken(token: string, units: number, address: string): Promise<string> {
    if (isTauri) return tauriInvoke('send_token', { token, units, address }) as Promise<string>;
    return rpcCall('sendissued', [token, units, address]) as Promise<string>;
  },

  /** Get recent transactions */
  async getTransactions(count?: number): Promise<Transaction[]> {
    if (isTauri) {
      return tauriInvoke('get_transactions', { count }) as Promise<Transaction[]>;
    } else {
      return rpcCall('listtransactions', ['*', count || 10]) as Promise<Transaction[]>;
    }
  },

  // ---- The wallet's lock (v0.2.0: the passphrase is required; lib/wallet.ts withUnlock) ----

  /** Encrypted or not, and until when it is unlocked */
  async walletStatus(main = false): Promise<WalletStatus> {
    if (isTauri) return tauriInvoke('wallet_status', main ? { main } : undefined) as Promise<WalletStatus>;
    const info = (await rpcCall('getwalletinfo')) as { unlocked_until?: number };
    return info.unlocked_until === undefined
      ? { encrypted: false, unlocked_until: 0 }
      : { encrypted: true, unlocked_until: Math.max(0, info.unlocked_until) };
  },

  /** Unlock for `seconds` (clamped to 1..300). A wrong passphrase rejects with "RPC error -14: …". */
  async walletUnlock(passphrase: string, seconds: number, main = false): Promise<WalletStatus> {
    if (isTauri) return tauriInvoke('wallet_unlock', { passphrase, seconds: Math.round(seconds), ...(main ? { main } : {}) }) as Promise<WalletStatus>;
    if (!passphrase) throw new Error('Please enter your wallet passphrase.');
    await rpcCall('walletpassphrase', [passphrase, Math.min(300, Math.max(1, Math.round(seconds)))]);
    return api.walletStatus();
  },

  /** Lock now (nothing to do for a wallet without a passphrase) */
  async walletLock(main = false): Promise<WalletStatus> {
    if (isTauri) return tauriInvoke('wallet_lock', main ? { main } : undefined) as Promise<WalletStatus>;
    await rpcCall('walletlock').catch((e) => {
      if (!/RPC error -15:/.test(String(e))) throw e;
    });
    return api.walletStatus();
  },

  // ---- Following a transaction (TxReceipt) ----

  async getBlockCount(): Promise<number> {
    return fbCall('getblockcount') as Promise<number>;
  },

  /** A wallet transaction; "RPC error -5: …" when this wallet doesn't know it. On the desktop its coinbase deposits
   *  carry the deposit label even in a wallet restored from its words (Rust deposit_mark), as the lists' do. */
  async getTransaction(txid: string): Promise<WalletTx> {
    if (isTauri) return tauriInvoke('get_transaction', { txid }) as Promise<WalletTx>;
    return fbCall('gettransaction', [txid]) as Promise<WalletTx>;
  },

  /** A transaction from the chain, for one this wallet isn't part of: found while it waits in the mempool (or on
   *  a node with -txindex). */
  async getRawTransaction(txid: string): Promise<{ confirmations?: number; blockhash?: string; vout: unknown[] }> {
    return fbCall('getrawtransaction', [txid, true]) as Promise<{ confirmations?: number; blockhash?: string; vout: unknown[] }>;
  },

  /** One of a transaction's outputs while it is unspent (the mempool counts); null once spent or unknown. */
  async getTxOut(txid: string, n: number): Promise<{ confirmations: number; bestblock: string } | null> {
    return fbCall('gettxout', [txid, n, true]) as Promise<{ confirmations: number; bestblock: string } | null>;
  },

  async getBlockHeader(hash: string): Promise<{ hash: string; height: number; time: number }> {
    return fbCall('getblockheader', [hash, true]) as Promise<{ hash: string; height: number; time: number }>;
  },

  /** The node's network info (for its version: subversion "/FreeBank:0.2.15/") */
  async getNetworkInfo(): Promise<{ subversion: string; version: number }> {
    return fbCall('getnetworkinfo') as Promise<{ subversion: string; version: number }>;
  },

  // ---- FreeBank notes (M1) ----

  /** List this wallet's note holdings, one row per house */
  async listMyNotes(): Promise<NoteHolding[]> {
    return fbCall('listmynotes') as Promise<NoteHolding[]>;
  },

  /** Mint house notes (a house op; the single-wallet regtest plays the house) */
  /** `address`: the holder (a member, for a members-only house); none: a fresh key of this wallet, or a members-only
   *  house's own redemption key (node v0.2.19). */
  async mintNote(houseId: number, units: number, address = '', fee = 0.001): Promise<string> {
    const params: unknown[] = [houseId, units, fee];
    if (address) params.push(address);
    const r = (await fbCall('mintnote', params)) as { txid: string };
    return r.txid;
  },

  /** Transfer notes to a FreeBank P2PKH address (empty address = self-transfer) */
  async transferNote(houseId: number, units: number, toAddress: string, fee = 0.001): Promise<string> {
    const r = (await fbCall('transfernote', [houseId, units, fee, toAddress])) as { txid: string };
    return r.txid;
  },

  /** Redeem notes for base sECX 1:1 from the house reserves */
  async redeemNote(houseId: number, units: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('redeemnote', [houseId, units, fee])) as { txid: string };
    return r.txid;
  },

  /** Lodge a demand against a suspended house (option clause) */
  async demandNote(houseId: number, units: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('demandnote', [houseId, units, fee])) as { txid: string };
    return r.txid;
  },

  /** Protest this wallet's oldest demand on house `houseId` whose payment window lapsed unpaid: the house's cure
   *  starts (7 days to pay or suspend payment, else it fails; one cure per 180 days). */
  async protestNote(houseId: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('protestnote', [houseId, fee])) as { txid: string };
    return r.txid;
  },

  /** A failed house: burn `units` of its notes (whole coins) for their share of what the chain seized, mainly its
   *  escrow, valued at its highest bid of the 90 days before it failed and scaled down if the escrow is short. */
  async claimNote(houseId: number, units: number, fee = 0.001, clearBills?: boolean): Promise<{ txid: string; claim?: string }> {
    // Node v1.2.8 (TG-2): with clearbills false, a claim that a ready bill must precede sends nothing and names the
    // bill, so clearing it is a step of its own. Older nodes take no fourth argument. Under the family rules (node
    // v1.2.12) the claim only registers (its answer names the claim's key) and waits for nothing; collectClaims pays it.
    const params: unknown[] = clearBills === undefined ? [houseId, units, fee] : [houseId, units, fee, clearBills];
    return (await fbCall('claimnote', params)) as { txid: string; claim?: string };
  },

  /** Node v1.2.12, the family rules: pay registered claims at failed house `houseId` from its escrow, at the house's
   *  fixed snapshot amounts. This wallet pays the fee. With clearbills false a ready bill in the house's loan book
   *  stops it, named, and nothing is sent (as a claim did from v1.2.8). */
  async collectClaims(houseId: number, claims: string[], fee = 0.001, clearBills = false): Promise<{ txid: string; collected: number; paid: number }> {
    return (await fbCall('collectclaims', [houseId, claims, fee, clearBills])) as { txid: string; collected: number; paid: number };
  },

  /** Node v1.2.12: a failed house's registered claims, in key order (at most 1000 a call). */
  async getFailedClaims(houseId: number, start = "", count = 1000): Promise<FailedClaims> {
    return (await fbCall('getfailedclaims', [houseId, start, count])) as FailedClaims;
  },

  /** Node v1.2.12: the first height the family rules apply at, from getblockchaininfo (the generic path: the typed
   *  get_blockchain_info leaves it out); null when never on this network or on an older node. From it, a failed
   *  house's claims are paid in two steps: claimnote registers, collectclaims pays. */
  async familyRuleHeight(): Promise<number | null> {
    const f = ((await fbCall('getblockchaininfo')) as { familyruleheight?: number | null }).familyruleheight;
    return typeof f === "number" ? f : null;
  },

  /** Whether `address` is one of this wallet's. */
  async isMine(address: string): Promise<boolean> {
    const r = (await fbCall('getaddressinfo', [address])) as { ismine?: boolean };
    return r.ismine === true;
  },

  // ---- FreeBank houses (M2) ----

  /** The house directory — every note-issuing house, with soundness fields */
  async listHouses(): Promise<House[]> {
    return fbCall('listhouses') as Promise<House[]>;
  },

  /** Charter a new note-issuing house. escrowEcx = pledged reserve (sECX); solo by default. */
  async registerHouse(
    classid: string,
    tier: number,
    escrowEcx: number,
    denommg = 1000,
    threshold = 1,
    fee = 0.001,
    type: HouseType = 'open',
  ): Promise<string> {
    // The type only when it isn't open: a node before v0.2.19 takes six arguments.
    const params: unknown[] = [tier, threshold, classid, denommg, [escrowEcx], fee];
    if (type !== 'open') params.push(type);
    const r = (await fbCall('registerhouse', params)) as { txid: string };
    return r.txid;
  },

  /** A members-only or redeem-only house's member list (public on chain). */
  async listHouseMembers(houseId: number): Promise<HouseMember[]> {
    return fbCall('listhousemembers', [houseId]) as Promise<HouseMember[]>;
  },

  /** Add or remove members (1-256 FreeBank addresses): one change per house per block. Your node holds the house's
   *  keys. A removal takes effect 3 blocks after it confirms. */
  async changeHouseMembers(houseId: number, add: boolean, addresses: string[], fee = 0.001): Promise<string> {
    const r = (await fbCall(add ? 'addhousemembers' : 'removehousemembers', [houseId, addresses, fee])) as { txid: string };
    return r.txid;
  },

  // ---- Run a house (v0.4.0): the house's mint ----

  /** Record the house's mint keyset on chain (keyset.json, checked by lib/tokenhouse.ts) with the key that signs the
   *  mint's posts. Your node holds the house's keys. Returns the chain's id for it, which must be the mint's. */
  async registerTokenKeyset(
    houseId: number,
    keys: { amount: number; pubkey: string }[],
    postingPubkey: string,
    fee = 0.001,
  ): Promise<{ txid: string; keysetid: string }> {
    return fbCall('registertokenkeyset', [houseId, keys, postingPubkey, fee]) as Promise<{ txid: string; keysetid: string }>;
  },

  /** The house's token keysets on chain, with their posting keys, and the notes locked as token backing. */
  async tokenKeysets(houseId: number): Promise<{ tokenunits: number; keysets: { id: string; height: number; postingpubkey: string }[] }> {
    return fbCall('gettokenclaims', [houseId, '', 1]) as Promise<{ tokenunits: number; keysets: { id: string; height: number; postingpubkey: string }[] }>;
  },

  /** Check a batch lock the mint's float wallet made (createnotelock … fromaddress): what the partners' approval would
   *  lock. The approval is signed with the house's keys in Rust and dropped there; nothing is sent. */
  async checkNoteLock(hex: string): Promise<{ house: number; units: number; holder: string; txid: string }> {
    return tauriInvoke('note_lock_check', { hex }) as Promise<{ house: number; units: number; holder: string; txid: string }>;
  },

  /** Approve the lock again and send it, only if it still locks what was shown, held at the mint's `float`. */
  async sendNoteLock(hex: string, house: number, units: number, float: string): Promise<string> {
    return tauriInvoke('note_lock_send', { hex, house, units, float }) as Promise<string>;
  },

  /** Attest a house's liquid reserves — the recurring soundness proof that keeps it Open */
  async attestHouse(houseId: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('attesthouse', [houseId, fee])) as { txid: string };
    return r.txid;
  },

  // ---- Settlement between houses (v0.4.1): netting (node v0.2.22) ----
  // A round is a hex blob passed from house to house. Starting or joining may first move the house's notes onto one
  // key ("consolidating": run it again once those transfers confirm). Your node holds the house's keys.

  /** Start a round with the other houses; this house joins at once and pays the round's fee. */
  async createNetting(ownId: number, others: number[], expiryBlocks = 72, fee = 0.001): Promise<NettingAnswer> {
    return fbCall('createnetting', [ownId, others, expiryBlocks, fee]) as Promise<NettingAnswer>;
  },

  /** Add this house's part: every confirmed note of the round's other houses it holds. */
  async joinNetting(ownId: number, round: string, fee = 0.001): Promise<NettingAnswer> {
    return fbCall('joinnetting', [ownId, round, fee]) as Promise<NettingAnswer>;
  },

  /** Once everyone has joined: the coins paying this house's net debt at par (nothing, if it owes nothing). With
   *  "Approve sends on my phone" on, a phone approves first whenever the house pays something. */
  async fundNetting(ownId: number, round: string): Promise<NettingAnswer> {
    return tauriInvoke('netting_fund', { house: ownId, round }) as Promise<NettingAnswer>;
  },

  /** Once everyone has funded: sign for this house, agreeing to every bundle, net and payment; the last one sends. */
  async signNetting(ownId: number, round: string): Promise<NettingAnswer> {
    return tauriInvoke('netting_sign', { house: ownId, round }) as Promise<NettingAnswer>;
  },

  /** What a round holds: its houses, their bundles, the nets, the payments, who has funded and signed, its stage. */
  async decodeNetting(round: string): Promise<NettingRound> {
    return fbCall('decodenetting', [round]) as Promise<NettingRound>;
  },

  // ---- FreeBank pools (M3): note ⇄ sECX AMM ----

  /** The pool directory — every note/sECX constant-product pool, with reserves and spot price */
  async listPools(): Promise<Pool[]> {
    return fbCall('listpools') as Promise<Pool[]>;
  },

  /** This wallet's liquidity positions, one row per pool it has LP units in */
  async listMyLp(): Promise<LpHolding[]> {
    return fbCall('listmylp') as Promise<LpHolding[]>;
  },

  /** Swap across a pool. direction "noteforbtx" = note units in, sats out; "btxfornote" = sats in, note units out. */
  async swapNote(
    poolId: number,
    direction: "noteforbtx" | "btxfornote",
    amountIn: number,
    minOut: number,
    fee = 0.001,
  ): Promise<string> {
    const r = (await fbCall('swapnote', [poolId, direction, amountIn, minOut, fee])) as { txid: string };
    return r.txid;
  },

  /** Seed a new pool for a house (pool id = house id): initial note units + base sECX sats + fee bps */
  async createPool(poolId: number, noteUnits: number, btxSats: number, feeBps: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('createpool', [poolId, noteUnits, btxSats, feeBps, fee])) as { txid: string };
    return r.txid;
  },

  /** Add liquidity to an existing pool: note units + base sECX sats (deposited pro-rata) */
  async addLiquidity(poolId: number, noteUnits: number, btxSats: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('addpoolliquidity', [poolId, noteUnits, btxSats, fee])) as { txid: string };
    return r.txid;
  },

  /** Withdraw liquidity from a pool by burning LP units */
  async removeLiquidity(poolId: number, lpUnits: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('removepoolliquidity', [poolId, lpUnits, fee])) as { txid: string };
    return r.txid;
  },

  // ---- FreeBank bills (M4) ----

  /** Bills this wallet participates in, with our role(s) */
  async listMyBills(): Promise<Bill[]> {
    const bills = (await fbCall('listmybills')) as Bill[];
    // The house holding a bill this wallet must repay (getbill's owner_house_id; listmybills doesn't carry it), for
    // repaying in that house's notes (node v0.2.27). An older node, or a failed look-up, leaves it unknown: Retire as before.
    await Promise.all(
      bills
        // v0.6.12: the holder's bills too, as a house-held bill's bond is the house's to claim, not the custody key's.
        .filter((b) => b.status === 'a' && (b.roles ?? []).some((r) => r === 'acceptor' || r === 'holder'))
        .map(async (b) => {
          try {
            const full = (await fbCall('getbill', [b.id])) as { owner_house_id?: number };
            b.owner_house_id = Number(full.owner_house_id ?? 0);
          } catch {
            /* unknown */
          }
        }),
    );
    return bills;
  },

  /** A fresh pubkey to receive a bill / endorsement (share it out-of-band) */
  async getNewBillPubkey(): Promise<string> {
    const r = (await fbCall('getnewbillpubkey')) as { pubkey: string };
    return r.pubkey;
  },

  /** Draw + accept a bill. bodyHex = hex of the (encrypted) body; maturityHeight absolute. */
  /** Gold B (node v1.2.0): `refHouse`, required on a gram chain, is the house whose 30-day highest ask the drawee repays
   *  at in sECX (whoever holds the bill from v1.2.3; before, only while privately held); older nodes take no 7th
   *  argument. */
  async issueBill(bodyHex: string, amount: number, escrow: number, maturityHeight: number, graceBlocks = 1008, fee = 0.001, refHouse?: number): Promise<string> {
    const params: unknown[] = [bodyHex, amount, escrow, maturityHeight, graceBlocks, fee];
    if (refHouse !== undefined) params.push(refHouse);
    const r = (await fbCall('issuebill', params)) as { txid: string };
    return r.txid;
  },

  /** Endorse (transfer) a bill to a new holder pubkey */
  async endorseBill(id: number, toPubkey: string, fee = 0.001): Promise<string> {
    const r = (await fbCall('endorsebill', [id, toPubkey, fee])) as { txid: string };
    return r.txid;
  },

  /** This wallet's coins of house `id`'s notes (listnotecoins): a coin is spent whole. */
  async listNoteCoins(id: number): Promise<{ house_id: number; units: number; confirmations: number; demand_height: number }[]> {
    return fbCall('listnotecoins', [id]) as Promise<{ house_id: number; units: number; confirmations: number; demand_height: number }[]>;
  },

  /** Retire (repay) a bill. `notes` (node v0.2.27, a bill a house holds): pay up to that many units of the house's own
   *  notes, burned at par, and the rest in sECX; the node burns whole coins and says how many units went. */
  async retireBill(id: number, notes = 0, fee = 0.001): Promise<{ txid: string; notes_burned: number }> {
    const r = (await fbCall('retirebill', notes > 0 ? [id, fee, notes] : [id, fee])) as { txid: string; notes_burned?: number };
    return { txid: r.txid, notes_burned: r.notes_burned ?? 0 };
  },

  /** Claim the escrow bond on a defaulted bill */
  async claimBillEscrow(id: number, fee = 0.001): Promise<string> {
    const r = (await fbCall('claimbillescrow', [id, fee])) as { txid: string };
    return r.txid;
  },
};
