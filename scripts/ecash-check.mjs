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
//      so "Your eCash node has an update" stays on Home until the next minute's check;
//   6. the box's update ends before the update check has the new release, so it offers the update just done;
//   7. an eCash update in setup's Settings › Network leaves an installed FreeBank waiting for "Back to setup";
//   8. the red box doesn't say the eCash node's step (and block count) while it updates, or says it twice on a screen;
//   9. the start screen says what it doesn't offer: the needs-both hint without Stop them, or setup's missing Node tab;
//      "Stop FreeBank and go back" after a start that started nothing;
//  10. the eCash node screen offers Continue for the app's own node found running while its newer release waits,
//      where the start is refused, in place of saying an update is needed and offering it;
//  11. the refused start's own Update clears the refusal as it begins, so while the eCash node downloads the screen
//      says FreeBank is warming up, with no step line and no Back; or Back pressed then doesn't follow the update
//      (also while the old pair still stops and is found);
//  12. the set-up card, with the app's own old eCash node still running and its enforcer refused while a newer release
//      waits, says the node is catching up and setup goes on by itself (it never does), in place of the Update;
//  13. the eCash node screen's checklist keeps its green dots while the node's update stops them, in place of the
//      update's steps (as the set-up card lists them);
//  14. a catch-up count says "block 6,430 of 6,430" before the node knows of any newer block (it reads as caught up);
//  15. once the eCash node's update ends, the screen shows the card from before it ran (its greyed Update) while setup
//      looks again, in place of the finished steps;
//  16. the eCash node screen says "This computer doesn't have them running yet" while the app's own eCash node runs, or
//      puts "a" before a network's name that wants "an" ("a easynet").
//  17. the set-up card of an installed eCash node heads "Let FreeBank set it up" and says what setting it up downloads,
//      or says "FreeBank goes on by itself" while its enforcer isn't running, with no Start.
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
const netOut = buildSync({
  entryPoints: [path.resolve(root, "src/lib/network.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(root, "node_modules")],
});
const net = await import("data:text/javascript," + encodeURIComponent(netOut.outputFiles[0].text));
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
  assert.match(src("src/components/NetworkCard.svelte"), /\{#if canStartThem\(own\)\}\s*<button class="secondary" on:click=\{\(\) => runStack\(stack\.start\)\}/);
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
  assert.match(f, /if \(ownProg\.done\) \{[^}]*checkNodeAlerts\(\);[^}]*check\(\)[.;]/);
});

// ---- 6. The box's update ends only once the update check has the new release.
await check("6. the box's Update stays busy until the update check has answered", () => {
  const f = body(setup, "export async function updateForNewChain()");
  const done = f.slice(f.indexOf("chainUpd = null;"), f.indexOf("startNode();", f.indexOf("chainUpd = null;")));
  assert.ok(done.length > 0, "the update's success branch");
  assert.ok(!/chainBusy = false;[\s\S]*await checkForUpdate\(\);/.test(done) && done.includes("await checkForUpdate();"), "chainBusy goes false after the check, not before");
  before(done, "await checkForUpdate();", "chainBusy = false;", "the success branch");
  assert.ok(!done.includes("await checkForUpdate(true)"), "not the forced read, which waits on GitHub");
});

// ---- 7. An eCash update in setup's Settings: setup carries on at once.
await check("7. Settings › Network says when its update ends, on setup", () => {
  const card = src("src/components/NetworkCard.svelte");
  assert.match(card, /if \(prog\.error\) error = prog\.error;\s*else \{[\s\S]*?await checkNodeAlerts\(\);[\s\S]*?if \(prog\.done\) dispatch\("stackUpdated"\);\s*\}/);
  assert.match(src("src/components/NodeSettings.svelte"), /<NetworkCard \{onSetup\} on:stackRemoved on:stackUpdated[^/]*\/>/);
  assert.match(src("src/components/Setup.svelte"), /<NodeSettings\s+part=\{settingsPart\}\s+onSetup\s/);
  assert.match(setup, /on:stackUpdated=\{ecashUpdatedInSettings\}/);
});
await check("7. setup starts an installed FreeBank at once, from the eCash node screen", () => {
  const f = body(setup, "function ecashUpdatedInSettings()");
  assert.match(f, /if \(screen === "stack" && info\?\.installed\) check\(\);/);
  // check() goes on to the start by itself (auto), and the sync screen's finish still waits for Settings to close.
  assert.match(body(setup, "function watchNode()"), /synced\(prog\) && !settingsOpen/);
});

// ---- 8. The red box says the eCash node's step.
await check("8. updateEcash shares its progress while it runs, and clears it at the end", async () => {
  const now = (s) => {
    let v;
    s.subscribe((x) => (v = x))();
    return v;
  };
  const seenThen = [];
  const api = (seq) => ({ install: async () => {}, progress: async () => seq.shift() ?? prog({ done: true }) });
  await m.updateEcash(() => seenThen.push(now(m.ecashProgress)?.stage), api([prog(), prog({ running: true, stage: "sync", blocks: 5, headers: 9 }), prog({ done: true })]), 0);
  assert.deepEqual(seenThen, ["sync", ""], "each step is shared before the screens hear of it");
  assert.equal(now(m.ecashProgress), null, "cleared once done");
  await assert.rejects(m.updateEcash(() => {}, api([prog(), prog({ running: true, stage: "unpack" }), prog({ error: "No disk." })]), 0));
  assert.equal(now(m.ecashProgress), null, "cleared after an error too");
});
await check("8. the step counts blocks while it catches up, as the set-up card does", () => {
  assert.equal(m.stackStepWords(prog({ running: true, stage: "sync", blocks: 5, headers: 9 })), "Catch up with the chain: block 5 of 9");
  assert.equal(m.stackStepWords(prog({ running: true, stage: "sync", blocks: null, headers: 9 })), "Catch up with the chain: block 0 of 9");
  assert.equal(m.stackStepWords(prog({ running: true, stage: "sync" })), "Catch up with the chain…", "no headers yet: no count");
});
await check("8. the box shows the step under its button while the eCash node updates", () => {
  const box = src("src/components/NodeAlerts.svelte");
  assert.match(box, /\$: ecashStep = \$ecashUpdating \? stackStepWords\(\$ecashProgress\) : "";/);
  assert.match(box, /<\/button><\/p>\s*\{\/if\}\s*\{#if ecashStep\}<p class="hint" data-testid="node-left-behind-step">\{ecashStep\}<\/p>\{\/if\}/);
  assert.ok(!setup.includes("{#if $ecashUpdating && ownProg?.running}"), "not twice on the start screen, under the box");
});

// ---- 9. The start screen offers what it says.
await check("9. the needs-both hint only beside Stop them, and no Node tab on setup", () => {
  const card = src("src/components/NetworkCard.svelte");
  assert.match(card, /\{#if !installing && \(own\.node_up \|\| own\.enforcer_up\)\}\s*<p class="hint" data-testid="stack-needs-both">\{onSetup \? NEEDS_BOTH_SETUP : NEEDS_BOTH\}<\/p>/);
  assert.equal((card.match(/The FreeBank node needs both/g) ?? []).length, 2, "only in the two constants");
  const setupWords = card.match(/const NEEDS_BOTH_SETUP = "([^"]*)";/)?.[1] ?? "";
  assert.ok(setupWords && !setupWords.includes("Node tab"), "setup has no Node tab");
  assert.match(card, /\{#if own\.node_up \|\| own\.enforcer_up\}\s*<button class="secondary" on:click=\{\(\) => runStack\(stack\.stop\)\}/, "Stop them's own condition");
});
await check("9. a start that fails leaves nothing to stop: the link says Back", () => {
  const f = body(setup, "async function startNode()");
  assert.match(f, /catch \(e\) \{\s*startError = String\(e\);[\s\S]*?startedHere = false;\s*\} finally/);
  assert.match(setup, /view\?\.exited \|\| !startedHere \? "← Back" : "← Stop FreeBank and go back"/);
});

// ---- 10. The eCash node screen, its node found running but due an update: the Update, not Continue.
await check("10. setup reads the app's own eCash node when it's found running too", () => {
  const f = body(setup, "async function look(auto: boolean)");
  // Into the screen at once, or kept back while setup goes on straight after an update (item 15).
  assert.match(f, /\} else if \(next\.found && \$network\.stack\) \{(?:\s*\/\/[^\n]*)*\s*const o = await ownStack\.status\(\)\.catch\(\(\) => null\);\s*if \(held\) held\.own = o;\s*else own = o;/);
  assert.match(setup, /\$: foundDue = !!stack\?\.found && ecashDue\(own\);/);
});
await check("10. that screen says the update is needed and offers it; Continue only when it would work", () => {
  const i = setup.indexOf('{:else if screen === "stack"}');
  const hero = setup.slice(i, setup.indexOf("{:else if stack?.found}", i));
  assert.match(hero, /\{#if foundDue && own\}\s*<div class="hero left">\s*<h2>Update needed<\/h2>\s*<p class="lede" data-testid="found-stack-update"><EcashUpdateText \{own\} \/><\/p>/);
  assert.ok(!hero.includes("FreeBank will use this eCash node"), "not the found node's words");
  const j = setup.indexOf("{#if foundDue && own}", i + hero.length);
  assert.ok(j > 0, "the actions' own branch");
  const acts = setup.slice(j, setup.indexOf("{:else if stack?.found}", j));
  assert.match(acts, /^\{#if foundDue && own\}\s*<!--[^>]*-->\s*\{#if !ownStepsShow\}\s*<div class="row-actions">/, "the Update only while no update runs");
  assert.match(acts, /on:click=\{\(\) => installOwn\(true\)\}[^>]*data-testid="found-stack-update-go">Update to \{own\.update\}<\/button>/);
  assert.ok(!acts.includes("goOn(proceed)") && !acts.includes('"Continue"'), "no Continue while the start would be refused");
  assert.match(setup.slice(j + acts.length), /^\{:else if stack\?\.found\}\s*<div class="row-actions">\s*<button on:click=\{\(\) => goOn\(proceed\)\}/);
  // The update's end carries on by itself: watchOwn's check() goes on to the start.
  assert.match(body(setup, "function watchOwn()"), /if \(ownProg\.done\) \{[^}]*check\(\)[.;]/);
});

// ---- 11. The refused start's own Update: its step line and Back stay while it runs.
await check("11. the eCash node's update keeps a refused start's refusal while it runs", () => {
  const f = body(setup, "async function installOwn(resume = false)");
  assert.match(f, /if \(!ecashRefused\(startError\)\) startError = "";/);
  assert.ok(!/^\s*startError = "";/m.test(f), "no bare clear before the update");
  assert.equal(
    m.startView({ needs: false, newChain: false, startError: REFUSAL, updateError: "" }),
    "ecash",
    "the refusal kept: the screen stays on the eCash node's update",
  );
});
await check("11. while it runs, the refused screen says the step and offers Back", () => {
  const i = setup.indexOf('{:else if screen === "syncing"}');
  assert.ok(i > 0, "the start screen");
  const s = setup.slice(i);
  assert.match(s, /^\{:else if screen === "syncing"\}\s*\{#if startedHere \|\| startError\}\s*<button class="link-btn back-link" on:click=\{stopAndGoBack\}/, "Back while the refusal stands");
  assert.match(s, /\{#if ecashWaits\}\s*\{#if ownProg\?\.running\}\s*<p class="hint" data-testid="start-ecash-progress">\{stackStepWords\(ownProg\)\}<\/p>/);
  // The update's own poll ends in check(), which clears the refusal and starts FreeBank's node.
  assert.match(body(setup, "async function look(auto: boolean)"), /stopPolling\(\);\s*startError = "";/);
});
await check("11. Back pressed during the download follows the update and carries on once it's done", () => {
  assert.match(body(setup, "async function stopAndGoBack()"), /await check\(false\);/);
  const f = body(setup, "async function look(auto: boolean)");
  assert.match(f, /const ownInstalling = !next\.found && \$network\.stack \? await ownStack\.progress\(\)/);
  assert.match(f, /if \(p\?\.running\) \{\s*ownProg = p;\s*watchOwn\(\);/, "the running update's step, watched to its end");
  assert.match(f, /!next\.found &&\s*ownStack_ &&\s*!ownInstalling\?\.running/, "the old node isn't started meanwhile");
});
await check("11. Back pressed while the old pair still stops: the found node's screen follows the update too", () => {
  const f = body(setup, "async function look(auto: boolean)");
  const i = f.indexOf("} else if (next.found && $network.stack) {");
  assert.ok(i > 0, "the found branch");
  const found = f.slice(i, f.indexOf("if (!next.found || !auto)", i));
  assert.match(found, /const o = await ownStack\.status\(\)\.catch\(\(\) => null\);/);
  assert.match(found, /const p = await ownStack\.progress\(\)\.catch\(\(\) => null\);\s*if \(p\?\.running\) \{\s*ownProg = p;\s*watchOwn\(\);\s*\}/);
});

// ---- 12. The set-up card with a newer eCash release waiting: Update needed, its old node up or not.
await check("12. the set-up card offers the waiting update whether the old node runs or not", () => {
  assert.match(setup, /\$: ownUpdateWaits = !!own\?\.installed && !!own\.update && !own\.snapshot_pending;/);
  const i = setup.indexOf('data-testid="own-stack"');
  assert.ok(i > 0, "the set-up card");
  const card = setup.slice(i, setup.indexOf('data-testid="remote-stack"', i));
  assert.match(card, /<h3>\{ownUpdateWaits \? "Update needed" : /, "the card says an update is needed");
  assert.match(
    card,
    /\{:else if ownUpdateWaits && own\}[\s\S]*?<p data-testid="own-stack-update"><EcashUpdateText \{own\} \/><\/p>[\s\S]*?data-testid="own-stack-update-go">Update to \{own\.update\}<\/button>/,
  );
  assert.ok(!/\{:else if [^}]*own\.update[^}]*!own\.node_up\}/.test(card), "not only while the old node is stopped");
  before(card, "{:else if ownUpdateWaits && own}", "FreeBank goes on by itself", "the update before the catching-up words");
  before(card, "{:else if ownUpdateWaits && own}", "{:else if own?.installed}", "the update branch first");
});

// ---- 13. The eCash node screen while its update runs: the steps, not the checklist's green dots.
const stages = src("src/components/StackStages.svelte");
await check("13. the found node's screen shows the update's steps in place of the checklist while it runs", () => {
  assert.match(
    setup,
    /\{#if foundDue && own && ownStepsShow && ownProg\}\s*<!--[\s\S]*?-->\s*<StackStages prog=\{ownProg\} testid="found-stack-stages" \/>\s*\{:else if stack && !listOld && \(stack\.found \|\| \(!ownStepsShow && !ownStarting\)\)\}\s*<!--[\s\S]*?-->\s*\{#if advEdited\}/,
  );
  assert.ok(!setup.includes('data-testid="found-stack-progress"'), "not a one-line step beside green dots");
  assert.match(setup, /\$: ownStepsShow = !!ownProg && \(ownProg\.running \|\| \(ownFinishing && ownProg\.done\)\);/);
});
await check("13. the set-up card and that screen share one list of steps", () => {
  assert.match(setup, /\{#if ownStepsShow && ownProg\}\s*<StackStages prog=\{ownProg\} \/>\s*\{#if bigChain && ownProg\.running\}/);
  assert.ok(!setup.includes('<ol class="stack-stages">'), "no second copy");
  assert.match(stages, /\$: now = prog\.done \? stages\.length : stages\.findIndex\(\(\[id\]\) => id === prog\.stage\);/, "all done once it has ended");
  assert.match(stages, /<li class:done=\{i < now\} class:now=\{i === now\}>/);
});

// ---- 14. A catch-up count names the tip only once the node knows of a higher one.
await check("14. the block count leaves out \"of N\" until the node knows of more blocks than it has", () => {
  const n = (x) => x.toLocaleString();
  assert.equal(m.blockOf(6430, 6430), `block ${n(6430)}`, "just started: no newer block known");
  assert.equal(m.blockOf(6430, 8244), `block ${n(6430)} of ${n(8244)}`);
  assert.equal(m.blockOf(8244, 8244), `block ${n(8244)}`, "caught up");
  assert.equal(m.blockOf(null, null), "block 0");
  assert.equal(m.blockOf(5, null), "block 5");
  assert.equal(m.stackStepWords(prog({ running: true, stage: "sync", blocks: 6430, headers: 6430 })), `Catch up with the chain: block ${n(6430)}`);
  assert.equal(m.stackStepWords(prog({ running: true, stage: "sync", blocks: 6430, headers: 8244 })), `Catch up with the chain: block ${n(6430)} of ${n(8244)}`);
});
await check("14. every catch-up count goes through it", () => {
  assert.match(stages, /id === "sync" && prog\.headers\}: \{blockOf\(prog\.blocks, prog\.headers\)\}/, "the steps");
  assert.match(setup, /Your eCash node is catching up: \{blockOf\(own\.blocks, own\.headers\)\}\./, "the set-up card");
  assert.match(src("src/lib/ecashFirst.ts"), /if \(p\.stage === "sync" && p\.headers\) return `\$\{label\}: \$\{blockOf\(p\.blocks, p\.headers\)\}`;/, "the step line");
  // No count of its own left: the old forms put "of" and the tip after the blocks, in markup or a template.
  for (const [f, t] of [["Setup", setup], ["StackStages", stages]]) {
    assert.ok(!/blocks \?\? 0\)\.toLocaleString\(\)/.test(t), `${f}: a block count of its own`);
    assert.ok(!/ of \{[\w.?]*headers\.toLocaleString\(\)\}/.test(t) && !/ of \$\{[\w.?]*headers\.toLocaleString\(\)\}/.test(t), `${f}: a tip of its own`);
  }
  const ef = src("src/lib/ecashFirst.ts");
  assert.equal((ef.match(/ of \$\{headers\.toLocaleString\(\)\}/g) ?? []).length, 1, "ecashFirst: only blockOf names the tip");
});

// ---- 15. The update's end: its finished steps, not the card from before it ran.
await check("15. once the eCash node's update ends, its finished steps stay while setup looks again", () => {
  const f = body(setup, "function watchOwn()");
  assert.match(f, /if \(ownProg\.done\) \{\s*(?:\/\/[^\n]*\s*)*checkNodeAlerts\(\);\s*ownFinishing = true;\s*check\(\)\.finally\(\(\) => \(ownFinishing = false\)\);/);
  assert.match(setup, /let ownFinishing = false;/);
  assert.equal((setup.match(/ownFinishing = true/g) ?? []).length, 1, "set only there");
});
await check("15. going on from those steps, the screen keeps them until FreeBank's node starts", () => {
  // v0.7.26: check() read the pair found and the node's status into the screen at once, so the found screen ("eCash
  // node", "One moment…") showed while FreeBank's node started. Read into its own names, kept back while it goes on.
  const f = body(setup, "async function look(auto: boolean)");
  assert.match(f, /let held: \{ stack: StackCheck; own\?: StackStatus \| null \} \| null = null;\s*try \{/);
  assert.match(f, /let next = await node\.stackCheck\(\);/);
  assert.match(f, /await ownStack\.start\(\);\s*next = await node\.stackCheck\(\);/);
  assert.match(f, /if \(ownFinishing && screen === "stack" && next\.found && auto\) held = \{ stack: next \};\s*else setStack\(next\);/);
  assert.match(f, /const o = await ownStack\.status\(\)\.catch\(\(\) => null\);\s*if \(held\) held\.own = o;\s*else own = o;/);
  assert.match(f, /if \(!next\.found \|\| !auto\) \{\s*screen = "stack";\s*\} else \{\s*await proceed\(\);\s*\}/);
  // Taken once it has moved on, or failed (its catch shows the screen again, with what was read).
  assert.match(f, /\} finally \{\s*if \(held\) \{\s*setStack\(held\.stack\);\s*if \(held\.own !== undefined\) own = held\.own;\s*\}\s*checking = false;\s*\}/);
  // Nothing else in it puts the pair found on the screen first.
  assert.equal((f.match(/\bstack = |setStack\(/g) ?? []).length, 2, "setStack(next), setStack(held.stack)");
  assert.ok(!/\bstack\.found\b/.test(f), "decided on next, not the screen's");
});

// ---- 16. The eCash node screen's first words: what runs, and the right article.
await check("16. the article before a network's name", () => {
  for (const [name, a] of [["eCash", "an"], ["easynet", "an"], ["eCash beta", "an"], ["beta", "a"], ["Bitcoin", "a"], ["Easynet", "an"]]) {
    assert.equal(net.aOrAn(name), a, name);
  }
  assert.match(setup, /FreeBank runs alongside \{aOrAn\(\$network\.l1\)\} <strong>\{\$network\.l1\} full node<\/strong>/);
  assert.ok(!/alongside a <strong>/.test(setup), "no fixed \"a\"");
});
await check("16. the screen says what of the app's own eCash side runs", () => {
  // "Hasn't caught up" only for a node proven behind the check block, never for one that is merely off it.
  assert.match(src("src-tauri/src/node/detect.rs"), /l1_behind: rest_ok_blocks\.is_some_and\(\|b\| b < pin_height\(\)\),/);
  assert.match(src("src/lib/node.ts"), /\n  l1_behind: boolean;\n/);
  assert.ok(!/ownRunning =[^;]*on_beta/.test(setup), "not from on_beta");
  // The check it reads follows the node while it syncs, and stays from before only when that check is found.
  assert.match(
    setup,
    /function watchSyncingOwn\(\) \{[\s\S]*?if \(c\?\.found\) \{\s*stopPolling\(\);\s*check\(\);\s*\} else if \(c\) \{\s*(?:\/\/[^\n]*\s*)*setStack\(c\);\s*\}/,
  );
  const wso = setup.slice(setup.indexOf("function watchSyncingOwn() {"), setup.indexOf("}, 10000);", setup.indexOf("function watchSyncingOwn() {")));
  assert.equal((wso.match(/stack = |setStack\(/g) ?? []).length, 1, "kept only when it isn't found: check() reads a found one itself");
  assert.match(
    setup,
    /\$: ownRunning = !\(own\?\.in_use && own\.node_up\)\s*\? null\s*: !own\.enforcer_up\s*\? "node"\s*: stack\?\.enforcer_ok && stack\.l1_behind\s*\? "both"\s*: "up";/,
  );
  const i = setup.indexOf("FreeBank runs alongside {aOrAn(");
  const lede = setup.slice(i, setup.indexOf("</p>", i));
  assert.match(
    lede,
    /\{#if ownStepsShow \|\| ownRunning === "up"\}\s*<!--[^>]*-->\s*\{:else if ownRunning === "node"\}\s*Your eCash node is running on this computer, but its enforcer isn't\.\s*\{:else if ownRunning === "both"\}\s*Both are running on this computer, but the eCash node hasn't caught up yet\.\s*\{:else\}\s*This computer doesn't have them running yet\.\s*\{\/if\}/,
  );
});

// ---- 17. The set-up card of an installed eCash node.
await check("17. an installed eCash node's card is about it as it is", () => {
  assert.match(setup, /\$: ownSetUp = !!own\?\.installed && !own\.update && !own\.snapshot_pending;/);
  assert.match(
    setup,
    /<h3>\{ownUpdateWaits \? "Update needed" : ownSetUp \? "Your eCash node" : bigChain \? `Let FreeBank run an eCash node` : "Let FreeBank set it up"\}<\/h3>\s*\{#if ownUpdateWaits\}\s*<!--[^>]*-->\s*\{:else if ownSetUp\}\s*<!--[^>]*-->\s*\{:else if bigChain\}/,
  );
});
await check("17. its enforcer down: said, with Start, and no promise", () => {
  const i = setup.indexOf('data-testid="own-stack-syncing"');
  const para = setup.slice(i, setup.indexOf("</p>", i));
  assert.match(
    para,
    /\{#if own\.node_up && !own\.enforcer_up\}\s*<!--[^>]*-->\s*Your eCash node is catching up: \{blockOf\(own\.blocks, own\.headers\)\}\. Its enforcer isn't running\.\s*\{:else if own\.node_up\}\s*Your eCash node is catching up: \{blockOf\(own\.blocks, own\.headers\)\}\.\s*FreeBank goes on by itself once it is far enough\.\s*\{:else\}\s*Your eCash node is stopped\./,
  );
  assert.equal((para.match(/goes on by itself/g) ?? []).length, 1, "only while both run");
  const acts = setup.slice(setup.indexOf("</p>", i), setup.indexOf("</div>", setup.indexOf("</p>", i)));
  assert.match(acts, /\{#if canStartThem\(own\)\}<button on:click=\{startOwn\} disabled=\{checking\}>Start it<\/button>\{\/if\}/);
  // Start whenever one of them is down: in this branch no update or snapshot waits, so that is all canStartThem asks.
  assert.ok(m.canStartThem({ node_up: true, enforcer_up: false, snapshot_pending: null, update: null }), "node up, enforcer down");
  assert.ok(m.canStartThem({ node_up: false, enforcer_up: false, snapshot_pending: null, update: null }), "both down");
  assert.ok(!m.canStartThem({ node_up: true, enforcer_up: true, snapshot_pending: null, update: null }), "both up");
});

await check("the eCash install's stage in words", () => {
  assert.equal(m.stackStepWords(prog({ running: true, stage: "download-node", bytes: 1e6, total: 2e6 })), "Download the eCash node: 1.0 of 2.0 MB");
  assert.equal(m.stackStepWords(prog({ running: true, stage: "unpack" })), "Unpack…");
  assert.equal(m.stackStepWords(prog({ stage: "unpack" })), "");
  assert.equal(m.stackStepWords(null), "");
});

await check("setup's Settings has About, so the first-run notice's path to About and legal can be followed", () => {
  const notice = src("src/components/NoticeGate.svelte");
  assert.match(notice, /Settings › About › About and legal/);
  const help = src("src/components/HelpSettings.svelte");
  assert.match(help, /<summary>About and legal<\/summary>\s*\{#each NOTICE_F as s\}/, "the full notice");
  const open = setup.slice(setup.indexOf("{#if settingsOpen}"), setup.indexOf('{:else if screen === "checking"}'));
  assert.match(setup, /SETTINGS_PARTS = \[\["connection", "Connection"\], \["about", "About"\], \["startover", "Start over"\]\]/);
  assert.match(open, /\{#if settingsPart === "about"\}\s*<AppUpdate \/><HelpSettings \/>/, "About as in Settings once set up");
  assert.match(open, /<NodeSettings\s+part=\{settingsPart\}/, "Connection and Start over, one at a time");
  const app = src("src/App.svelte");
  assert.match(app, /settingsPart === "about"\}\s*\{#if !isPWA\}<AppUpdate \/><HelpSettings \/>/, "the same About");
  assert.match(app, /bind:settingsPart=\{setupSettingsPart\}/);
  assert.match(
    app,
    /e\.detail === "about" && onSetup\) \{ setupSettings = true; setupSettingsPart = "about"; \}/,
    "on setup the app update's \"Settings › About\" opens setup's About",
  );
});

console.log(`ecash: ${n} checks passed`);
