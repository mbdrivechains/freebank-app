// A mint over the till cap, in words a house's owner can act on (v0.7.17, ux's FRICTION 107).
//
// The node (wallet.cpp, the mint's reserve proof) proves, in the mint's own transaction, plain sECX this wallet holds in
// coins already in a block: worth at least 2% of all the house's notes, these included, at its 30-day highest ask.
// sECX still waiting for a block (often the change from the house's last step) can't count yet. The node's words,
// "hold more plain sECX in this wallet", read wrong to an owner whose sECX is only waiting.
import { fmtEcx } from "./amount";

/** The node's refusal of a mint over the till cap. */
export function isTillCap(message: string): boolean {
  return /Mint would exceed the till cap/i.test(message);
}

/** Plain sECX in this wallet, in sats: in a block, and waiting for one. From listunspent with minconf 0, which leaves
 *  notes, bills, deposits and pool shares out. */
export function plainSplit(coins: unknown): { inBlock: number; waiting: number } {
  let inBlock = 0;
  let waiting = 0;
  if (!Array.isArray(coins)) return { inBlock, waiting };
  for (const c of coins) {
    const v = (c as { amount?: unknown })?.amount;
    if (typeof v !== "number" || !Number.isFinite(v) || v <= 0) continue;
    const sats = Math.round(v * 1e8);
    if (Number((c as { confirmations?: unknown }).confirmations) >= 1) inBlock += sats;
    else waiting += sats;
  }
  return { inBlock, waiting };
}

/** What to tell the owner. `blockWait`: how long a block usually takes on this network. */
export function tillCapWhy(inBlock: number, waiting: number, blockWait: string): string {
  const rule = "To mint, this wallet proves it holds plain sECX worth at least 2% of the house's notes, these included, in coins already in a block.";
  if (waiting > 0) {
    return `${rule} It has ${fmtEcx(inBlock)} sECX in a block and ${fmtEcx(waiting)} sECX waiting for one (often the change from your last step on the house). Try again once that's in a block (${blockWait}), or mint fewer. Nothing was sent.`;
  }
  return `${rule} It has ${fmtEcx(inBlock)} sECX in a block, not enough for this many notes. Add sECX to this wallet, or mint fewer. Nothing was sent.`;
}

/** A mint or a discount proves the house's plain sECX in coins already in a block, and pays its fee from a coin it
 *  doesn't prove: with all its sECX in one coin, nothing is left for the fee (ux, after FRICTION 107; the node's
 *  "Could not fund the note dust + fee separately from the reserve proof"). null: another error. */
export function noSpareCoinWhy(message: string, blockWait: string): string | null {
  const r = /Could not fund the note dust \+ fee separately from the reserve proof.*the (mint|discount) is not proving/i.exec(message);
  if (!r) return null;
  const what = r[1].toLowerCase() === "mint" ? "Minting" : "Discounting a bill";
  return `${what} needs two coins of plain sECX in this wallet: one it proves the house holds, and a spare one that pays the fee. All its sECX is in one coin. Send some to yourself (Home › Receive gives an address) to split it, and try again once that's in a block (${blockWait}). Nothing was sent.`;
}
