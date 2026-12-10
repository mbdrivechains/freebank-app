// The mint's till-cap message (src/lib/tillcap.ts, v0.7.17, ux's FRICTION 107), checked without a browser.
//
//   npm run check:tillcap
//
// Fails if the node's refusal isn't recognised, if sECX waiting for a block counts as in one, or if the words stop
// saying what the wallet holds, what to do, and that nothing was sent.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const out = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/tillcap.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
});
const m = await import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));

let n = 0;
const check = (name, f) => {
  try {
    f();
  } catch (e) {
    console.error(`FAIL ${name}`);
    throw e;
  }
  n++;
};

// The node's words (freebank wallet.cpp, the mint's reserve proof), as the app's call passes them on.
const node =
  "Error: Mint would exceed the till cap (notes <= sECX this wallet can prove / 2%, at the house's 30-day highest ask) - hold more plain sECX in this wallet before minting!";
check("the node's refusal is recognised", () => assert.ok(m.isTillCap(node)));
check("the capital cap is another refusal", () =>
  assert.ok(!m.isTillCap("Mint would exceed the capital cap (notes + deposits <= the ramped sECX escrow capacity …)!")));

// ux's walk, 12-07: the wallet's only coin was the change from the rate post, not yet in a block.
check("change waiting for a block isn't counted as in one", () =>
  assert.deepEqual(m.plainSplit([{ amount: 0.97, confirmations: 0 }, { amount: 0.5, confirmations: 3 }]), { inBlock: 50_000_000, waiting: 97_000_000 }));
check("odd rows are left out", () =>
  assert.deepEqual(m.plainSplit([null, {}, { amount: "1" }, { amount: -1, confirmations: 2 }]), { inBlock: 0, waiting: 0 }));
check("not a list: nothing", () => assert.deepEqual(m.plainSplit({ error: "x" }), { inBlock: 0, waiting: 0 }));

const waiting = m.tillCapWhy(0, 97_000_000, "10 to 40 minutes");
check("waiting: says so, and to try again once it's in a block", () => {
  assert.match(waiting, /0\.00000000 sECX in a block and 0\.97000000 sECX waiting for one/);
  assert.match(waiting, /Try again once that's in a block \(10 to 40 minutes\)/);
  assert.match(waiting, /Nothing was sent\.$/);
});
const short = m.tillCapWhy(50_000_000, 0, "10 to 40 minutes");
check("nothing waiting: add sECX or mint fewer", () => {
  assert.match(short, /0\.50000000 sECX in a block, not enough for this many notes/);
  assert.match(short, /Add sECX to this wallet, or mint fewer/);
  assert.doesNotMatch(short, /waiting/);
});
check("no backing words (legal)", () => {
  for (const t of [waiting, short]) assert.doesNotMatch(t, /\bback(ed|ing|s)?\b/i);
});

// One coin only: the mint proves it, and nothing is left for the fee (ux, after 107; read in code).
const one = "Error: Could not fund the note dust + fee separately from the reserve proof - the wallet needs a spare liquid coin the mint is not proving as reserve!";
const disc = "Could not fund the note dust + fee separately from the reserve proof - the house needs a spare liquid coin the discount is not proving as reserve!";
check("one coin: the mint's refusal says to split it, and to wait for the block", () => {
  const t = m.noSpareCoinWhy(one, "10 to 40 minutes");
  assert.match(t, /^Minting needs two coins of plain sECX in this wallet/);
  assert.match(t, /Send some to yourself \(Home › Receive gives an address\) to split it, and try again once that's in a block \(10 to 40 minutes\)\. Nothing was sent\.$/);
});
check("one coin: a discount's refusal names the discount", () => assert.match(m.noSpareCoinWhy(disc, "x"), /^Discounting a bill needs two coins/));
check("other errors aren't this one", () => {
  assert.equal(m.noSpareCoinWhy(node, "x"), null);
  assert.equal(m.noSpareCoinWhy("Insufficient funds", "x"), null);
});

console.log(`tillcap: ${n} checks passed`);
