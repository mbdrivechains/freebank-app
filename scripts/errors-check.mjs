// The node's refusals the app puts in words (src/lib/errors.ts), checked without a browser.
//
//   npm run check:errors
//
// v0.7.19 (ux's FRICTION 111): a mint, a discount or a deposit refused for a house rate over 24 hours old.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const out = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/errors.ts")],
  bundle: true,
  format: "esm",
  platform: "neutral",
  mainFields: ["svelte", "module", "main"],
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

// As ux saw it under the Mint button, 12-10.
const mint = m.nice("Error: RPC error -26: Refused: bad-note-mint-rate-stale (code 16)");
check("a mint refused for a stale rate says so, where to post one, and that nothing was sent", () => {
  assert.match(mint, /^The house's rate is more than 24 hours old, so it can't issue notes\./);
  assert.match(mint, /Post a fresh rate \(Credit › Houses › House tools › Your house's rate\), and try again once that's in a block \(.+\)\. Nothing was sent\.$/);
  assert.doesNotMatch(mint, /bad-|code 16/);
});
check("a discount and a deposit name themselves", () => {
  assert.match(m.nice("Refused: bad-bill-discount-rate-stale"), /so it can't discount a bill\./);
  assert.match(m.nice("Refused: bad-deposit-originate-rate-stale"), /so it can't take a deposit\./);
});
check("a rate post overtaken by another isn't this one", () => assert.doesNotMatch(m.nice("Refused: bad-house-rate-stale"), /24 hours/));
check("no gold-price words (legal)", () => assert.doesNotMatch(mint, /gold price|FreeBank's price/i));

console.log(`errors: ${n} checks passed`);
