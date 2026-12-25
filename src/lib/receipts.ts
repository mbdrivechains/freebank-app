// Receipts for every action that makes a transaction, in the page instead of alert(). On macOS the
// webview has no alert() handler (wry and WKWebView), so an alert did nothing and the txid was lost.
//
//   showReceipt({ txid, what, rows? })  App.svelte lists it under the tabs, newest first, until closed
//   <TxReceipt {txid} {what} …>         or place one yourself, with extra rows and actions (its slots)
//
// A receipt follows its transaction: Unconfirmed, then 1, 2 and 3 confirmations (Confirmed), checked
// with gettransaction on each new block.

import { get, readable, writable } from "svelte/store";
import { api } from "./api";
import { network } from "./network";

/** A transaction counts as Confirmed at this many confirmations, on Home and on receipts. */
export const CONFIRMED_AT = 3;

/** Whether a transaction counts as Confirmed: CONFIRMED_AT confirmations, and for coins a block pays that can't be
 *  spent yet (a deposit, a refund or a won block's fees, still immature) not before they can; until then the count
 *  shows beside "Spendable after N more blocks". */
export function isConfirmed(confirmations: number, immature: boolean): boolean {
  return confirmations >= CONFIRMED_AT && !immature;
}

/** What a wallet transaction is, as Home's and History's rows name it: FreeBank credits a deposit from eCash and a
 *  cancelled withdrawal's refund in a block's coinbase, told apart from a won block's fees by the address's label. */
export type CoinKind = "sent" | "received" | "deposit" | "refund" | "won";

export function coinKind(category: string | undefined, amount: number, label?: string): CoinKind {
  const coinbase = category === "generate" || category === "immature" || category === "orphan";
  if (coinbase && amount > 0 && label === "sidechain") return "deposit";
  if (coinbase && amount > 0 && label === "withdrawal refund") return "refund";
  if (coinbase) return "won";
  return category === "receive" ? "received" : "sent";
}

/** A row's name for what it is, which its receipt's headline starts with too: a won block's number when the node gives
 *  one (an orphaned block's coinbase: not kept). */
export function kindName(kind: CoinKind, category: string | undefined, blockheight?: number | null): string {
  if (kind === "deposit") return "Deposit from eCash";
  if (kind === "refund") return "Withdrawal cancelled: refund";
  if (kind === "won") return category === "orphan" ? "Won block, not kept" : `Won FreeBank block${blockheight ? ` ${blockheight}` : ""}`;
  return kind === "received" ? "Received" : "Sent";
}

/** Which way a receipt's coins went. Every receipt this app makes itself is "sent" (a move to this wallet's own
 *  addresses too: this wallet sent it and paid its fee); History's details open received ones and won blocks. */
export type ReceiptWay = "sent" | "received" | "won";

export function receiptWay(kind: CoinKind): ReceiptWay {
  return kind === "sent" ? "sent" : kind === "won" ? "won" : "received";
}

/** The receipt's mark: ✓ once confirmed, ! when replaced or not in this wallet, else the row's own (↑, ↓ or ★). */
export function receiptMark(way: ReceiptWay, confirmed: boolean, trouble: boolean): string {
  if (confirmed) return "✓";
  if (trouble) return "!";
  return way === "sent" ? "↑" : way === "won" ? "★" : "↓";
}

/** The verb of the receipt's first step and of "… 5 min ago". */
export function receiptVerb(way: ReceiptWay): "sent" | "received" {
  return way === "sent" ? "sent" : "received";
}

/** The transaction on this network's FreeBank explorer; null on a network without one (easynet, v0.5.0). */
export function explorerTxUrl(txid: string): string | null {
  const e = get(network).explorer;
  return e ? `${e}/tx/${encodeURIComponent(txid)}` : null;
}

/** An extra line on a receipt, e.g. { label: "Fee", value: "0.00000226 sECX" }. */
export interface ReceiptRow {
  label: string;
  value: string;
  mono?: boolean;
}

export interface Receipt {
  id: number;
  txid: string;
  /** What was done, in words: "Sent 1.50000000 sECX to X…". */
  what: string;
  /** ms since the epoch */
  sentAt: number;
  rows: ReceiptRow[];
  /** Shown without scrolling to it: a receipt for something the app did by itself (an automatic attest). */
  quiet?: boolean;
}

/** TxReceipt's `status` event, on every change. */
export interface TxStatus {
  txid: string;
  /** 0 while unconfirmed (and when replaced) */
  confirmations: number;
  /** isConfirmed: CONFIRMED_AT confirmations, and spendable if a block paid it */
  confirmed: boolean;
  /** A conflicting transaction confirmed instead (gettransaction's confirmations < 0). */
  replaced: boolean;
  /** This wallet doesn't know the txid. */
  missing: boolean;
}

const KEEP = 5;
let nextId = 1;

/** The receipts App.svelte shows, newest first (at most 5). */
export const receipts = writable<Receipt[]>([]);

/** Show a receipt under the tabs. Returns its id, for dismissReceipt. */
export function showReceipt(r: { txid: string; what: string; rows?: ReceiptRow[]; sentAt?: number; quiet?: boolean }): number {
  const id = nextId++;
  const receipt: Receipt = { id, txid: r.txid, what: r.what, rows: r.rows ?? [], sentAt: r.sentAt ?? Date.now(), quiet: r.quiet };
  receipts.update((list) => [receipt, ...list].slice(0, KEEP));
  return id;
}

export function dismissReceipt(id: number): void {
  receipts.update((list) => list.filter((r) => r.id !== id));
}

export function clearReceipts(): void {
  receipts.set([]);
}

const TIP_POLL_MS = 5000;

/** The node's block height, polled every 5 s while anything listens (a live receipt). null until the
 *  first answer; it changes only when a block arrives. Forgotten when the last listener goes, so a receipt opened
 *  after a quiet spell starts from a fresh height, not one from before blocks it never saw (ux 112). */
export const tip = readable<number | null>(null, (set) => {
  let alive = true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const poll = async () => {
    try {
      const h = await api.getBlockCount();
      if (alive) set(h);
    } catch {
      // A node that is busy or restarting: try again on the next round.
    }
    if (alive) timer = setTimeout(poll, TIP_POLL_MS);
  };
  poll();
  return () => {
    alive = false;
    clearTimeout(timer);
    set(null);
  };
});
