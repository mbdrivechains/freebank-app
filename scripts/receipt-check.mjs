// A receipt's mark and verb match the row it opens from (src/lib/receipts.ts: coinKind, receiptWay, receiptMark,
// receiptVerb; src/lib/send.ts: describeTx), checked without a browser.
//
//   npm run check:receipt
//
// Fails if a payment that came in, a deposit from eCash or a withdrawal's refund doesn't read "↓" and "received", a won
// block "★" and "received", or anything this wallet sent (a move to its own address included) "↑" and "sent"; if
// confirmed, replaced or missing marks change; if Home's row and the receipt stop going by the same coinKind; or if
// the receipts the app makes itself stop being "sent". Also coins a block paid that can't be spent yet: their receipt
// shows the row's own "Spendable after N more blocks" under the steps (src/lib/deposit.ts: spendableLine) and ends its
// steps with Spendable, open until they can be spent; the line goes then. And the receipt's headline names it as the
// row does (kindName): "Deposit from eCash · 1.99999000 sECX", "Won FreeBank block · no fees", not "Received …"; the
// desktop's receipt reads its transaction through the app's own command, which labels a restored wallet's deposits.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const load = async (file) => {
  const out = buildSync({
    entryPoints: [path.resolve(here, "..", file)],
    bundle: true,
    format: "esm",
    write: false,
    logLevel: "error",
    nodePaths: [path.resolve(here, "..", "node_modules")],
  });
  return import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));
};
const r = await load("src/lib/receipts.ts");
const s = await load("src/lib/send.ts");
const d = await load("src/lib/deposit.ts");
const src = (f) => readFileSync(path.resolve(here, "..", f), "utf8");

let n = 0;
const check = (name, f) => {
  try {
    f();
  } catch (e) {
    console.error(`receipt: FAILED: ${name}`);
    throw e;
  }
  n++;
};

// A gettransaction answer, as FreeBank's node gives it.
const tx = (amount, details, more = {}) => ({ txid: "ab".repeat(32), amount, confirmations: 0, time: 1767000000, details, ...more });

check("each row kind, as Home's and History's rows name them", () => {
  assert.equal(r.coinKind("receive", 1), "received");
  assert.equal(r.coinKind("send", -1), "sent");
  assert.equal(r.coinKind("immature", 2, "sidechain"), "deposit");
  assert.equal(r.coinKind("generate", 2, "sidechain"), "deposit");
  assert.equal(r.coinKind("immature", 2, "withdrawal refund"), "refund");
  assert.equal(r.coinKind("generate", 0.001), "won", "a won block's fees");
  assert.equal(r.coinKind("generate", 0), "won", "a won block with no fees");
  assert.equal(r.coinKind("orphan", 0), "won", "a won block not kept");
  assert.equal(r.coinKind("immature", 0, "sidechain"), "won", "nothing paid: not a deposit");
});

check("the mark: the row's own until confirmed, then ✓; ! when replaced or missing", () => {
  assert.equal(r.receiptMark("sent", false, false), "↑");
  assert.equal(r.receiptMark("received", false, false), "↓");
  assert.equal(r.receiptMark("won", false, false), "★");
  for (const w of ["sent", "received", "won"]) {
    assert.equal(r.receiptMark(w, true, false), "✓");
    assert.equal(r.receiptMark(w, false, true), "!");
  }
  assert.equal(r.receiptVerb("sent"), "sent");
  assert.equal(r.receiptVerb("received"), "received");
  assert.equal(r.receiptVerb("won"), "received");
});

check("History's details: a payment that came in, a deposit and a refund are received", () => {
  const pay = s.describeTx(tx(0.5, [{ category: "receive", amount: 0.5, address: "XA" }]), []);
  assert.equal(pay.way, "received");
  assert.match(pay.what, /^Received /);
  const dep = s.describeTx(tx(1.99999, [{ category: "immature", amount: 1.99999, address: "XB", label: "sidechain" }]), []);
  assert.equal(dep.way, "received");
  const later = s.describeTx(tx(1.99999, [{ category: "generate", amount: 1.99999, address: "XB", label: "sidechain" }]), []);
  assert.equal(later.way, "received", "and still once spendable");
  const refund = s.describeTx(tx(3, [{ category: "immature", amount: 3, address: "XC", label: "withdrawal refund" }]), []);
  assert.equal(refund.way, "received");
  const notes = s.describeTx(tx(0.00001, [{ category: "receive", amount: 0.00001, address: "XD" }]), []);
  assert.equal(notes.way, "received", "notes paid in: the coin that carries them came in");
});

check("History's details: a won block is ★", () => {
  assert.equal(s.describeTx(tx(0.0002, [{ category: "immature", amount: 0.0002, address: "XE" }]), []).way, "won");
  assert.equal(s.describeTx(tx(0, [{ category: "generate", amount: 0, address: "XE" }]), []).way, "won");
  assert.equal(s.describeTx(tx(0, [{ category: "orphan", amount: 0, address: "XE" }]), []).way, "won");
});

check("History's details: a send, and a move to this wallet's own address, are sent", () => {
  const sent = s.describeTx(tx(-1, [{ category: "send", amount: -1, address: "XF" }], { fee: -0.0000022 }), []);
  assert.equal(sent.way, "sent");
  assert.match(sent.what, /^Sent /);
  const self = s.describeTx(
    tx(-0.0000022, [{ category: "send", amount: -1, address: "XG" }, { category: "receive", amount: 1, address: "XG" }], { fee: -0.0000022 }),
    [],
  );
  assert.equal(self.way, "sent", "this wallet sent it and paid its fee");
});

check("the receipt's headline names it as its row does", () => {
  assert.equal(r.kindName("deposit", "immature"), "Deposit from eCash");
  assert.equal(r.kindName("refund", "generate"), "Withdrawal cancelled: refund");
  assert.equal(r.kindName("won", "generate", 812), "Won FreeBank block 812");
  assert.equal(r.kindName("won", "generate"), "Won FreeBank block", "no number from the node");
  assert.equal(r.kindName("won", "orphan", 812), "Won block, not kept");
  assert.equal(r.kindName("received", "receive"), "Received");
  assert.equal(r.kindName("sent", "send"), "Sent");
  const what = (details, amount = 0) => s.describeTx(tx(amount, details), []).what;
  const T = "sECX";
  assert.equal(what([{ category: "immature", amount: 1.99999, label: "sidechain" }]), `Deposit from eCash · 1.99999000 ${T}`,
    "gettransaction's own amount is 0 until spendable: the detail's");
  assert.equal(what([{ category: "generate", amount: 1.99999, label: "sidechain" }], 1.99999), `Deposit from eCash · 1.99999000 ${T}`);
  assert.equal(what([{ category: "immature", amount: 3, label: "withdrawal refund" }]), `Withdrawal cancelled: refund · 3.00000000 ${T}`);
  assert.equal(what([{ category: "generate", amount: 0 }]), "Won FreeBank block · no fees");
  assert.equal(what([{ category: "immature", amount: 0.0002 }]), `Won FreeBank block · 0.00020000 ${T}`);
  assert.equal(what([{ category: "orphan", amount: 0.0002 }]), `Won block, not kept · 0.00020000 ${T}`);
  assert.equal(what([{ category: "orphan", amount: 0 }]), "Won block, not kept · no fees");
  assert.equal(what([{ category: "receive", amount: 0.5, address: "XA" }], 0.5), `Received 0.50000000 ${T}`, "a payment: as before");
  const item = src("src/components/TransactionItem.svelte");
  assert.match(item, /\$: kind = kindName\(k, tx\.category, tx\.blockheight\);/, "the row's name is the same function's");
  assert.match(item, /<div class="tx-type">\{kind\}<\/div>/);
  const api = src("src/lib/api.ts");
  const get = api.slice(api.indexOf("async getTransaction("), api.indexOf("async getTransaction(") + 300);
  assert.match(get, /if \(isTauri\) return tauriInvoke\('get_transaction', \{ txid \}\)/, "a restored wallet's deposits labelled");
});

check("the receipt, the row and the details go by the same names", () => {
  const item = src("src/components/TransactionItem.svelte");
  assert.match(item, /\$: k = coinKind\(tx\.category, tx\.amount, tx\.label\);/, "Home's row");
  assert.match(item, /\{won \? "★" : isReceive \? "↓" : "↑"\}/);
  const rc = src("src/components/TxReceipt.svelte");
  assert.match(rc, /export let way: ReceiptWay = "sent";/, "a receipt the app makes is sent");
  assert.match(rc, /\{receiptMark\(way, confirmed, replaced \|\| missing\)\}/);
  assert.match(rc, /<strong>\{status\}<\/strong> · \{verb\} \{span\(now - sentAt\)\} ago/);
  assert.match(rc, /<span class="rc-lbl">\{verb === "sent" \? "Sent" : "Received"\}<\/span>/);
  assert.doesNotMatch(rc, /· sent \{span/, "no fixed \"sent\"");
  const sr = src("src/components/SendReceipt.svelte");
  assert.match(sr, /export let way: ReceiptWay = "sent";/);
  assert.match(sr, /<TxReceipt [^>]*\{way\}/);
  assert.match(src("src/components/TxDetails.svelte"), /way=\{view\.way\}/, "History's details pass it");
  assert.doesNotMatch(src("src/App.svelte"), /<SendReceipt[^>]*way=/, "the app's own receipts stay sent");
});

check("coins a block paid, not yet spendable: the row's line, on the row and under the receipt's steps", () => {
  assert.equal(d.spendableLine(3, 6), "Spendable after 4 more blocks", "a deposit's receipt at 3 conf");
  assert.equal(d.spendableLine(1, 6), "Spendable after 6 more blocks");
  assert.equal(d.spendableLine(6, 6), "Spendable after the next block");
  assert.equal(d.spendableLine(3, null), "Not spendable yet", "the node's maturity not read yet");
  const item = src("src/components/TransactionItem.svelte");
  assert.match(item, /\{#if tx\.category === "immature" && tx\.amount > 0\}<div class="tx-date">\{spendableLine\(tx\.confirmations, \$maturity\)\}<\/div>\{\/if\}/);
  const rc = src("src/components/TxReceipt.svelte");
  const steps = rc.slice(rc.indexOf('<ol class="rc-steps"'), rc.indexOf("{#if missedTo !== null"));
  assert.match(steps, /\{#if immature\}\s*<p class="hint rc-note" data-testid="receipt-spendable">\{spendableLine\(confirmations, \$maturity\)\}<\/p>\s*\{\/if\}/, "only while immature");
  assert.match(steps, /\{#if blockPaid\}\s*<li class:done=\{!immature\} class:next=\{immature && confirmations >= CONFIRMED_AT\}/, "Spendable stays open until then");
  assert.match(steps, /<span class="rc-lbl">Spendable<\/span>/);
  assert.match(steps, /--cols: \{STEPS\.length \+ 1 \+ \(blockPaid \? 1 : 0\)\}/);
  assert.match(rc, /immature = details\.some\(\(d\) => d\?\.category === "immature" && Number\(d\.amount\) > 0\);/);
  assert.match(rc, /blockPaid = immature \|\| details\.some\(\(d\) => d\?\.category === "generate" && Number\(d\.amount\) > 0\);/);
  assert.equal(r.isConfirmed(3, true), false, "3 conf, not spendable: not Confirmed");
  assert.equal(r.isConfirmed(7, false), true);
});

console.log(`receipt: ${n} checks passed`);
