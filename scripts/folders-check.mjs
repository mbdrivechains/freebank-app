// Setup's data folder (src-tauri/src/node/detect.rs check_datadir, node/install.rs, src/lib/node.ts installStages,
// src/components/Setup.svelte), checked without a browser.
//
//   npm run check:folders
//
// Fails if a folder FreeBank can't use is again called an older FreeBank node's whatever it holds (or the words for
// either case drift), if another node's chain data (an eCash or Bitcoin node's folder) is ever offered the move or
// moved, if the install screen stops listing the folder's move as its own step (only when the install moves it), or if
// the backend stops moving the folder in that stage, so a move that fails (a mount point) marks "Save your name" again.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const src = (f) => readFileSync(path.resolve(here, "..", f), "utf8");
const setup = src("src/components/Setup.svelte");
const detect = src("src-tauri/src/node/detect.rs");
const install = src("src-tauri/src/node/install.rs");
const nodeTs = src("src/lib/node.ts");

const out = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/node.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(here, "..", "node_modules")],
});
const n_ = await import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));

let n = 0;
const check = (name, f) => {
  try {
    f();
    n++;
  } catch (e) {
    console.error(`folders: FAILED: ${name}\n${e.message}`);
    process.exit(1);
  }
};
// A Rust function's text, from its signature to the closing brace at the start of a line.
const rsFn = (text, start) => {
  const i = text.indexOf(start);
  assert.ok(i >= 0, `no ${start}`);
  return text.slice(i, text.indexOf("\n}\n", i) + 2);
};
// Rust's string continuation ("…\<newline>   …") as the one line the app shows.
const joined = (s) => s.replace(/\\\n\s*/g, "");

check("an older node's folder and anything else get their own words", () => {
  const f = joined(rsFn(detect, "pub fn check_datadir("));
  assert.ok(
    f.includes(
      `"This folder holds data from an older FreeBank node that this version can't use. It will be moved aside, and nothing is deleted."`
    ),
    "the older node's words"
  );
  assert.ok(
    f.includes(
      `"This folder already holds other files, not FreeBank's. It will be moved aside, and nothing is deleted. To leave it where it is, choose another data folder under Advanced."`
    ),
    "the other files' words"
  );
  assert.match(f, /let freebanks = FREEBANK_NAMES\.iter\(\)\.any\(\|n\| datadir\.join\(n\)\.exists\(\)\);/);
  assert.match(f, /let message = if freebanks \{\s*"This folder holds data from an older/);
  assert.match(f, /mk\("other", message\.into\(\), Some\(away_path\(datadir\)\)\)/, "both still the kind Setup moves aside");
  assert.match(
    detect,
    /const FREEBANK_NAMES: &\[&str\] = &\["mainblockhash\.dat", "bmm\.dat", "freebank\.conf", "freebankd\.pid"\];/,
    "only FreeBank's own names: blocks and chainstate are any node's"
  );
});

check("another node's chain data is never offered the move", () => {
  const f = joined(rsFn(detect, "pub fn check_datadir("));
  const node = f.indexOf(`if !freebanks && datadir.join("blocks").is_dir() && datadir.join("chainstate").is_dir() {`);
  assert.ok(node > 0, "blocks and chainstate, none of FreeBank's names");
  assert.ok(node < f.indexOf("let message = if freebanks {"), "before either moved-aside case");
  const branch = f.slice(node, f.indexOf("let message = if freebanks {"));
  assert.match(
    branch,
    /mk\(\s*"node",\s*"This folder holds another node's chain data, so FreeBank won't move it\. Choose another data folder under Advanced\."\s*\.into\(\),\s*None,\s*\)/,
    "its words, and no place to move it to"
  );
  // The install refuses it, whatever the screen sent; the move's rule never takes it.
  assert.match(rsFn(install, "async fn install("), /if dd\.kind == "node" \|\| \(dd\.kind == "other" && !move_aside\) \{\s*return Err\(dd\.message\);/);
  assert.doesNotMatch(rsFn(install, "fn moves_aside("), /"node"/);
  // The screen: no checkbox (that is only for "other"), the button disabled with its words, said once.
  assert.match(setup, /\$: installBlocked =\s*datadir\?\.kind === "node"\s*\? datadir\.message/, "first, whatever else is open");
  assert.match(setup, /\{#if datadir && datadir\.kind === "other"\}\s*<label class="aside-box">\s*<input type="checkbox" bind:checked=\{moveAside\} \/>/);
  assert.match(setup, /\{:else if datadir && datadir\.message && datadir\.kind !== "earlier" && datadir\.kind !== "node"\}/, "not said twice");
  assert.match(setup, /<button class="wide" on:click=\{firstClick\(startInstall\)\} disabled=\{!!installBlocked\}>/);
  assert.match(setup, /\{#if installBlocked\}<p class="blocked-why">\{installBlocked\}<\/p>\{\/if\}/);
  assert.match(nodeTs, /kind: "new" \| "ours" \| "other" \| "node" \| "earlier";/);
});

check("the tick's words fit both folders it is asked for", () => {
  assert.match(setup, /datadir\?\.kind === "other" && !moveAside\s*\? "Tick the box above so the folder can be moved aside first\."/);
  assert.doesNotMatch(setup, /so the old data can be moved aside/);
});

check("the folder's move is its own step, listed only when the install moves it (behaviour)", () => {
  const ids = (p) => n_.installStages(p).map(([id]) => id);
  const base = ["release", "signature", "download", "verify", "unpack", "config", "start"];
  assert.deepEqual(ids(null), base, "before an install");
  assert.deepEqual(ids({ stage: "release", aside: false }), base);
  assert.deepEqual(ids({ stage: "aside", aside: true }), ["release", "signature", "download", "verify", "unpack", "aside", "config", "start"]);
  const step = n_.installStages({ aside: true }).find(([id]) => id === "aside");
  assert.deepEqual(step, ["aside", "Move the folder aside"]);
  // The download keeps its place in both lists (Setup's bar reads it from the full list).
  const dl = (l) => l.findIndex(([id]) => id === "download");
  assert.equal(dl(n_.installStages({ aside: false })), dl(n_.INSTALL_STAGES));
  assert.equal(dl(n_.installStages({ aside: true })), dl(n_.INSTALL_STAGES));
  // The other labels as they were.
  assert.deepEqual(
    n_.installStages(null).map(([, l]) => l),
    ["Find the newest release", "Check its signature", "Download", "Check it against the signed checksums", "Unpack", "Save your name", "Start FreeBank"]
  );
  assert.match(nodeTs, /export interface InstallProgress \{[\s\S]*?\n  aside: boolean;\n\}/);
});

check("Setup lists installStages and marks the stage the backend is in", () => {
  assert.match(setup, /\$: stages = installStages\(install\);/);
  assert.match(setup, /\$: stageIndex = install \? stages\.findIndex\(\(\[id\]\) => id === install!\.stage\) : -1;/);
  assert.match(setup, /\{#each stages as \[id, label\], i\}/);
  assert.match(setup, /\{@const state = install\?\.error && i === stageIndex \? "failed"/, "the failed mark on the current stage");
  assert.doesNotMatch(setup, /\{#each (STAGES|INSTALL_STAGES) as/, "never the full list");
});

check("the backend moves the folder in the aside stage, and says so from the start", () => {
  const f = rsFn(install, "async fn install(");
  assert.match(f, /let aside = moves_aside\(&dd, move_aside\);/);
  assert.match(f, /s\.stage = "release"\.into\(\);\s*s\.aside = aside;/, "set with the first stage");
  const stage = f.indexOf(`s.stage = if aside { "aside" } else { "config" }.into();`);
  const settle = f.indexOf("settle_datadir(&d, &dd, &created, move_aside)");
  const config = f.indexOf(`set(&p, |s| s.stage = "config".into());`);
  const write = f.indexOf("std::fs::create_dir_all(&datadir)");
  assert.ok(stage > 0 && stage < settle && settle < config && config < write, "aside, the move, then config for the rest");
  assert.match(rsFn(install, "fn settle_datadir_with("), /if !moves_aside\(seen, move_aside\) \{\s*return Ok\(None\);/);
  assert.match(
    rsFn(install, "fn moves_aside("),
    /seen\.kind == "other" \|\| \(seen\.kind == "earlier" && move_aside\)/,
    "the same rule decides the step and the move"
  );
  assert.match(install, /pub aside: bool,/);
});

console.log(`folders: ${n} checks passed`);
