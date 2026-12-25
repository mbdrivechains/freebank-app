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
// start, which would flash the notice.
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
const n_ = await load("src/lib/node.ts");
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
  assert.match(body, /api\.getBlockchainInfo\(\),\s*\]\);\s*nodeDown = null;\s*otherFailed = false;/, "cleared by a refresh that works");
  assert.match(
    body,
    /\} catch \(e\) \{\s*if \(!quiet\) error = nice\(e\);\s*if \(localNode && !isPWA\) nodeDown = downStatus\(await node\.status\(\)\.catch\(\(\) => null\)\);\s*else otherFailed = true;\s*\}/,
    "the app's own node: its status; another: no block, no notice",
  );
  assert.match(app, /\$: if \(!connected\) nodeDown = null;/);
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
  const u0 = upd.indexOf("async fn update(mgr: &Arc<NodeManager>)");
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
  // An encrypted wallet's restart, both places, when the node is the app's own.
  const w = rs("wallets.rs");
  assert.equal(
    (w.match(/let _busy = if ours \{ Some\(mgr\.busy\("Restarting FreeBank…"\)\?\) \} else \{ None \};\s*crate::recovery::job::encrypt\(/g) ?? []).length,
    2,
  );
  assert.equal((w.match(/crate::recovery::job::restart_after_encrypt\(/g) ?? []).length, 2, "no other place");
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

console.log(`nodedown: ${n} checks passed`);
