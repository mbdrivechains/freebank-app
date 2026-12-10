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
  assert.deepEqual(m.plainSplit([{ amount: 0.97, confirmations: 0 }, { amount: 0.5, confirmations: 3 }]), { inBlock: 50_000_000, waiting: 97_000_000, other: 0 }));
check("odd rows are left out", () =>
  assert.deepEqual(m.plainSplit([null, {}, { amount: "1" }, { amount: -1, confirmations: 2 }]), { inBlock: 0, waiting: 0, other: 0 }));
check("not a list: nothing", () => assert.deepEqual(m.plainSplit({ error: "x" }), { inBlock: 0, waiting: 0, other: 0 }));
// ux's walk, 12-10: a wrapped-segwit coin from the CLI counted as in a block, but a mint can't prove it.
const p2pkh = "76a914" + "ab".repeat(20) + "88ac";
const p2wpkh = "0014" + "cd".repeat(20);
const p2sh = "a914" + "ef".repeat(20) + "87";
check("only single-key coins count as provable", () =>
  assert.deepEqual(
    m.plainSplit([
      { amount: 0.1, confirmations: 2, scriptPubKey: p2pkh },
      { amount: 0.2, confirmations: 0, scriptPubKey: p2wpkh },
      { amount: 0.97077640, confirmations: 5, scriptPubKey: p2sh },
    ]),
    { inBlock: 10_000_000, waiting: 20_000_000, other: 97_077_640 },
  ));

const waiting = m.tillCapWhy(0, 97_000_000, "10 to 40 minutes");
check("only waiting: says none is in a block yet, and to try again once it is", () => {
  assert.match(waiting, /It has none in a block yet: 0\.97000000 sECX is waiting for one/);
  assert.match(waiting, /Try again once that's in a block \(10 to 40 minutes\)\. Nothing was sent\.$/);
  assert.doesNotMatch(waiting, /0\.00000000|mint fewer/);
});
const both = m.tillCapWhy(20_000_000, 97_000_000, "10 to 40 minutes");
check("some in a block, some waiting: both amounts, wait or mint fewer", () => {
  assert.match(both, /0\.20000000 sECX in a block and 0\.97000000 sECX waiting for one/);
  assert.match(both, /Try again once that's in a block \(10 to 40 minutes\), or mint fewer\. Nothing was sent\.$/);
});
const short = m.tillCapWhy(50_000_000, 0, "10 to 40 minutes");
check("nothing waiting: add sECX or mint fewer", () => {
  assert.match(short, /0\.50000000 sECX in a block, not enough for this many notes/);
  assert.match(short, /Add sECX to this wallet, or mint fewer/);
  assert.doesNotMatch(short, /waiting/);
});
const none = m.tillCapWhy(0, 0, "10 to 40 minutes");
check("nothing at all: add sECX, and no mint fewer", () => {
  assert.match(none, /It has none in a block\. Add sECX to this wallet first\. Nothing was sent\.$/);
  assert.doesNotMatch(none, /0\.00000000|mint fewer/);
});
const wrapped = m.tillCapWhy(0, 0, "10 to 40 minutes", 97_077_640);
check("a coin the mint can't prove: says so, and to send it to yourself", () => {
  assert.match(wrapped, /It has none in a block\. Another 0\.97077640 sECX is in a kind of coin a mint can't prove\./);
  assert.match(wrapped, /Send it to yourself \(Home › Receive gives an address\) to use it, and try again once that's in a block \(10 to 40 minutes\)\. Nothing was sent\.$/);
  assert.doesNotMatch(wrapped, /Add sECX|mint fewer/);
});
check("no backing words (legal)", () => {
  for (const t of [waiting, both, short, none, wrapped]) assert.doesNotMatch(t, /\bback(ed|ing|s)?\b/i);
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
