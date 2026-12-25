// How long a deposit waits before it can be spent (src/lib/deposit.ts: coinbaseMaturity, blocksToSpend, afterBlocks),
// checked without a browser.
//
//   npm run check:maturity
//
// Fails if a node before v1.2.11 isn't read as 1 block, v1.2.11 or later (or a later major or minor) as 6, a string
// with no FreeBank version as unknown, or if the blocks left or their words are off. Also the wait before the credit
// and after it: Home's line for a deposit made in the app (each state, the amount less FreeBank's fee), the countdown
// when every coin arriving is a deposit or a cancelled withdrawal's refund (N, block or blocks, what is arriving by
// how many of each, how long N blocks take at each network's pace; the refund label the same as withdraw.rs's and
// the receipts'), and that coins not yet spendable aren't Confirmed (src/lib/receipts.ts: isConfirmed). And that when
// the amounts on their way move, Home's card has the list read again at once, quietly (pendingMoved), so the list
// doesn't say "No transactions yet" under a deposit arriving; and that a new list has the card read them again. And
// that Home's refresh button sits above the card's lines, so a click on its centre isn't lost.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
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
const rOut = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/receipts.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(here, "..", "node_modules")],
});
const r = await import("data:text/javascript," + encodeURIComponent(rOut.outputFiles[0].text));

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

// Before the credit: Home's balance card, for a deposit made in the app.
const dep = (state, sats = 100_000_000, txid = "aa") => ({ txid, sats, fee: 500, address: "X", time: 0, state, confirmations: 0 });
check("a deposit not yet credited is on its way, less FreeBank's fee; credited or failed is not", () => {
  const w = m.depositsOnWay([dep("signed", 1e8, "a"), dep("sent", 1e8, "b"), dep("confirmed", 2e8, "c"), dep("credited", 1e8, "d"), dep("failed", 1e8, "e")]);
  assert.deepEqual(w, [
    { txid: "a", sats: 99_999_000, inBlock: false },
    { txid: "b", sats: 99_999_000, inBlock: false },
    { txid: "c", sats: 199_999_000, inBlock: true },
  ]);
  assert.deepEqual(m.depositsOnWay([dep("sent", 500)]), [{ txid: "aa", sats: 0, inBlock: false }]);
});
check("words: a deposit on its way, before and in an eCash block", () => {
  assert.equal(m.onWayLine({ txid: "a", sats: 1, inBlock: false }, "x"), "deposit on its way: waiting for an eCash block, then a FreeBank block");
  assert.equal(
    m.onWayLine({ txid: "a", sats: 1, inBlock: true }, "usually 10 to 40 minutes"),
    "deposit on its way: in an eCash block, waiting for a FreeBank block (usually 10 to 40 minutes)",
  );
});
// After it: when every coin arriving is a deposit or a refund, a countdown to the last of them (N = maturity + 1 - depth).
const row = (amount, label, confirmations = 1, category = "immature") => ({ category, amount, label, confirmations });
const EASY = [10, 40];
const TEN = [10, 10];
check("how long N blocks take on easynet (10 to 40 minutes a block)", () => {
  assert.deepEqual([1, 2, 3, 4, 5, 6].map((n) => m.blocksWait(n, EASY)), [
    "usually 10 to 40 minutes",
    "usually 20 to 80 minutes",
    "usually 30 minutes to 2 hours",
    "usually 40 to 160 minutes",
    "usually 50 to 200 minutes",
    "usually 1 to 4 hours",
  ]);
});
check("how long N blocks take on mainnet (about ten minutes a block)", () => {
  assert.deepEqual([1, 2, 3, 4, 5, 6, 12].map((n) => m.blocksWait(n, TEN)), [
    "about 10 minutes",
    "about 20 minutes",
    "about 30 minutes",
    "about 40 minutes",
    "about 50 minutes",
    "about an hour",
    "about 2 hours",
  ]);
});
check("each network's 6 blocks read as its own six_blocks_wait (src-tauri/src/network.rs)", () => {
  const rs = readFileSync(path.resolve(here, "..", "src-tauri/src/network.rs"), "utf8");
  const nets = [...rs.matchAll(/pub static (\w+): Network = Network \{([\s\S]*?)\n\};/g)];
  assert.ok(nets.length >= 3, `networks found: ${nets.length}`);
  for (const [, name, body] of nets) {
    const pace = /block_minutes: \((\d+), (\d+)\)/.exec(body);
    const six = /six_blocks_wait: "([^"]*)"/.exec(body);
    assert.ok(pace && six, `${name}: block_minutes and six_blocks_wait`);
    assert.equal(m.blocksWait(6, [Number(pace[1]), Number(pace[2])]), six[1], name);
  }
});
check("one deposit counts down: N = maturity + 1 - depth, and 'block' at 1", () => {
  const one = (c, mat = 6, pace = EASY) => m.arrivingLine([row(0.99999, "sidechain", c), row(5, "", 9, "receive")], 99_999_000, mat, pace);
  assert.equal(one(1), "arriving: a deposit, spendable in 6 more FreeBank blocks (usually 1 to 4 hours)");
  assert.equal(one(5), "arriving: a deposit, spendable in 2 more FreeBank blocks (usually 20 to 80 minutes)");
  assert.equal(one(6), "arriving: a deposit, spendable in 1 more FreeBank block (usually 10 to 40 minutes)");
  assert.equal(one(1, 1), "arriving: a deposit, spendable in 1 more FreeBank block (usually 10 to 40 minutes)", "a node before v1.2.11");
  assert.equal(one(1, null), "arriving: a deposit, not spendable yet", "maturity unknown");
  assert.equal(one(1, 6, TEN), "arriving: a deposit, spendable in 6 more FreeBank blocks (about an hour)", "mainnet");
  assert.equal(one(5, 6, TEN), "arriving: a deposit, spendable in 2 more FreeBank blocks (about 20 minutes)", "mainnet");
});
check("more than one deposit: all spendable in the largest N", () => {
  const rows = [row(0.5, "sidechain", 5), row(0.25, "sidechain", 2)];
  assert.equal(m.arrivingLine(rows, 75_000_000, 6, EASY), "arriving: deposits, all spendable in 5 more FreeBank blocks (usually 50 to 200 minutes)");
});
check("a refund counts down as a deposit does, under its own name, in the deposit countdown's time words", () => {
  const one = (c, mat = 6) => m.arrivingLine([row(1.0001, m.REFUND_LABEL, c), row(5, "", 9, "receive")], 100_010_000, mat, EASY);
  assert.equal(one(1), "arriving: a cancelled withdrawal's refund, spendable in 6 more FreeBank blocks (usually 1 to 4 hours)");
  assert.equal(one(6), "arriving: a cancelled withdrawal's refund, spendable in 1 more FreeBank block (usually 10 to 40 minutes)");
  assert.equal(one(1, null), "arriving: a cancelled withdrawal's refund, not spendable yet", "maturity unknown");
  const two = [row(0.5, m.REFUND_LABEL, 4), row(0.25, m.REFUND_LABEL, 2)];
  assert.equal(m.arrivingLine(two, 75_000_000, 6, EASY), "arriving: cancelled withdrawals' refunds, all spendable in 5 more FreeBank blocks (usually 50 to 200 minutes)");
});
check("deposits and refunds together: each counted, both or all spendable in the largest N", () => {
  const line = (rows, sats) => m.arrivingLine(rows, sats, 6, EASY);
  assert.equal(line([row(0.5, "sidechain", 3), row(0.1, m.REFUND_LABEL, 2)], 60_000_000),
    "arriving: a deposit and a refund, both spendable in 5 more FreeBank blocks (usually 50 to 200 minutes)");
  assert.equal(line([row(0.5, "sidechain"), row(0.2, "sidechain"), row(0.1, m.REFUND_LABEL, 3)], 80_000_000),
    "arriving: deposits and a refund, all spendable in 6 more FreeBank blocks (usually 1 to 4 hours)");
  assert.equal(line([row(0.5, "sidechain", 6), row(0.1, m.REFUND_LABEL, 6), row(0.2, m.REFUND_LABEL, 6)], 80_000_000),
    "arriving: a deposit and refunds, all spendable in 1 more FreeBank block (usually 10 to 40 minutes)");
  assert.equal(line([row(0.5, "sidechain", 2), row(0.2, "sidechain", 4), row(0.1, m.REFUND_LABEL, 3), row(0.2, m.REFUND_LABEL, 5)], 100_000_000),
    "arriving: deposits and refunds, all spendable in 5 more FreeBank blocks (usually 50 to 200 minutes)");
});
check("the refund label is withdraw.rs's, and the receipts call it a refund", () => {
  const rs = readFileSync(path.resolve(here, "..", "src-tauri/src/withdraw.rs"), "utf8");
  assert.equal(/pub const REFUND_LABEL: &str = "([^"]*)";/.exec(rs)?.[1], m.REFUND_LABEL);
  assert.equal(r.coinKind("immature", 1, m.REFUND_LABEL), "refund");
});
check("anything else arriving keeps the line's own words", () => {
  assert.equal(m.arrivingLine([row(0.5, "sidechain"), row(0.1, "")], 60_000_000, 6, EASY), null, "a won block's fees");
  assert.equal(m.arrivingLine([row(0.5, m.REFUND_LABEL), row(0.1, "")], 60_000_000, 6, EASY), null, "a refund and a won block's fees");
  assert.equal(m.arrivingLine([row(0.5, m.REFUND_LABEL)], 80_000_000, 6, EASY), null, "a refund, and more arriving than Home's rows show");
  assert.equal(m.arrivingLine([row(0.5, "sidechain"), row(0, "")], 50_000_000, 6, EASY) !== null, true, "a won block with no fees adds nothing");
  assert.equal(m.arrivingLine([row(0.5, "sidechain")], 80_000_000, 6, EASY), null, "more arriving than Home's rows show");
  assert.equal(m.arrivingLine([row(0.5, "sidechain", 7, "generate")], 50_000_000, 6, EASY), null, "spendable already");
  assert.equal(m.arrivingLine([], 50_000_000, 6, EASY), null);
});
check("Confirmed at 3, but coins a block paid only once they can be spent", () => {
  assert.equal(r.isConfirmed(2, false), false);
  assert.equal(r.isConfirmed(3, false), true);
  assert.equal(r.isConfirmed(3, true), false);
  assert.equal(r.isConfirmed(6, true), false);
  assert.equal(r.isConfirmed(7, false), true);
});
check("the amounts on their way move: the list is read again at once, quietly", () => {
  const p = (unconfirmed, immature) => ({ unconfirmed, immature });
  assert.equal(m.pendingMoved(null, p(0, 199_999_000)), false, "the first read: the list is read with it anyway");
  const k = m.pendingKey(p(0, 0));
  assert.equal(m.pendingMoved(k, p(0, 0)), false);
  assert.equal(m.pendingMoved(k, p(0, 199_999_000)), true, "a deposit's coins arrive");
  assert.equal(m.pendingMoved(k, p(50_000_000, 0)), true, "a payment on its way in");
  assert.equal(m.pendingMoved(m.pendingKey(p(0, 199_999_000)), p(0, 0)), true, "spendable now");
  const card = readFileSync(path.resolve(here, "..", "src/components/BalanceCard.svelte"), "utf8");
  assert.match(card, /pending = await getPending\(\);\s*if \(pendingMoved\(lastPending, pending\)\) void onRefresh\(true\);\s*lastPending = pendingKey\(pending\);/);
  assert.match(card, /\$: balance, transactions, loadPending\(\);/, "and the card follows a list that moved first");
  const app = readFileSync(path.resolve(here, "..", "src/App.svelte"), "utf8");
  assert.match(app, /<BalanceCard [^>]*onRefresh=\{refresh\}/);
  assert.match(app, /async function refresh\(quiet = false\) \{/, "refresh(true) says nothing on a failure");
});
check("Home's refresh takes a click on its centre", () => {
  // v0.7.26: the label after it has an opacity, which paints it as a layer of its own over the button's lower left,
  // centre included, so a click there did nothing and the list waited for the 20 s read.
  const card = readFileSync(path.resolve(here, "..", "src/components/BalanceCard.svelte"), "utf8");
  const at = card.indexOf("  .refresh-btn {");
  assert.ok(at > 0, "the button's rule");
  const rule = card.slice(at, card.indexOf("}", at));
  assert.match(rule, /position: absolute;/);
  const z = Number(/z-index: (\d+);/.exec(rule)?.[1]);
  assert.ok(z >= 1 && z < 40, "above the card's lines, under every dialog (40 up)");
  assert.match(card, /<button class="refresh-btn" on:click=\{handleRefresh\}/);
});

console.log(`maturity: ${n} checks passed`);
