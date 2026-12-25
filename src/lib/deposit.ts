// Home's Deposit panel and the balance card's pending line (v0.2.0): the node's deposit address, and
// the wallet's coins on their way. Both go through rpc_call, whose allowlist
// (src-tauri/src/security.rs, RPC_ALLOWED) names every fbCall here.

import { writable } from "svelte/store";
import { fbCall } from "./api";
import { FREEBANK_DEPOSIT_FEE, type Deposit } from "./inout";
import { sha256Hex } from "./sha256";

/** FreeBank's sidechain slot (freebankd's THIS_SIDECHAIN). */
export const SLOT = 130;

export interface DepositAddress {
  /** s130_<address>_<checksum>: what BitWindow's Deposit takes. */
  wrapped: string;
  /** The FreeBank address inside it: what other tools take. */
  plain: string;
}

/** The first 6 hex characters of SHA-256("s130_<address>_"), as freebankd's GenerateDepositAddress. */
export function depositChecksum(address: string, slot = SLOT): string {
  return sha256Hex(`s${slot}_${address}_`).slice(0, 6);
}

/** Read the node's getdepositaddress answer. freebankd returns the wrapped form; a bare address is
 *  wrapped here. A wrapper for another slot, or with a wrong checksum, is refused, never shown. */
export function parseDepositAddress(answer: string): DepositAddress {
  const t = String(answer).trim();
  const m = /^s(\d+)_([1-9A-HJ-NP-Za-km-z]{25,64})_([0-9a-f]{6})$/.exec(t);
  if (m) {
    const [, slot, plain, sum] = m;
    if (Number(slot) !== SLOT) {
      throw new Error(`The FreeBank node gave a deposit address for sidechain ${slot}, not FreeBank's (${SLOT}).`);
    }
    if (depositChecksum(plain) !== sum) throw new Error("The FreeBank node's deposit address has a wrong checksum.");
    return { wrapped: t, plain };
  }
  if (/^[1-9A-HJ-NP-Za-km-z]{25,64}$/.test(t)) return { wrapped: `s${SLOT}_${t}_${depositChecksum(t)}`, plain: t };
  throw new Error("The FreeBank node's answer isn't a deposit address.");
}

/** A new deposit address from the node's wallet. */
export async function getDepositAddress(): Promise<DepositAddress> {
  return parseDepositAddress(String(await fbCall("getdepositaddress")));
}

/** This session's deposit address, so going back to Home doesn't make a new one each time. */
export const depositAddress = writable<DepositAddress | null>(null);
/** The Deposit panel is open (this session). */
export const depositOpen = writable(false);

/** The wallet's coins on their way, in sats: unconfirmed (incoming, not in a block yet) and
 *  immature (a deposit, a refund or a won block's coins, in a block but not spendable yet: see coinbaseMaturity). */
export interface Pending {
  unconfirmed: number;
  immature: number;
}

/** Home's card reads the amounts on their way every 15 seconds and the list is read every 20: when they moved since the
 *  last read (`last`, pendingKey's; null: none yet), the card has the list read again straight away, so the list
 *  shows what the card says is arriving. */
export function pendingKey(p: Pending): string {
  return `${p.unconfirmed} ${p.immature}`;
}

export function pendingMoved(last: string | null, p: Pending): boolean {
  return last !== null && pendingKey(p) !== last;
}

const toSats = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) && v > 0 ? Math.round(v * 1e8) : 0);

export async function getPending(): Promise<Pending> {
  const [w] = await Promise.all([
    fbCall("getwalletinfo") as Promise<{ unconfirmed_balance?: number; immature_balance?: number }>,
    loadMaturity(),
  ]);
  return { unconfirmed: toSats(w?.unconfirmed_balance), immature: toSats(w?.immature_balance) };
}

/** How many FreeBank blocks a coinbase output (a deposit from eCash, a cancelled withdrawal's refund, a won block's
 *  coins) waits after the block that pays it before it can be spent: the node's coinbase maturity. 1 up to node
 *  v1.2.10; 6 from v1.2.11 on, on every network, so that when an eCash reorg pays a deposit again under a new txid,
 *  nothing has yet spent the old one. The node doesn't report it, so it comes from the node's version
 *  (getnetworkinfo's subversion, "/FreeBank:1.2.11/"). Null: not a FreeBank version string. */
export function coinbaseMaturity(subversion: string): number | null {
  const m = /FreeBank:(\d+)\.(\d+)\.(\d+)/.exec(subversion ?? "");
  if (!m) return null;
  const v = [Number(m[1]), Number(m[2]), Number(m[3])];
  const from = [1, 2, 11];
  for (let i = 0; i < 3; i++) if (v[i] !== from[i]) return v[i] > from[i] ? 6 : 1;
  return 6;
}

/** The running node's coinbase maturity (null until read, or if it can't be). */
export const maturity = writable<number | null>(null);

/** Read the node's version and set `maturity`; a node that doesn't answer leaves it as it was. */
export async function loadMaturity(): Promise<void> {
  try {
    const n = (await fbCall("getnetworkinfo")) as { subversion?: string };
    maturity.set(coinbaseMaturity(n?.subversion ?? ""));
  } catch {
    /* the next read tries again */
  }
}

/** Blocks left before a coinbase output with `confirmations` can be spent, at least 1 while it's immature (the
 *  wallet's (maturity + 1) - depth). */
export function blocksToSpend(confirmations: number, m: number): number {
  return Math.max(1, m + 1 - (confirmations > 0 ? confirmations : 0));
}

/** "after the next block", "after 6 more blocks". */
export function afterBlocks(n: number): string {
  return n <= 1 ? "after the next block" : `after ${n} more blocks`;
}

/** Under coins a block paid that can't be spent yet, on their row and their receipt: "Spendable after 4 more blocks",
 *  or "Not spendable yet" while the node's maturity is unknown (m null). */
export function spendableLine(confirmations: number, m: number | null): string {
  return m ? `Spendable ${afterBlocks(blocksToSpend(confirmations, m))}` : "Not spendable yet";
}

/** A deposit made in this app that FreeBank hasn't credited yet, as Home's balance card shows it: what FreeBank will
 *  credit (the deposit less its fee, so the figure is the one "arriving" shows next), and whether it is in an eCash
 *  block yet. */
export interface DepositOnWay {
  txid: string;
  sats: number;
  inBlock: boolean;
}

export function depositsOnWay(list: Deposit[]): DepositOnWay[] {
  return list
    .filter((d) => d.state === "signed" || d.state === "sent" || d.state === "confirmed")
    .map((d) => ({ txid: d.txid, sats: Math.max(0, d.sats - FREEBANK_DEPOSIT_FEE), inBlock: d.state === "confirmed" }));
}

/** The balance card's words after a deposit's amount. `blockWait`: the network's wait for a FreeBank block. */
export function onWayLine(d: DepositOnWay, blockWait: string): string {
  return d.inBlock
    ? `deposit on its way: in an eCash block, waiting for a FreeBank block (${blockWait})`
    : "deposit on its way: waiting for an eCash block, then a FreeBank block";
}

/** How long `n` FreeBank blocks take, in words, from the network's minutes a block (`pace`, least to most). A range is
 *  "usually" and its ends: in hours when both are whole hours ("usually 1 to 4 hours"), minutes to hours when only the
 *  top is, from 2 ("usually 30 minutes to 2 hours"), else minutes ("usually 20 to 80 minutes"). Equal ends are "about":
 *  "about an hour", "about 2 hours", "about 20 minutes". So 6 blocks read as the network's six_blocks_wait. */
export function blocksWait(n: number, pace: [number, number]): string {
  const lo = n * pace[0];
  const hi = n * pace[1];
  const hours = (m: number) => m % 60 === 0;
  if (lo === hi) return lo === 60 ? "about an hour" : hours(lo) ? `about ${lo / 60} hours` : `about ${lo} minutes`;
  if (hours(lo) && hours(hi)) return `usually ${lo / 60} to ${hi / 60} hours`;
  if (hours(hi) && hi >= 120) return `usually ${lo} minutes to ${hi / 60} hours`;
  return `usually ${lo} to ${hi} minutes`;
}

/** The label the app gives a withdrawal's refund address (src-tauri/src/withdraw.rs REFUND_LABEL); deposit_mark.rs
 *  gives it a refund a block proves too. */
export const REFUND_LABEL = "withdrawal refund";

/** What is arriving, by how many deposits and refunds. */
function arrivingNoun(deposits: number, refunds: number): string {
  const d = deposits === 1 ? "a deposit" : "deposits";
  if (!refunds) return d;
  if (!deposits) return refunds === 1 ? "a cancelled withdrawal's refund" : "cancelled withdrawals' refunds";
  return `${d} and ${refunds === 1 ? "a refund" : "refunds"}`;
}

/** The balance card's words after the arriving amount when Home's rows show that every immature coin with an amount is
 *  a deposit (an address labelled "sidechain") or a cancelled withdrawal's refund (REFUND_LABEL), and together they make
 *  the wallet's immature balance: a countdown to the last of them, N = maturity + 1 - depth (the wallet spends a
 *  coinbase output at depth maturity + 1). Null otherwise (a won block's fees, or a row outside Home's list): the line
 *  keeps its own words. */
export function arrivingLine(
  rows: { category: string; amount: number; label?: string | null; confirmations: number }[],
  immatureSats: number,
  maturity: number | null,
  pace: [number, number],
): string | null {
  const young = rows.filter((t) => t.category === "immature" && t.amount > 0);
  const deposits = young.filter((t) => t.label === "sidechain").length;
  const refunds = young.filter((t) => t.label === REFUND_LABEL).length;
  const sum = young.reduce((s, t) => s + Math.round(t.amount * 1e8), 0);
  if (young.length === 0 || deposits + refunds !== young.length || sum !== immatureSats) return null;
  const noun = arrivingNoun(deposits, refunds);
  if (!maturity) return `arriving: ${noun}, not spendable yet`;
  const n = Math.max(...young.map((t) => blocksToSpend(t.confirmations, maturity)));
  const each = young.length === 1 ? "" : young.length === 2 && deposits === 1 ? "both " : "all ";
  return `arriving: ${noun}, ${each}spendable in ${n} more FreeBank block${n === 1 ? "" : "s"} (${blocksWait(n, pace)})`;
}
