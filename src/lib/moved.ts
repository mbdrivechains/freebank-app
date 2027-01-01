// Home's card after the node moved to a new chain (v0.7.11, ux's FRICTION 40): the balance reads 0.00 and the list is
// empty, so say why, once, with the amount that stayed behind when the app saw it.
//
// The move's time comes from the node's data folder (node_moved, restart.rs MOVED_RECORD). The amount is the last
// balance above zero the app showed before that time, kept per network in this browser's storage; with none, the card
// says it without an amount.

import { fmtEcx } from "./amount";

/** How long after a move the card still shows, unless dismissed. */
export const MOVED_CARD_DAYS = 14;

/** The last balance above zero the app showed on a network, and when (unix seconds). */
export interface SeenBalance {
  sats: number;
  at: number;
}

export interface MovedCard {
  /** When the node moved (unix seconds). */
  at: number;
  /** What the wallet held on the old chain, when the app saw it before the move. */
  sats: number | null;
}

/** The card to show, or null: no move, dismissed for this move, or too long ago. */
export function movedCard(
  movedAt: number | null,
  now: number,
  dismissed: number | null,
  seen: SeenBalance | null,
): MovedCard | null {
  if (!movedAt || movedAt === dismissed || now - movedAt > MOVED_CARD_DAYS * 86400 || movedAt > now + 86400) return null;
  const sats = seen && seen.sats > 0 && seen.at < movedAt ? seen.sats : null;
  return { at: movedAt, sats };
}

/** "29 November" for a unix time. */
export function movedDay(at: number): string {
  return new Date(at * 1000).toLocaleDateString("en-GB", { day: "numeric", month: "long" });
}

/** The card's words. `amount` is already formatted ("0.97 sECX"); `test` is a test network (it has a faucet).
 *  v0.7.33 (ux's walk of v0.7.32, FRICTION 127): on a new chain the faucet had nothing for about an hour, while the card
 *  offered its coins at once, so a test network's card says so, with "should", as the faucet's own answer does. */
export function movedWords(name: string, day: string, amount: string | null, test: boolean): string {
  const stayed = amount
    ? `The ${amount} you had stayed on the old chain`
    : "Coins and payments on the old chain stayed there";
  const why = test ? ": test coins don't carry over, so your balance starts again at zero." : " and don't carry over.";
  const faucet = test ? " On a new chain the faucet should have coins again about an hour after the chain starts." : "";
  return `On ${day} your FreeBank node moved to the new chain on ${name}. ${stayed}${why} Your wallet keeps its keys and addresses.${faucet}`;
}

/** What the wallet held, in sECX as Home's balance shows it: two decimals, then the rest without trailing zeros
 *  ("2.99997", "3.00", "0.005"). v0.7.33 (ux's FRICTION 128 (1)): rounded to two, 2.99997 read as "3.00". */
export function movedAmount(sats: number): string {
  return fmtEcx(sats).replace(/(\.\d\d\d*?)0+$/, "$1");
}

const seenKey = (net: string) => `fb-seen-balance:${net}`;
const okKey = (net: string) => `fb-moved-ok:${net}`;

/** Remember a balance the app showed, when above zero. Storage can be missing or refuse: then nothing is kept. */
export function rememberBalance(net: string, ecx: number, now: number): void {
  if (!(ecx > 0)) return;
  try {
    localStorage.setItem(seenKey(net), JSON.stringify({ sats: Math.round(ecx * 1e8), at: now }));
  } catch {
    // No storage: the card goes without the amount.
  }
}

export function seenBalance(net: string): SeenBalance | null {
  try {
    const v = JSON.parse(localStorage.getItem(seenKey(net)) ?? "null");
    return v && typeof v.sats === "number" && typeof v.at === "number" ? v : null;
  } catch {
    return null;
  }
}

export function movedDismissed(net: string): number | null {
  try {
    const v = Number(localStorage.getItem(okKey(net)));
    return Number.isFinite(v) && v > 0 ? v : null;
  } catch {
    return null;
  }
}

export function dismissMoved(net: string, at: number): void {
  try {
    localStorage.setItem(okKey(net), String(at));
  } catch {
    // No storage: the card shows again next launch, until the two weeks are up.
  }
}

/** The eCash tab's line for a deposit into FreeBank. v0.7.33 (ux's walk of v0.7.32, FRICTION 128 (2)): one made before
 *  the FreeBank node last moved to a new chain went into the old chain, and read the same as one made since. `time` is
 *  the deposit's, `movedAt` the move's (node_moved), unix seconds; `amount` and `fee` are already formatted. */
export function depositLine(amount: string, fee: string, time: number, movedAt: number | null): string {
  const old = !!movedAt && time > 0 && time < movedAt;
  return `Deposited ${amount} into FreeBank${old ? "'s old chain" : ""}${fee}`;
}
