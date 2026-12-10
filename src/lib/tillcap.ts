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

/** A coin a mint can prove: the node proves single-key coins only, legacy (P2PKH) or native segwit (P2WPKH)
 *  (wallet.cpp, the mint's reserve candidates). A wrapped-segwit coin from the CLI's `getnewaddress` isn't one (ux's
 *  v0.7.17 walk). A row without its script counts, as before. */
const PROVABLE = /^(76a914[0-9a-f]{40}88ac|0014[0-9a-f]{40})$/i;

/** Plain sECX in this wallet, in sats: in a block and waiting for one (coins a mint can prove), and in other kinds of
 *  coin. From listunspent with minconf 0, which leaves notes, bills, deposits and pool shares out. */
export function plainSplit(coins: unknown): { inBlock: number; waiting: number; other: number } {
  let inBlock = 0;
  let waiting = 0;
  let other = 0;
  if (!Array.isArray(coins)) return { inBlock, waiting, other };
  for (const c of coins) {
    const v = (c as { amount?: unknown })?.amount;
    if (typeof v !== "number" || !Number.isFinite(v) || v <= 0) continue;
    const sats = Math.round(v * 1e8);
    const script = (c as { scriptPubKey?: unknown }).scriptPubKey;
    if (typeof script === "string" && !PROVABLE.test(script)) other += sats;
    else if (Number((c as { confirmations?: unknown }).confirmations) >= 1) inBlock += sats;
    else waiting += sats;
  }
  return { inBlock, waiting, other };
}

/** What to tell the owner. `blockWait`: how long a block usually takes on this network. `other`: sECX in coins a mint
 *  can't prove. With nothing in a block, "mint fewer" can't help, and "0.00000000" reads like a fault (ux, v0.7.17). */
export function tillCapWhy(inBlock: number, waiting: number, blockWait: string, other = 0): string {
  const rule = "To mint, this wallet proves it holds plain sECX worth at least 2% of the house's notes, these included, in coins already in a block.";
  const fewer = inBlock > 0 ? ", or mint fewer" : "";
  const parts = [rule];
  if (waiting > 0) {
    parts.push(
      inBlock > 0
        ? `It has ${fmtEcx(inBlock)} sECX in a block and ${fmtEcx(waiting)} sECX waiting for one (often the change from your last step on the house).`
        : `It has none in a block yet: ${fmtEcx(waiting)} sECX is waiting for one (often the change from your last step on the house).`,
    );
    parts.push(`Try again once that's in a block (${blockWait})${fewer}.`);
  } else if (other > 0) {
    parts.push(inBlock > 0 ? `It has ${fmtEcx(inBlock)} sECX in a block, not enough for this many notes.` : "It has none in a block.");
  } else {
    parts.push(
      inBlock > 0
        ? `It has ${fmtEcx(inBlock)} sECX in a block, not enough for this many notes. Add sECX to this wallet, or mint fewer.`
        : "It has none in a block. Add sECX to this wallet first.",
    );
  }
  if (other > 0) {
    parts.push(
      `Another ${fmtEcx(other)} sECX is in a kind of coin a mint can't prove. Send it to yourself (Home › Receive gives an address) to use it` +
        (waiting > 0 ? "." : `, and try again once that's in a block (${blockWait})${fewer}.`),
    );
  }
  parts.push("Nothing was sent.");
  return parts.join(" ");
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
