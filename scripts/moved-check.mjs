// Home's card after a chain move (src/lib/moved.ts, v0.7.11, ux's FRICTION 40), checked without a browser.
//
//   npm run check:moved
//
// Fails if the card shows with no move, after OK, too long after the move, or with an amount the app saw after the move;
// or if its words drop "don't carry over" or the keys-and-addresses line.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const out = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/moved.ts")],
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
const T = 1_795_941_112; // the walk's move, 2026-11-29 08:31:52Z
const day = 86400;

check("no move, no card", () => assert.equal(m.movedCard(null, T, null, null), null));
check("a move shows the card with what the app saw before it", () =>
  assert.deepEqual(m.movedCard(T, T + 60, null, { sats: 97_000_000, at: T - 30 }), { at: T, sats: 97_000_000 }));
check("a balance seen after the move isn't the old chain's", () =>
  assert.deepEqual(m.movedCard(T, T + 60, null, { sats: 5e8, at: T + 10 }), { at: T, sats: null }));
check("OK hides it for this move only", () => {
  assert.equal(m.movedCard(T, T + 60, T, null), null);
  assert.deepEqual(m.movedCard(T + 999, T + 1060, T, null), { at: T + 999, sats: null });
});
check("two weeks on, it's gone", () => {
  assert.notEqual(m.movedCard(T, T + 13 * day, null, null), null);
  assert.equal(m.movedCard(T, T + 15 * day, null, null), null);
});
check("the words, with and without an amount", () => {
  const a = m.movedWords("easynet", "29 November", "0.97 sECX", true);
  assert.equal(
    a,
    "On 29 November your FreeBank node moved to the new chain on easynet. The 0.97 sECX you had stayed on the old chain: " +
      "test coins don't carry over, so your balance starts again at zero. Your wallet keeps its keys and addresses.",
  );
  const b = m.movedWords("easynet", "29 November", null, true);
  assert.match(b, /Coins and payments on the old chain stayed there: test coins don't carry over/);
  const c = m.movedWords("eCash", "1 March", null, false);
  assert.match(c, /stayed there and don't carry over\. Your wallet keeps its keys and addresses\.$/);
});
check("the day reads as a date", () => assert.equal(m.movedDay(T), "29 November"));

console.log(`moved: ${n} checks passed`);
