// The app's own FreeBank node stopping while the app is open shows on every screen (src/App.svelte: refresh, nodeDown;
// src/components/NodeStopped.svelte; src/lib/node.ts: downStatus), checked without a browser.
//
//   npm run check:nodedown
//
// Fails if a refresh that fails stops reading the node's status (its RPC failing can't say the node stopped, and only
// the status notes the stop), if anything but a status that says "down" counts as down, if a refresh that works stops
// clearing it, if the header shows a block while the node is down, if the stopped notice leaves any tab but Node, or if
// its words or its Start drift from the Node tab's (its Start held while one runs, and the notice cleared by the next
// refresh, never by the button). Also if a connection the app doesn't manage keeps a block in the header after a failed
// refresh, or gets the notice; and if one of the app's own stops (an update, a restart for a chain move, an encrypted
// wallet's restart, the eCash node's Stop and delete) leaves the node's status saying "down" between its stop and its
// start, which would flash the notice; if a new wallet's claim comes after anything is made or saved (a refusal would
// leave it half-made), or a try after a stop can't carry on with what the one before left (its file, or the wallet
// still open); if the Node tab's Start or Stop comes back before the status after it has been read; and if an "isn't
// answering" box (any error box but a dialog's, Credit's included) or a screen's own reading of it in a line (Receive's,
// Send's fees, the wallet card's, Security's checks) shows while the node is away (under the stopped notice, which says
// it, or as the start that follows runs); or comes back stale once the node answers (the box goes then, and the screen's
// reading reads again). A node that says it's up but doesn't answer, or has no status, isn't hidden. And if a list says
// it has none (Credit's notes, houses, members, pools and bills, and the lines that lean on houses; Home's payments; the
// eCash history; Settings › Wallet's addresses given out, which say "None yet" only once every address book it draws on
// was read) after its reading failed, or while the node is away. Also if the Node tab's Start or Stop doesn't tell App
// (whose refresh puts the notice up or takes it down on every other tab), if App doesn't ask every 2 seconds while the
// node starts after it was away, if the wallets card or the addresses list doesn't read again once the node is back, or
// if the Node tab's map says the eCash node isn't answering only because FreeBank is stopped. Likewise if Settings ›
// Network's Stop them or Start them doesn't tell App (in setup's Settings, setup) once the card's status after it is
// read, or if the map says the app's own eCash node and enforcer aren't answering when they were stopped by hand
// ("stopped" then, and "not answering" for one that should answer and doesn't). And if a click that needs the node gets no answer
// while it is stopped: what answers a click (Credit's box under its row, Credit's Refresh buttons included, Receive's
// New address, and every line or box answering a button) never steps aside, says "FreeBank is stopped: start it above
// first." while the stopped notice with its Start is up and "isn't answering" otherwise, and goes once stale (the
// notice gone, or the node back). Last, if a stopped node's screens say what isn't so or nothing: the wallet card a bare
// heading (it says it shows once FreeBank is running), the map "stops when you quit", or "Started by" a dash.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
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
const n_ = await load("src/lib/node.ts");
const net = await load("src/lib/network.ts");
const e_ = await load("src/lib/errors.ts");
const src = (f) => readFileSync(path.resolve(here, "..", f), "utf8");
const app = src("src/App.svelte");
const stopped = src("src/components/NodeStopped.svelte");
const nodeTab = src("src/components/NodeStatus.svelte");

let n = 0;
const check = (name, f) => {
  try {
    f();
    n++;
  } catch (e) {
    console.error(`nodedown: FAILED: ${name}\n${e.message}`);
    process.exit(1);
  }
};

check("only a status that says down is down", () => {
  for (const state of ["up", "warming", "busy", "locked"]) assert.equal(n_.downStatus({ state }), null, state);
  assert.equal(n_.downStatus(null), null, "unread");
  assert.equal(n_.downStatus(undefined), null, "unread");
  const st = { state: "down", exited: "FreeBank stopped (exit status: 0)." };
  assert.equal(n_.downStatus(st), st);
});

check("a failed refresh reads the node's status; one that works clears it", () => {
  const i = app.indexOf("async function refresh(");
  const body = app.slice(i, app.indexOf("\n  }\n", i));
  assert.match(
    body,
    /api\.getBlockchainInfo\(\),\s*\]\);\s*(\/\/[^\n]*\n\s*)*nodeAnswered\(\);\s*nodeDown = null;\s*otherFailed = false;/,
    "cleared by a refresh that works",
  );
  assert.match(
    body,
    /\} catch \(e\) \{\s*if \(localNode && !isPWA\) \{\s*const st = await node\.status\(\)\.catch\(\(\) => null\);\s*nodeDown = downStatus\(st\);\s*nodeUnanswered\(st\?\.state\);\s*\} else otherFailed = true;\s*(\/\/[^\n]*\n\s*)*if \(!quiet\) error = nice\(e\);\s*\}/,
    "the app's own node: its status; another: no block, no notice",
  );
  assert.match(app, /\$: if \(!connected\) nodeDown = null;/);
  assert.match(app, /\$: if \(!connected\) nodeAway\.set\(false\);/);
  assert.match(app, /\$: if \(!connected\) otherFailed = false;/);
  // The tick that calls it runs behind any dialog: only a hidden window skips it.
  assert.match(app, /if \(connected && !document\.hidden\) refresh\(true\);\s*\}, 20_000\);/);
});

check("no block in the header while the node is down", () => {
  assert.match(app, /\{#if blockchainInfo && !nodeDown && !otherFailed\}\s*<span class="network">\{networkName\(blockchainInfo\)\} · block/);
  assert.equal((app.match(/<span class="network">/g) ?? []).length, 1, "one header block");
});

check("the stopped notice is on every tab but Node", () => {
  assert.match(
    app,
    /<\/nav>\s*\{#if nodeDown && currentView !== "node"\}\s*<!--[^>]*-->\s*<!--[^>]*-->\s*<NodeStopped st=\{nodeDown\} afterStart=\{\(\) => refresh\(true\)\} \/>\s*\{\/if\}/,
    "the next refresh clears it, never the button",
  );
});

check("its words and Start are the Node tab's", () => {
  for (const words of [
    `FreeBank is stopped. Your wallet and data are kept{st.unverified ? "." : "; start it when you're ready."}`,
    "No FreeBank node is running on this computer.",
    `{acting ? "Starting…" : "Start FreeBank"}`,
  ]) {
    assert.ok(nodeTab.includes(words), `the Node tab: ${words}`);
    assert.ok(stopped.includes(words), `the notice: ${words}`);
  }
  assert.match(stopped, /\{#if st\.exited\}<span class="exited">\{st\.exited\}<\/span>\{\/if\}/);
  assert.match(stopped, /\{#if st\.installed && !st\.unverified\}\s*<span class="row-actions">\s*<button on:click=\{start\}/);
  assert.match(stopped, /await node\.start\(\);\s*await afterStart\(\);/);
  // Held while a start runs, as the Node tab's.
  assert.match(stopped, /<button on:click=\{start\} disabled=\{acting\} data-testid="node-stopped-start">\{acting \? "Starting…" : "Start FreeBank"\}<\/button>/);
  // ...and through the refresh after it: a start returns at once, so the button stays held until the outcome is known.
  assert.match(stopped, /acting = true;\s*actError = "";\s*try \{\s*await node\.start\(\);\s*await afterStart\(\);\s*\} catch \(e\) \{\s*actError = String\(e\);\s*\}\s*acting = false;/);
});

check("the app's own stops say busy from the stop to the start", () => {
  const rs = (f) => src(`src-tauri/src/${f}`);
  // The node update: one claim over the stop, the new release, and the start.
  const upd = rs("node/install.rs");
  const u0 = upd.indexOf("async fn update_to(mgr: &NodeManager, old: &str, tag: &str)");
  const uBody = upd.slice(u0, upd.indexOf("\n}\n", u0));
  // At the function's own level (four spaces), so it lasts to the end, past the start.
  assert.match(
    uBody,
    /\n    let _busy = mgr\.busy\(&format!\("Updating to \{\}…", tag\)\)\?;\n[\s\S]*super::process::stop\(mgr\)\.await\?;[\s\S]*super::process::start\(mgr\)\.await\?;/,
    "stop and start under one claim",
  );
  assert.ok(!/let running = \{/.test(uBody), "no inner scope that ends the claim before the start");
  // A chain move's restart.
  const ro = rs("node/restart.rs");
  const r = ro.slice(ro.indexOf("pub async fn restart_old("));
  assert.match(r, /let Ok\(_busy\) = mgr\.busy\("Restarting FreeBank…"\) else \{\s*return;\s*\};[\s\S]*?process::stop\(mgr\)[\s\S]*?process::start\(mgr\)/);
  // An encrypted wallet's restart, both places, when the node is the app's own: claimed before anything is made or
  // saved (v0.7.26), so a refusal leaves no wallet half-made, and held over the encrypt and the restart.
  const w = rs("wallets.rs");
  const claim = /let ours = crate::node::process::child_alive\(mgr\)\.await;\s*let (_?claim) = if ours \{ Some\(mgr\.busy\("Restarting FreeBank…"\)\?\) \} else \{ None \};/;
  const words = w.slice(w.indexOf("pub(crate) async fn add_words("), w.indexOf("pub async fn wallet_add_file("));
  const hosted = w.slice(w.indexOf("fn create_encrypted<'a>"));
  for (const [name, body] of [["add_words", words], ["the hosted maker", hosted]]) {
    const at = body.search(claim);
    assert.ok(at > 0, `${name} claims`);
    for (const later of ["main_name(mgr, &s)", "make_wallet(&root, ", "crate::recovery::job::encrypt(", "restart_after_encrypt("]) {
      assert.ok(body.indexOf(later) > at, `${name}: the claim comes before ${later}`);
    }
    assert.ok(!/child_alive\(mgr\)\.await;[\s\S]*child_alive\(mgr\)\.await;/.test(body.slice(0, body.indexOf("restart_after_encrypt("))), `${name}: one reading of ours`);
  }
  // add_words lets go once the node is back, before the seed steps; the hosted maker's restart is its last step.
  assert.match(words, /restart_after_encrypt\(mgr, &s, ours, &Default::default\(\)\)\.await\?;\s*w = client_for[^\n]*\n\s*\}\s*drop\(claim\);\s*\/\/ The words' seed/);
  assert.equal((w.match(/crate::recovery::job::restart_after_encrypt\(/g) ?? []).length, 2, "no other place");
  assert.ok(!/let _busy = if ours/.test(w), "no later claim left behind");
  // Trying again after a stop: what the earlier try left is carried on with, its file or the wallet still open, both
  // places through the one helper.
  assert.equal((w.match(/call_root\("createwallet"/g) ?? []).length, 1, "createwallet only in make_wallet");
  const mk = w.slice(w.indexOf("async fn make_wallet("), w.indexOf("async fn main_name("));
  assert.match(mk, /code: -4, message \}\) if message\.contains\("already exists"\) => \{\s*let _ = root\.call_root\("loadwallet"/);
  assert.match(mk, /code: -35, message \}\) if message\.contains\("already loaded"\) => Ok\(\(\)\)/);
  // The eCash node's Stop and delete, when the FreeBank node uses it: claimed before its stop, to the end.
  const st = rs("stack.rs");
  assert.match(
    st,
    /let _busy = if st\.in_use\(&settings\) \{ Some\(mgr\.busy\("Stopping FreeBank…"\)\?\) \} else \{ None \};\s*if st\.in_use\(&settings\) \{\s*crate::node::process::stop\(mgr\)/,
  );
  // And a claim is what the status reads first: busy, before it looks at the child.
  const pr = rs("node/process.rs");
  const s0 = pr.slice(pr.indexOf("pub async fn status("));
  assert.ok(s0.indexOf("st.state = detect::RpcState::Busy;") < s0.indexOf("reap_or_reindex(mgr, &datadir)"), "busy first");
});

check("the Node tab's Start and Stop are held until the status after them is read", () => {
  const ns = src("src/components/NodeStatus.svelte");
  for (const verb of ["start", "stop"]) {
    const fn = ns.slice(ns.indexOf(`async function ${verb}Node()`));
    const body = fn.slice(0, fn.indexOf("\n  }\n"));
    assert.match(
      body,
      new RegExp(`acting = true;[\\s\\S]*await node\\.${verb}\\(\\);[\\s\\S]*\\}\\s*(//[^\\n]*\\n\\s*)*await load\\(\\);\\s*acting = false;\\s*dispatch\\("changed"\\);\\s*$`),
      `${verb}Node`,
    );
  }
  assert.match(ns, /on:click=\{startNode\} disabled=\{acting\}>\{acting \? "Starting…" : "Start FreeBank"\}/);
});

check("an \"isn't answering\" steps aside while the node is away", () => {
  const val = (st) => {
    let v;
    st.subscribe((x) => (v = x))();
    return v;
  };
  // No new words: nice() gives the same text it did, and it lives in one place.
  assert.equal(
    e_.NOT_ANSWERING,
    "Your FreeBank node isn't answering. It may be stopped or still starting; the Node tab shows which.",
  );
  assert.equal(e_.nice(new Error("error sending request for url (http://127.0.0.1:18455/)")), e_.NOT_ANSWERING);
  const other = "Not enough sECX for this.";
  const shows = (m) => val(e_.toShow)(m);
  let ticks = 0;
  const stop = e_.onNodeBack(() => ticks++);
  assert.equal(shows(e_.NOT_ANSWERING), e_.NOT_ANSWERING, "shown while the node isn't known away");
  e_.nodeUnanswered("down");
  assert.equal(shows(e_.NOT_ANSWERING), "", "aside while it's down");
  assert.equal(shows(other), other, "anything else stays");
  e_.nodeUnanswered("busy");
  e_.nodeUnanswered("warming");
  assert.equal(shows(e_.NOT_ANSWERING), "", "and while it starts after that");
  e_.nodeAnswered();
  assert.equal(shows(e_.NOT_ANSWERING), e_.NOT_ANSWERING, "back once it answers");
  assert.equal(ticks, 1, "which counts as back once");
  e_.nodeAnswered();
  assert.equal(ticks, 1, "an answer when it wasn't away isn't a return");
  e_.nodeUnanswered("warming");
  assert.equal(shows(e_.NOT_ANSWERING), e_.NOT_ANSWERING, "a start nobody saw down isn't hidden");
  for (const st of ["up", "locked", undefined]) {
    e_.nodeUnanswered("down");
    e_.nodeUnanswered(st);
    assert.equal(shows(e_.NOT_ANSWERING), e_.NOT_ANSWERING, `up but not answering, or no status, isn't hidden: ${st}`);
  }
  assert.equal(ticks, 1, "nor a return");
  stop();
  const words = /isn't answering\. It may be stopped/;
  for (const f of readdirSync(path.resolve(here, "..", "src/components"))) {
    if (f.endsWith(".svelte")) assert.doesNotMatch(src(`src/components/${f}`), words, `${f} has its own copy`);
  }
  assert.doesNotMatch(app, words, "App has its own copy");
  // Every error box goes through it, but a dialog's: a dialog covers the notice.
  const box = src("src/components/Notice.svelte");
  assert.match(box, /\$: aside = kind === "error" && !!message && !dialog && !click && !\$toShow\(message\);/);
  assert.match(box, /<\/script>\s*\{#if !aside\}\s*<div class="notice notice-\{kind\}"[^]*<\/div>\s*\{\/if\}\s*<style>/);
  for (const d of ["TxDetails", "ReportDialog", "QuitNotice", "WalletFlow", "PhoneAlerts"]) {
    for (const m of src(`src/components/${d}.svelte`).matchAll(/<Notice kind="error"[^\n]*?message=[^\n]*/g)) {
      assert.match(m[0], / dialog /, `${d}: ${m[0]}`);
    }
  }
  // Credit's readings have a box of their own, which leaves no place-holder (lib/errors.ts toShow).
  const credit = src("src/components/CreditPanel.svelte");
  assert.match(
    credit,
    /\{#if \$toShow\(readError\)\}\s*<div data-testid="credit-read-error">\s*<Notice kind="error" message=\{readError\} on:dismiss=\{\(\) => \(readError = ""\)\} \/>/,
    "Credit's reading box",
  );
  // And the lines of a screen's own reading (Receive's on opening; its clicks answer under New address).
  assert.match(src("src/components/ReceivePanel.svelte"), /\{#if \$toShow\(error\)\}<p class="soft-error">\{error\}<\/p>\{\/if\}/);
  assert.match(src("src/components/SendPanel.svelte"), /\{:else if \$toShow\(feesError\)\}/);
  assert.match(
    src("src/components/WalletSettings.svelte"),
    /\{#if loadError\}\s*(<!--[^]*?-->\s*)?\{#if \$toShow\(loadError\)\}<p class="soft-error">\{loadError\}<\/p>\{:else\}<p class="muted small" data-testid="wallet-card-waits">Shows once FreeBank is running\.<\/p>\{\/if\}\s*\{:else if !info\}/,
    "the wallet card, without falling through to Asking…",
  );
  assert.match(src("src/components/SecuritySettings.svelte"), /\{#if \$security\?\.error && \$toShow\(nice\(\$security\.error\)\)\}/);
  // A dialog's lines stay too.
  for (const d of ["TxDetails", "ReportDialog", "QuitNotice", "WalletFlow", "PhoneAlerts"]) {
    assert.doesNotMatch(src(`src/components/${d}.svelte`), /toShow/, d);
  }
});

check("once the node answers again, what said it wasn't answering goes or reads again", () => {
  let calls = 0;
  const stop = e_.onNodeBack(() => calls++);
  assert.equal(calls, 0, "not at once");
  e_.nodeBack.update((x) => x + 1);
  e_.nodeBack.update((x) => x + 1);
  assert.equal(calls, 2, "each time");
  stop();
  e_.nodeBack.update((x) => x + 1);
  assert.equal(calls, 2, "not once unsubscribed");
  // What counts as a return is App's refresh: nodeAnswered after its reads work (checked above, with nodeUnanswered).
  // A box goes, as its × would; every error box but a dialog's clears what it shows on that.
  const nb = src("src/components/Notice.svelte");
  assert.match(nb, /const stale = \(\) => \{\s*if \(kind === "error" && message === NOT_ANSWERING && !dialog\) dispatch\("dismiss"\);\s*\};/);
  assert.match(nb, /onMount\(\(\) => \{\s*const a = onNodeBack\(stale\);/);
  const dialogs = ["TxDetails", "ReportDialog", "QuitNotice", "WalletFlow", "PhoneAlerts"];
  const files = ["App.svelte", ...readdirSync(path.resolve(here, "..", "src/components")).map((f) => `components/${f}`)];
  let boxes = 0;
  for (const f of files.filter((f) => f.endsWith(".svelte") && !dialogs.some((d) => f.endsWith(`/${d}.svelte`)))) {
    for (const m of src(`src/${f}`).matchAll(/<Notice kind="error"[^\n]*?message=\{(\w+)\}[^\n]*/g)) {
      boxes++;
      assert.ok(m[0].includes(`on:dismiss={() => (${m[1]} = "")}`), `${f}: ${m[0]}`);
    }
  }
  assert.ok(boxes >= 8, `error boxes found: ${boxes}`);
  // And a screen whose own reading it stopped reads again.
  const back = (f, body) =>
    assert.match(src(f), new RegExp(`onMount\\(\\(\\) =>\\s*onNodeBack\\(\\(\\) => \\{\\s*${body}\\s*\\}\\),?\\s*\\);`), f);
  back("src/components/CreditPanel.svelte", "if \\(stale\\(error\\) && stale\\(readError\\)\\) open\\(seg\\);");
  assert.match(src("src/components/CreditPanel.svelte"), /const stale = \(m: string\) => !m \|\| m === NOT_ANSWERING;/);
  back("src/components/ReceivePanel.svelte", "if \\(unanswered && canShowAddresses && !address\\) fresh\\(\\);");
  // Asked again after any ask the node didn't answer, the opening one or a click's.
  assert.match(
    src("src/components/ReceivePanel.svelte"),
    /unanswered = false;\s*\} catch \(e\) \{\s*const said = nice\(e\);\s*unanswered = said === NOT_ANSWERING;\s*if \(click\) clickError = said;\s*else error = said;/,
  );
  back("src/components/SendPanel.svelte", "if \\(feesError === NOT_ANSWERING\\) loadFees\\(true\\);");
  back("src/components/WalletSettings.svelte", "if \\(loadError === NOT_ANSWERING\\) load\\(\\);");
});

check("a list says it has none only from a reading that worked, never while the node is away", () => {
  const credit = src("src/components/CreditPanel.svelte");
  assert.match(credit, /let unread = \{ notes: false, houses: false, pools: false, bills: false, members: false \};/);
  assert.match(credit, /const failed = \(k: keyof typeof unread\) => \(e: unknown\): never => \{\s*unread\[k\] = true;\s*throw e;\s*\};/);
  assert.match(credit, /\$: said = \(k: keyof typeof unread\) => !unread\[k\] && !\$nodeAway;/);
  // Every reading of a list marks it: unread when it fails, read when it works (the unlock paths too).
  const reads = { notes: "listMyNotes", houses: "listHouses", pools: "listPools", bills: "listMyBills", members: "listHouseMembers" };
  for (const [k, fn] of Object.entries(reads)) {
    const all = [...credit.matchAll(new RegExp(`\\b${k} = await api\\.${fn}\\(`, "g"))];
    assert.ok(all.length >= 1, `${k} is read`);
    const marked = [
      ...credit.matchAll(new RegExp(`\\b${k} = await api\\.${fn}\\([^)]*\\)\\.catch\\(failed\\("${k}"\\)\\);\\s*unread\\.${k} = false;`, "g")),
    ];
    assert.equal(marked.length, all.length, `every reading of ${k} is marked`);
  }
  assert.match(credit, /notes = n;\s*unread\.notes = false;/, "notes unlocked");
  assert.match(credit, /bills = b;\s*unread\.bills = false;/, "bills unlocked");
  // Every "none yet" line on the tab sits behind its reading.
  const behind = (said, text) => {
    const i = credit.indexOf(text);
    assert.ok(i > 0, text);
    const before = credit.slice(Math.max(0, i - 400), i);
    assert.ok(before.includes(said), `${text} behind ${said}`);
  };
  behind('{#if said("notes")}', "You don't hold any notes yet.");
  behind('&& said("houses")}', "there are no houses on this network yet.");
  behind('{#if said("houses")}', "No houses on this network yet.");
  behind('{#if said("members")}', "No members yet.");
  behind('{#if said("pools")}', "No pools on this network yet.");
  behind('{#if houses.length > 0 || said("houses")}', "there are no houses yet.");
  behind('{#if said("bills")}', "You have no bills yet.");
  behind('{#if rateHouses.length === 0 && said("houses")}', "No house has posted a rate yet");
  // Home: the recent list is App's reading, the full list its own.
  const home = src("src/components/HomeTransactions.svelte");
  assert.match(home, /\{#if transactions\.length === 0\}\s*\{#if !\$nodeAway\}\s*<p class="muted">No transactions yet\.<\/p>/);
  assert.match(home, /\{:else if items\.length === 0 && !error && listRead && !\$nodeAway\}\s*<p class="muted">No transactions yet\.<\/p>/);
  assert.match(home, /const r = await sends\.history\([^;]*;\s*listRead = true;/);
  assert.match(home, /\} catch \(e\) \{\s*listRead = false;\s*error = nice\(e\);/);
  assert.match(home, /onNodeBack\(\(\) => \{\s*if \(full && !listRead\) show\(page\);\s*\}\)/);
  // eCash: its history is the eCash wallet's reading.
  const ec = src("src/components/EcashPanel.svelte");
  assert.match(ec, /await ecashHistory\(\)\.catch\(\(e\) => \{\s*historyRead = false;\s*throw e;\s*\}\)\s*: \[\];\s*historyRead = true;/);
  assert.match(ec, /\{#if history\.length === 0\}\s*\{#if historyRead\}<p class="muted small">None yet\.<\/p>\{\/if\}/);
});

check("a click that needs the node gets an answer while it is stopped", () => {
  const val = (st) => {
    let v;
    st.subscribe((x) => (v = x))();
    return v;
  };
  // ux's words, in one place.
  assert.equal(e_.STOPPED_CLICK, "FreeBank is stopped: start it above first.");
  const says = (m) => val(e_.answer)(m);
  const other = "Not enough sECX for this.";
  e_.stoppedNotice.set(false);
  e_.nodeAway.set(false);
  assert.equal(says(e_.NOT_ANSWERING), e_.NOT_ANSWERING, "no notice: as before");
  e_.nodeUnanswered("down");
  assert.equal(says(e_.NOT_ANSWERING), e_.NOT_ANSWERING, "away without the notice's Start: as before");
  e_.stoppedNotice.set(true);
  assert.equal(says(e_.NOT_ANSWERING), e_.STOPPED_CLICK, "the notice with its Start up: stopped");
  assert.equal(says(other), other, "anything else as it is");
  assert.equal(says(""), "");
  // A click's answer goes once stale: when the notice goes, not when it comes, and not at once.
  let gone = 0;
  e_.stoppedNotice.set(false);
  const stop = e_.onNoticeGone(() => gone++);
  assert.equal(gone, 0, "not at once");
  e_.stoppedNotice.set(true);
  assert.equal(gone, 0, "not when it comes");
  e_.stoppedNotice.set(true);
  e_.stoppedNotice.set(false);
  assert.equal(gone, 1, "when it goes");
  e_.stoppedNotice.set(false);
  assert.equal(gone, 1, "once");
  stop();
  e_.nodeAnswered();
  // App: the notice's state, only with its Start (the words point at it).
  assert.match(app, /\$: stoppedNotice\.set\(!!nodeDown && !!nodeDown\.installed && !nodeDown\.unverified\);/);
  assert.match(stopped, /\{#if st\.installed && !st\.unverified\}\s*<span class="row-actions">/, "the notice's Start, on the same terms");
  // The box: a click's never steps aside, shows in the click's words, and goes with the notice.
  const box = src("src/components/Notice.svelte");
  assert.match(box, /\$: text = kind === "error" && click && !dialog \? \$answer\(message\) : message;/);
  assert.match(box, /<slot>\{text\}<\/slot>/);
  assert.match(box, /const b = onNoticeGone\(\(\) => \{\s*if \(click\) stale\(\);\s*\}\);/);
  // The line: the same rule, bound to the screen's error so it clears it.
  const line = src("src/components/Answer.svelte");
  assert.match(line, /\$: shown = dialog \? message : \$answer\(message\);/);
  assert.match(line, /const stale = \(\) => \{\s*if \(!dialog && message === NOT_ANSWERING\) message = "";\s*\};/);
  assert.match(line, /const a = onNodeBack\(stale\);\s*const b = onNoticeGone\(stale\);/);
  assert.match(line, /\{#if shown\}<svelte:element this=\{inline \? "span" : "p"\} class=\{cls\}/);
  // Credit: the four readings write readError, never the click's error, unless a Refresh asked (a click); the click's
  // box goes under its row.
  const credit = src("src/components/CreditPanel.svelte");
  assert.match(credit, /function reading\(click: boolean\) \{\s*readError = "";\s*if \(click\) error = "";\s*\}/);
  assert.match(credit, /function readFailed\(e: unknown, click: boolean\) \{\s*if \(click\) error = nice\(e\);\s*else readError = nice\(e\);\s*\}/);
  for (const fn of ["loadNotes", "loadHouses", "loadPools", "loadBills"]) {
    const i = credit.indexOf(`async function ${fn}(click = false) {`);
    assert.ok(i > 0, fn);
    const body = credit.slice(i, credit.indexOf("\n  }\n", i));
    assert.match(body, /^[^\n]*\n\s*\w+Loading = true;\s*reading\(click\);/, fn);
    assert.match(body, /readFailed\(e, click\);/, fn);
    assert.doesNotMatch(body, /(^|[^d])error = /m, `${fn} leaves the click's error to readFailed`);
    // Only its Refresh passes true; every other call (opening, the node back, after an action) is the tab's reading.
    const calls = [...credit.matchAll(new RegExp(`\\b${fn}\\(([^)]*)\\)`, "g"))].map((m) => m[1]);
    const refresh = calls.filter((a) => a === "true").length;
    assert.equal(refresh, fn === "loadPools" ? 2 : 1, `${fn}: its Refresh`);
    assert.ok(calls.every((a) => a === "true" || a === "" || a === "click = false"), `${fn}: ${calls}`);
    assert.doesNotMatch(credit, new RegExp(`=\\{${fn}\\}|\\(${fn}\\)`), `${fn} never a handler (its event would read as a click)`);
  }
  for (const [fn, n] of [["loadNotes", 1], ["loadHouses", 1], ["loadPools", 2], ["loadBills", 1]]) {
    const re = new RegExp(`<button class="link-btn" on:click=\\{\\(\\) => ${fn}\\(true\\)\\} disabled=\\{\\w+Loading\\}>\\s*\\{\\w+Loading \\? "…" : "Refresh"\\}`, "g");
    assert.equal((credit.match(re) ?? []).length, n, `${fn}'s Refresh`);
  }
  assert.equal((credit.match(/"Refresh"/g) ?? []).length, 5, "every Refresh on Credit is one of those");
  assert.equal((credit.match(/readError = nice\(e\);/g) ?? []).length, 1, "no other reading");
  assert.match(
    credit,
    /\{#if error\}\s*\{#key error\}\s*<div use:placeNear data-testid="credit-error">\s*<Notice kind="error" click message=\{error\} on:dismiss=\{\(\) => \(error = ""\)\} \/>/,
    "Credit's click box",
  );
  assert.match(credit, /function open\(s: Seg\) \{\s*seg = s;\s*error = "";\s*readError = "";/);
  assert.match(credit, /async function getBillPubkey\(\) \{\s*error = "";\s*try \{[\s\S]*?\} catch \(e\) \{\s*error = nice\(e\);\s*\}\s*\}/, "New bill key answers in the box");
  assert.match(credit, /<Answer bind:message=\{ksError\} cls="blocked-why" \/>/);
  assert.match(credit, /<Answer bind:message=\{retireError\} cls="soft-error small" \/>/);
  // Receive: the opening reading steps aside; New address answers under itself.
  const recv = src("src/components/ReceivePanel.svelte");
  assert.match(recv, /on:click=\{\(\) => fresh\(true\)\} disabled=\{busy\} data-testid="receive-new">New address<\/button>\s*<Answer bind:message=\{clickError\} testid="receive-click-error" \/>/);
  assert.match(recv, /if \(canShowAddresses && !address\) fresh\(\);/, "opening: a reading");
  // Every other line answering a click, and every box answering one.
  const lines = {
    HouseDue: ["error"],
    NoteChanger: ["error"],
    WithdrawPanel: ["error"],
    DepositPanel: ["parError"],
    WalletBanner: ["backupError"],
    WalletSettings: ["backupError", "changeError", "revealError", "addrError", "wordsError", "fileError"],
  };
  let sites = 4; // Credit's two lines, its box, Receive's
  for (const [f, vars] of Object.entries(lines)) {
    const c = src(`src/components/${f}.svelte`);
    for (const v of vars) {
      const n = (c.match(new RegExp(`<Answer bind:message=\\{${v}\\}`, "g")) ?? []).length;
      assert.ok(n >= 1, `${f}: ${v}`);
      sites += n;
      assert.doesNotMatch(c, new RegExp(`\\{#if ${v}\\}<(p|span) class="soft-error"[^>]*>\\{${v}\\}`), `${f}: ${v} has no line of its own left`);
    }
  }
  assert.match(src("src/components/SendReceipt.svelte"), /\{#if err\}<div class="su-wide"><Answer bind:message=\{err\} alert \{dialog\} \/><\/div>\{\/if\}/);
  assert.match(src("src/components/TxDetails.svelte"), /<SendReceipt\s+dialog\s/, "History's details are a dialog");
  sites++;
  const boxes = [
    ["SendPanel", /<Notice kind="error" click message=\{error\}/g, 2],
    ["DepositPanel", /<Notice kind="error" click message=\{error\}/g, 1],
    ["SecuritySettings", /<Notice kind="error" click message=\{revealError\}/g, 1],
    ["HomeTransactions", /<Notice kind="error" click=\{errorClick\} message=\{error\}/g, 1],
  ];
  for (const [f, re, want] of boxes) {
    assert.equal((src(`src/components/${f}.svelte`).match(re) ?? []).length, want, f);
    sites += want;
  }
  assert.match(app, /<Notice kind="error" click message=\{pickError\} on:dismiss=\{\(\) => \(pickError = ""\)\} \/>/, "the wallet picker");
  sites++;
  assert.ok(sites >= 22, `click answers: ${sites}`);
  // Home's history: its buttons are clicks, its own readings aren't.
  const home = src("src/components/HomeTransactions.svelte");
  assert.match(home, /async function show\(p: number, click = false\)/);
  assert.match(home, /listRead = false;\s*error = nice\(e\);\s*errorClick = click;/);
  for (const b of ["show(0, true)", "show(page - 1, true)", "show(page + 1, true)"]) assert.ok(home.includes(b), b);
  assert.match(home, /if \(full && !listRead\) show\(page\);/, "the node back: a reading");
  // Dialogs keep theirs.
  for (const d of ["TxDetails", "ReportDialog", "QuitNotice", "WalletFlow", "PhoneAlerts"]) {
    assert.doesNotMatch(src(`src/components/${d}.svelte`), /\$answer|<Answer|\sclick message|\sclick=\{/, d);
  }
});

check("the other tabs follow the Node tab's Start and Stop, and what was read while stopped reads again", () => {
  // The Node tab tells App once its status after Start or Stop is read; App refreshes quietly.
  const ns = src("src/components/NodeStatus.svelte");
  assert.match(ns, /createEventDispatcher<\{ height: number; focused: void; changed: void \}>\(\)/);
  assert.equal((ns.match(/dispatch\("changed"\);/g) ?? []).length, 2, "Start and Stop, nothing else");
  const tab = app.slice(app.indexOf("<NodeStatus\n"), app.indexOf("/>", app.indexOf("<NodeStatus\n")));
  assert.match(tab, /\n\s*on:changed=\{\(\) => refresh\(true\)\}\n/);
  // While it starts after it was away, App asks every 2 seconds, one at a time, until it answers or is down.
  assert.match(
    app,
    /let asking = false;\s*const t = setInterval\(async \(\) => \{\s*if \(asking \|\| !connected \|\| document\.hidden \|\| !\$nodeAway \|\| nodeDown\) return;\s*asking = true;\s*await refresh\(true\);\s*asking = false;\s*\}, 2_000\);/,
  );
  // The wallets card reads again once the node is back (its balances said — while it was away).
  const wc = src("src/components/WalletsCard.svelte");
  assert.match(wc, /function read\(\) \{\s*loadWallets\(\)\.catch/);
  assert.match(wc, /onMount\(read\);\s*(\/\/[^\n]*\n\s*)*onMount\(\(\) => onNodeBack\(read\)\);/);
  // The addresses given out: which address books were read, "None yet" only when all were, and read again.
  const given = src("src-tauri/src/given.rs");
  const cmd = given.slice(given.indexOf("pub async fn addresses_given("), given.indexOf("pub fn addresses_note("));
  assert.match(cmd, /-> Result<Listed, String>/);
  assert.match(cmd, /match c\.call_ui\("listreceivedbyaddress", [^\n]*\)\.await \{\s*Ok\(v\) => node\.extend\([^\n]*\),\s*Err\(_\) => unread\.push\("freebank"\),\s*\}/);
  assert.match(cmd, /if crate::ecash::commands::set_up\(&mgr\) \{\s*match crate::ecash::commands::received_by_address\(&mgr\)\.await \{\s*Ok\(v\) => node\.extend\([^\n]*\),\s*Err\(_\) => unread\.push\("ecash"\),\s*\}\s*\}/);
  assert.doesNotMatch(cmd, /if let Ok\(/, "no reading dropped unsaid");
  assert.match(cmd, /Ok\(Listed \{ rows, unread \}\)/);
  assert.match(src("src-tauri/src/ecash/commands.rs"), /pub\(crate\) fn set_up\(mgr: &NodeManager\) -> bool \{\s*own_record\(mgr\)\.is_ok\(\)\s*\}/);
  const ga = src("src/components/GivenAddresses.svelte");
  assert.match(ga, /\(\{ rows, unread \} = await given\.list\(\)\);/);
  assert.match(ga, /\{:else if rows && rows\.length === 0\}\s*\{#if unread\.length === 0\}<p class="muted small">None yet: press Receive on Home, or in the eCash tab\.<\/p>\{\/if\}/);
  assert.match(ga, /onMount\(\(\) => onNodeBack\(load\)\);/);
  assert.match(src("src/lib/given.ts"), /list: \(\) => tauriInvoke\("addresses_given"\) as Promise<GivenList>/);
  // The Node tab's map: the eCash node's blocks are read before the status returns for a FreeBank node that isn't up,
  // beside the explorer's tip, with the REST read's own timeout, and read once.
  const pr = src("src-tauri/src/node/process.rs");
  const s0 = pr.slice(pr.indexOf("pub async fn status("));
  const body = s0.slice(0, s0.indexOf("\n}\n"));
  const join = body.indexOf("let (tip, l1) = tokio::join!(mgr.explorer_tip(), detect::l1_blocks(&mgr.http, &s.rest));");
  assert.ok(join > 0, "read beside the tip");
  assert.ok(join < body.indexOf("if st.state != detect::RpcState::Up {"), "before the early return");
  assert.match(body.slice(join), /^[^\n]*\n\s*st\.explorer_tip = tip;\s*st\.l1_blocks = l1;/);
  assert.equal((body.match(/detect::l1_blocks\(/g) ?? []).length, 1, "read once");
  assert.equal((body.match(/explorer_tip\(\)/g) ?? []).length, 1, "the tip read once");
  const det = src("src-tauri/src/node/detect.rs");
  assert.match(det, /async fn get_json\(http: &reqwest::Client, url: &str\) -> Option<serde_json::Value> \{\s*http\.get\(url\)\s*\.timeout\(Duration::from_secs\(6\)\)/);
  assert.match(det, /pub async fn l1_blocks\(http: &reqwest::Client, rest: &str\) -> Option<u64> \{\s*get_json\(http, /);
});

check("Settings › Network's Stop them and Start them tell App, and setup, at once", () => {
  // The card's status after them is read first (run), then it tells: Stop them stops the FreeBank node too.
  const nc = src("src/components/NetworkCard.svelte");
  assert.match(nc, /async function run\(f: \(\) => Promise<void>\) \{[\s\S]*?await f\(\);[\s\S]*?await load\(\);\s*busy = false;\s*\}/);
  assert.match(nc, /async function runStack\(f: \(\) => Promise<void>\) \{\s*await run\(f\);\s*dispatch\("changed"\);\s*\}/);
  assert.match(nc, /createEventDispatcher<\{ stackRemoved: Removed; stackUpdated: null; changed: null \}>\(\)/);
  assert.match(nc, /on:click=\{\(\) => runStack\(stack\.start\)\} disabled=\{busy\}>Start them<\/button>/);
  assert.match(nc, /on:click=\{\(\) => runStack\(stack\.stop\)\} disabled=\{busy\}>Stop them<\/button>/);
  assert.doesNotMatch(nc, /run\(stack\.(start|stop)\)/, "no Start or Stop that doesn't tell");
  assert.equal((nc.match(/dispatch\("changed"\)/g) ?? []).length, 1);
  // Passed on by Settings' Network part, to App's quiet refresh (as the Node tab's) and to setup's look.
  assert.match(src("src/components/NodeSettings.svelte"), /<NetworkCard \{onSetup\} on:stackRemoved on:stackUpdated on:changed \/>/);
  assert.match(app, /<NodeSettings part="connection"[^\n]* on:changed=\{\(\) => refresh\(true\)\} \/>/);
  const setup = src("src/components/Setup.svelte");
  const ns = setup.slice(setup.indexOf("<NodeSettings\n"), setup.indexOf("/>", setup.indexOf("<NodeSettings\n")));
  assert.match(ns, /\n\s*on:changed=\{ecashChangedInSettings\}\n/);
  // Setup looks again as Back would (not going on by itself), over its eCash node screen or a FreeBank start.
  assert.match(setup, /function ecashChangedInSettings\(\) \{\s*if \(screen === "stack" \|\| screen === "syncing"\) check\(false\);\s*\}/);
});

check("the map's eCash line: stopped by hand is \"stopped\", not \"not answering\"", () => {
  const own = (held, node_up, enforcer_up) => ({ held, node_up, enforcer_up });
  assert.equal(net.stoppedByHand(own(true, false, false)), true, "Stop them");
  assert.equal(net.stoppedByHand(own(false, false, false)), false, "stopped on its own: it should answer");
  assert.equal(net.stoppedByHand(own(true, true, false)), false, "the node still up");
  assert.equal(net.stoppedByHand(own(true, false, true)), false, "the enforcer still up");
  assert.equal(net.stoppedByHand(null), false, "no status proves nothing");
  // The Node tab asks only for the app's own pair whose blocks it can't read, and hands the map the answer.
  const nst = src("src/components/NodeStatus.svelte");
  assert.match(nst, /st = await node\.status\(\);\s*ownStopped = !!st\.own_stack && st\.l1_blocks === null && stoppedByHand\(await stack\.status\(\)\.catch\(\(\) => null\)\);/);
  assert.match(nst, /<WhatsRunning \{st\} \{external\} \{ownStopped\} \/>/);
  // The map: blocks when it reads them; else "stopped" alone, stopped by hand; else "not answering", with what quitting does.
  const map = src("src/components/WhatsRunning.svelte");
  assert.match(map, /export let ownStopped = false;/);
  assert.match(map, /\$: ecashLine = l1Up\s*\? `block \$\{st\.l1_blocks\?\.toLocaleString\(\)\} · \$\{ecashAfter\}`\s*: ownStopped\s*\? "stopped"\s*: `not answering · \$\{ecashAfter\}`;/);
  assert.match(map, /<span>eCash node and enforcer<\/span>\s*<span class="muted small">\{ecashLine\}<\/span>/);
  assert.match(map, /<span class="muted small">at \{host\(st\.rest\)\} · \{l1Up \? `block \$\{st\.l1_blocks\?\.toLocaleString\(\)\}` : "not answering"\}<\/span>/, "an eCash node elsewhere keeps its line");
});

check("a stopped node's screens say what is so", () => {
  // Settings › Wallet's card: what it waits for, not a bare heading (pinned with the readings that step aside above).
  // The map: a stopped node is "stopped" alone; one that runs or starts says what happens to it when you quit.
  const map = src("src/components/WhatsRunning.svelte");
  assert.match(map, /\$: nodeLine = nodeWord === "stopped" \? "stopped" : `\$\{nodeWord\} · \$\{nodeAfter\}`;/);
  assert.match(map, /<span>FreeBank node<\/span> <span class="muted small">\{nodeLine\}<\/span>/);
  assert.match(map, /\$: nodeWord =\s*st\.state === "up" \? "running" : st\.state === "warming" \|\| st\.state === "busy" \? "starting" : st\.state === "locked" \? "running" : "stopped";/);
  // "Started by" isn't there for a stopped node (nobody started it; it said "—").
  const ns = src("src/components/NodeStatus.svelte");
  assert.match(ns, /\{#if st\.state !== "down"\}<div>\s*<dt>Started by<\/dt>[\s\S]*?<\/dd>\s*<\/div>\{\/if\}/);
  assert.equal((ns.match(/<dt>Started by<\/dt>/g) ?? []).length, 1);
});

check("a round of automatic attests that doesn't finish says so in the banner, with no update line", () => {
  const box = src("src/components/NodeAlerts.svelte");
  const flat = box.replace(/\s+/g, " ");
  // The words as agreed, both of them, with the minutes whole and at least 5.
  assert.ok(flat.includes('if (a.kind === "attest-stuck") return `Automatic attests have been waiting for ${stuckFor(a)} minutes`;'), "the title");
  assert.ok(
    flat.includes(
      '{:else if a.kind === "attest-stuck"} <p data-testid="node-attest-stuck"> FreeBank\'s last round of automatic attests started ' +
        "{stuckFor(a)} minutes ago and hasn't finished, so your houses haven't attested since. A house that hasn't attested " +
        "for about 12 hours can't settle or exchange notes at par, and a suspended one that goes about a month without " +
        "attesting fails. If this stays, restart FreeBank, then use Attest now on Home. </p>",
    ),
    "the body",
  );
  assert.match(box, /return Math\.max\(5, Math\.floor\(a\.minutes \?\? 5\)\);/);
  // "Attest now" is Home's button for a house that's due.
  assert.match(src("src/components/HouseDue.svelte"), /<button on:click=\{\(\) => attestNow\(h\)\} disabled=\{busy\}>Attest now<\/button>/);
  // Its own block comes before the catch-all that quotes a node's warning text.
  assert.ok(box.indexOf('{:else if a.kind === "attest-stuck"}') < box.indexOf('<p class="said">'));
  assert.match(box, /\$: attestOnly = !behind && shownAlerts\.length > 0 && shownAlerts\.every\(\(a\) => a\.kind === "attest-stuck"\);/);
  const chain = box.slice(box.indexOf("{:else if lonelyOnly}"), box.indexOf("{:else if $update?.available}\n      <p>"));
  assert.match(chain, /\{:else if attestOnly\}/, "no update line when it's the only alert");
  assert.match(src("src/lib/alerts.ts"), /\| "attest-stuck";/);
});

check("a FreeBank node with no peers on a test network that stopped says so, and where a new chain's update shows", () => {
  const box = src("src/components/NodeAlerts.svelte");
  const flat = box.replace(/\s+/g, " ");
  const alerts = src("src/lib/alerts.ts");
  // The explorer is asked for a FreeBank node with no peers too, never for an eCash node's (its own connection).
  assert.match(alerts, /return a\.kind === "quiet" \|\| \(a\.kind === "lonely" && a\.node === "freebank"\);/);
  assert.match(alerts, /networkTip\.set\(alerts\.some\(asksTip\) \?/);
  assert.match(alerts, /export const NEW_CHAIN_NOTE_MINUTES = 60;/);
  // FreeBank's lonely words: stopped network, else check the connection; the new-chain line only where chains move.
  const lonely = flat.slice(flat.indexOf('{:else if a.kind === "lonely"}'), flat.indexOf('{:else if a.kind === "node-update"}'));
  assert.ok(lonely.includes("{#if paused && $networkTip}"), "the stopped network first");
  assert.ok(
    lonely.includes(
      "{$network.name} seems to have stopped: FreeBank's explorer has had no new block since {when($networkTip.time)} " +
        "either. There's nothing to do on your side.</span>",
    ),
    "the stopped words",
  );
  assert.ok(lonely.includes("Check that this computer is online. It reconnects by itself and catches up."), "else the connection");
  assert.ok(
    lonely.includes(
      "{#if $network.new_chains && (paused || (a.minutes ?? 0) >= NEW_CHAIN_NOTE_MINUTES)} " +
        '<span data-testid="node-new-chain-note">If {$network.name} starts a new chain, its update shows here.</span>',
    ),
    "the new-chain line",
  );
  // No "when": the line never promises a new chain or a time.
  assert.doesNotMatch(lonely, /new-chain-note">[^<]*\b(soon|will|when)\b/);
  // The quiet box's stopped words carry the same line.
  const quiet = flat.slice(flat.indexOf('{#if a.kind === "quiet"}'), flat.indexOf('{:else if a.kind === "l1-wait"}'));
  assert.ok(quiet.includes('{#if $network.new_chains}<span data-testid="node-new-chain-note">If {$network.name} starts a new chain, its update shows here.</span>{/if}'));
  // Only easynet's chain moves (network.rs reads_chain_file).
  assert.match(src("src-tauri/src/network.rs"), /new_chains: reads_chain_file\(n\),/);
});

console.log(`nodedown: ${n} checks passed`);
