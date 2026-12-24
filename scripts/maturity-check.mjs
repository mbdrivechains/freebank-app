// How long a deposit waits before it can be spent (src/lib/deposit.ts: coinbaseMaturity, blocksToSpend, afterBlocks),
// checked without a browser.
//
//   npm run check:maturity
//
// Fails if a node before v1.2.11 isn't read as 1 block, v1.2.11 or later (or a later major or minor) as 6, a string
// with no FreeBank version as unknown, or if the blocks left or their words are off.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const out = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/deposit.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
});
const m = await import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));

let n = 0;
const check = (name, f) => {
  f();
  n++;
};

check("v1.2.10 waits 1 block", () => assert.equal(m.coinbaseMaturity("/FreeBank:1.2.10/"), 1));
check("v0.2.29 waits 1 block", () => assert.equal(m.coinbaseMaturity("/FreeBank:0.2.29/"), 1));
check("v1.1.99 waits 1 block", () => assert.equal(m.coinbaseMaturity("/FreeBank:1.1.99/"), 1));
check("v1.2.11 waits 6", () => assert.equal(m.coinbaseMaturity("/FreeBank:1.2.11/"), 6));
check("v1.2.12 waits 6", () => assert.equal(m.coinbaseMaturity("/FreeBank:1.2.12/"), 6));
check("v1.3.0 waits 6", () => assert.equal(m.coinbaseMaturity("/FreeBank:1.3.0/"), 6));
check("v2.0.0 waits 6", () => assert.equal(m.coinbaseMaturity("/FreeBank:2.0.0/"), 6));
check("another node is unknown", () => assert.equal(m.coinbaseMaturity("/Satoshi:27.0.0/"), null));
check("nothing is unknown", () => assert.equal(m.coinbaseMaturity(""), null));
check("maturity 1, in its block: 1 left", () => assert.equal(m.blocksToSpend(1, 1), 1));
check("maturity 6, in its block: 6 left", () => assert.equal(m.blocksToSpend(1, 6), 6));
check("maturity 6, 5 deep: 2 left", () => assert.equal(m.blocksToSpend(5, 6), 2));
check("maturity 6, 7 deep (spendable, list not yet refreshed): still says 1", () => assert.equal(m.blocksToSpend(7, 6), 1));
check("no confirmations read as in no block", () => assert.equal(m.blocksToSpend(0, 6), 7));
check("words: the next block", () => assert.equal(m.afterBlocks(1), "after the next block"));
check("words: more blocks", () => assert.equal(m.afterBlocks(6), "after 6 more blocks"));

console.log(`maturity: ${n} checks passed`);
