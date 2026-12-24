// Both nodes due an update (src/lib/ecashFirst.ts, v0.7.23, ux's walk of v0.7.22), checked without a browser.
//
//   npm run check:ecash
//
// The app doesn't start its own eCash node while a newer release of it waits, and FreeBank's node can't start without
// it. Fails if:
//   1. the red box's Update (on the start screen, or the Node tab's off it) doesn't update the eCash node first when it
//      waits, or the box doesn't say so;
//   2. a start refused for the eCash node shows the waiting words ("Warming up", "This can take a few minutes") or the
//      refusal's "update it in Settings" line, in place of "Update needed" and that node's Update;
//   3. once the eCash node's update ends (here or in Settings › Network), FreeBank's node isn't started, or the box's
//      update ends by only watching;
//   4. "Start them" shows while a newer eCash node waits;
//   5. once the eCash node's update ends (the box's, the Node tab's or the set-up card's), the alerts aren't read again,
//      so "Your eCash node has an update" stays on Home until the next minute's check.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "..");
const out = buildSync({
  entryPoints: [path.resolve(root, "src/lib/ecashFirst.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(root, "node_modules")],
});
const m = await import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));
const src = (f) => readFileSync(path.resolve(root, f), "utf8");

let n = 0;
const check = async (name, f) => {
  try {
    await f();
  } catch (e) {
    console.error(`ecash: FAILED: ${name}`);
    throw e;
  }
  n++;
};

// stack.rs start_inner's refusal, as it reads.
const REFUSAL = "FreeBank has a newer eCash node (easynet-4.3): update it in Settings, Network.";
const own = (o = {}) => ({
  installed: "easynet-4.2",
  update: "easynet-4.3",
  in_use: true,
  node_up: false,
  enforcer_up: false,
  snapshot_pending: null,
  ...o,
});
const prog = (o = {}) => ({ running: false, done: false, stage: "", bytes: 0, total: null, error: null, snapshot: null, ...o });

/** The body of `name`'s function in a component, up to the next function at the same indent. */
function body(text, start) {
  const i = text.indexOf(start);
  assert.ok(i >= 0, `no ${start}`);
  const j = text.indexOf("\n  async function ", i + start.length);
  const k = text.indexOf("\n  function ", i + start.length);
  const end = Math.min(...[j, k].filter((x) => x > 0));
  return text.slice(i, end);
}
const before = (text, a, b, what) => {
  const i = text.indexOf(a);
  const j = text.indexOf(b);
  assert.ok(i >= 0 && j >= 0 && i < j, `${what}: "${a}" before "${b}"`);
};

const setup = src("src/components/Setup.svelte");

// ---- 1. Both due: the eCash node first.
await check("1. a newer eCash node the app uses is due", () => {
  assert.equal(m.ecashDue(own()), true);
  assert.equal(m.ecashDue(own({ update: null })), false);
  assert.equal(m.ecashDue(own({ installed: null })), false);
  assert.equal(m.ecashDue(own({ in_use: false })), false, "another computer's node in use: its own isn't touched");
  assert.equal(m.ecashDue(null), false);
});
await check("1. the start screen's update runs the eCash node's first, then FreeBank's", () => {
  const f = body(setup, "export async function updateForNewChain()");
  before(f, "ecashDue(own)", "updateEcash(", "updateForNewChain");
  before(f, "updateEcash(", "node.updateStart()", "updateForNewChain");
});
await check("1. the Node tab's update (the box's, off the start screen) runs the eCash node's first", () => {
  const f = body(src("src/components/NodeStatus.svelte"), "async function startUpdate()");
  before(f, "ecashDue(own)", "updateEcash(", "startUpdate");
  before(f, "updateEcash(", "node.updateStart()", "startUpdate");
});
await check("1. the red box names both and says the eCash node goes first", () => {
  const box = src("src/components/NodeAlerts.svelte");
  assert.match(box, /both \? "Update both nodes"/);
  assert.match(box, /\$ecashUpdating \? "Updating the eCash node…"/);
  assert.match(box, /The button updates the eCash node\s+first, then the FreeBank node\./);
  assert.match(box, /ecashTag = ecashDue\(own\) \? own\.update : null/);
});
await check("1. updateEcash installs, follows the install to its end, and says its error", async () => {
  const calls = [];
  const api = (seq) => ({
    install: async () => calls.push("install"),
    progress: async () => seq.shift() ?? prog({ done: true }),
  });
  const seen = [];
  await m.updateEcash((p) => seen.push(p.stage), api([prog(), prog({ running: true, stage: "unpack" }), prog({ done: true })]), 0);
  assert.deepEqual(calls, ["install"]);
  assert.deepEqual(seen, ["unpack", ""]);
  calls.length = 0;
  await m.updateEcash(() => {}, api([prog({ running: true }), prog({ done: true })]), 0);
  assert.deepEqual(calls, [], "an update already under way (Settings') is followed, not started again");
  await assert.rejects(m.updateEcash(() => {}, api([prog(), prog({ error: "Couldn't download it." })]), 0), (e) => e === "Couldn't download it.");
  await assert.rejects(m.updateEcash(() => {}, api([prog(), prog()]), 0), (e) => typeof e === "string" && e.length > 0);
});

// ---- 2. A refused start: "Update needed" and the eCash node's Update, never the waiting words.
await check("2. the refusal is recognised, from a start or from the box's update", () => {
  assert.equal(m.ecashRefused(REFUSAL), true);
  assert.equal(m.ecashRefused("", REFUSAL), true);
  assert.equal(m.ecashRefused("", "", null), false);
  assert.equal(m.ecashRefused("FreeBank's eCash node hasn't loaded its snapshot yet."), false);
});
await check("2. what the start screen shows", () => {
  const v = (o) => m.startView({ needs: false, newChain: false, startError: "", updateError: "", ...o });
  assert.equal(v({ startError: REFUSAL }), "ecash");
  assert.equal(v({ updateError: REFUSAL }), "ecash", "ux's 721: the box's update ended in the refusal");
  assert.equal(v({ needs: true, startError: REFUSAL }), "boxed", "both due: the box's Update does both");
  assert.equal(v({ needs: true, updateError: REFUSAL }), "boxed");
  assert.equal(v({ needs: true }), "boxed");
  assert.equal(v({ needs: true, newChain: true, startError: "x started a new chain on y" }), "boxed");
  assert.equal(v({ needs: true, startError: "Port 1 is in use." }), "starting", "another error stays in sight");
  assert.equal(v({}), "starting");
});
await check("2. the refusal's Settings line isn't shown as an error", () => {
  assert.equal(m.shownError(REFUSAL), "");
  assert.equal(m.shownError("Couldn't download it."), "Couldn't download it.");
});
await check("2. the start screen: the waiting words and the card only when starting", () => {
  const s = setup.slice(setup.indexOf('{:else if screen === "syncing"}'));
  assert.match(s, /<h2>\{boxed \|\| ecashWaits \? "Update needed"/);
  // The lede: "This can take a few minutes" only after the boxed and eCash branches.
  before(s, "{:else if ecashWaits}", "This can take a few minutes", "the lede");
  // The card with "Warming up": in the branch after the eCash one, which isn't taken while it shows.
  before(s, "{#if ecashWaits}", "{:else if !boxed}", "the card");
  before(s, "{:else if !boxed}", '"Warming up"', "the card");
  assert.match(s, /data-testid="own-stack-update-go">Update to \{own\.update\}/);
  // The start error box: only when starting; the box's progress line drops the refusal.
  assert.match(s, /\{#if startError && startShows === "starting"\}/);
  assert.match(s, /shownError\(chainUpdError\) \|\| \(\$ecashUpdating/);
});

// ---- 3. Once the eCash node's update ends, FreeBank's node starts.
await check("3. a refused start goes ahead once the newer node is in place", () => {
  assert.equal(m.ecashInPlace(own({ installed: "easynet-4.3", update: null, node_up: true }), prog({ done: true })), true);
  assert.equal(m.ecashInPlace(own(), prog()), false, "still waiting");
  assert.equal(m.ecashInPlace(own({ update: null }), prog({ running: true })), false, "its update hasn't ended");
  assert.equal(m.ecashInPlace(own({ installed: null, update: null }), null), false);
  assert.equal(m.ecashInPlace(null, null), false);
});
await check("3. the start screen's watch starts FreeBank's node then, and the box's update ends with a start", () => {
  const w = body(setup, "function watchNode()");
  before(w, "ecashRefused(startError, chainUpdError)", "ecashInPlace(own, p)) startNode()", "watchNode");
  const f = body(setup, "export async function updateForNewChain()");
  const done = f.slice(f.lastIndexOf("checkForUpdate(true);"));
  assert.match(done, /startNode\(\);/);
  assert.doesNotMatch(done, /watchNode\(\);/);
  assert.match(setup, /check\(ecashDue\(own\)\);/, "back from Settings with the eCash update due: setup carries on");
  const st = body(setup, "async function startNode()");
  assert.match(st, /if \(ecashRefused\(chainUpdError\)\) chainUpdError = "";/, "the pink line goes");
});

// ---- 4. No "Start them" while a newer node waits.
await check("4. Start them only when a start can work", () => {
  assert.equal(m.canStartThem(own({ update: null })), true);
  assert.equal(m.canStartThem(own()), false);
  assert.equal(m.canStartThem(own({ update: null, node_up: true, enforcer_up: true })), false);
  assert.equal(m.canStartThem(own({ update: null, snapshot_pending: "s1" })), false);
});
await check("4. Settings › Network and Home ask canStartThem", () => {
  assert.match(src("src/components/NetworkCard.svelte"), /\{#if canStartThem\(own\)\}\s*<button class="secondary" on:click=\{\(\) => run\(stack\.start\)\}/);
  const alert = src("src/components/StackAlert.svelte");
  assert.match(alert, /\$: startable = !!own && canStartThem\(own\);/);
  assert.match(alert, /\{#if startable\}\s*<span class="row-actions">/);
});

// ---- 5. The eCash node's update alert goes when its update ends.
await check("5. the box's update reads the alerts again once the eCash node's update ends", () => {
  const f = body(setup, "export async function updateForNewChain()");
  before(f, "updateEcash(", "checkNodeAlerts()", "updateForNewChain");
  before(f, "checkNodeAlerts()", "node.updateStart()", "updateForNewChain");
  const ns = body(src("src/components/NodeStatus.svelte"), "async function startUpdate()");
  before(ns, "updateEcash(", "checkNodeAlerts()", "startUpdate");
  before(ns, "checkNodeAlerts()", "} catch (e)", "startUpdate: only when the update worked");
});
await check("5. the set-up card's update reads the alerts again when it's done", () => {
  const f = body(setup, "function watchOwn()");
  assert.match(f, /if \(ownProg\.done\) \{[^}]*checkNodeAlerts\(\);[^}]*check\(\);/);
});

await check("the eCash install's stage in words", () => {
  assert.equal(m.stackStepWords(prog({ running: true, stage: "download-node", bytes: 1e6, total: 2e6 })), "Download the eCash node: 1.0 of 2.0 MB");
  assert.equal(m.stackStepWords(prog({ running: true, stage: "unpack" })), "Unpack…");
  assert.equal(m.stackStepWords(prog({ stage: "unpack" })), "");
  assert.equal(m.stackStepWords(null), "");
});

console.log(`ecash: ${n} checks passed`);
