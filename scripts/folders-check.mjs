// Setup's data folder (src-tauri/src/node/detect.rs check_datadir, node/install.rs, src/lib/node.ts installStages,
// src/components/Setup.svelte), checked without a browser.
//
//   npm run check:folders
//
// Fails if a folder FreeBank can't use is again called an older FreeBank node's whatever it holds (or the words for
// either case drift, or stop naming the folder checked), if another node's chain data (an eCash or Bitcoin node's
// folder) is ever offered the move or moved, if the install screen stops listing the folder's move as its own step
// (only when the install moves it), if the backend stops moving the folder in that stage, so a move that fails (a
// mount point) marks "Save your name" again, if the move stops going where the card's "Move to" said (while that name
// is free) or the step stops saying where it went, if the name goes back to a raw unix time or a reader of moved
// names stops taking the dated form, if either old-chain tidy could delete a folder holding a wallet or keys (the
// eCash node's: besides FreeBank's own watch-only wallets), or if setup installs by itself after Remove FreeBank or a
// save under Advanced (another folder, or before any install) instead of waiting for Install, or stops carrying on in
// a first run, or if Advanced stops showing the folder as saved after a save (its button lit, the typed parent kept)
// or saving that folder again could nest the network's folder inside it, or if Advanced's "Defaults" stops taking the
// network's own values (network.rs; the app's own eCash stack's addresses while it has one) or Advanced on the eCash
// node screen shuts again at each look, or if a placeholder or the hint for another computer's enforcer names a port
// that isn't the network's, or if a fresh Advanced form can say it holds typed addresses, or an unedited one stops
// following the saved settings when they change elsewhere (an edited one must stay as typed), or if a folder setup
// uses as it is goes back to "this folder", or the Node tab stops naming the folder FreeBank last moved aside while it
// is there (or names an older one once it has gone), or a screen or Obliterate's list names grpcurl.
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const src = (f) => readFileSync(path.resolve(here, "..", f), "utf8");
const setup = src("src/components/Setup.svelte");
const detect = src("src-tauri/src/node/detect.rs");
const install = src("src-tauri/src/node/install.rs");
const nodeTs = src("src/lib/node.ts");
const commands = src("src-tauri/src/node/commands.rs");
const nodeMod = src("src-tauri/src/node/mod.rs");
const recovery = src("src-tauri/src/recovery/mod.rs");
const restart = src("src-tauri/src/node/restart.rs");
const obliterate = src("src-tauri/src/node/obliterate.rs");
const security = src("src-tauri/src/security.rs");
const job = src("src-tauri/src/recovery/job.rs");
const stack = src("src-tauri/src/stack.rs");
const ecashWallet = src("src-tauri/src/ecash/wallet.rs");
const processRs = src("src-tauri/src/node/process.rs");
const adv = src("src/components/AdvancedSettings.svelte");
const nodeSettings = src("src/components/NodeSettings.svelte");
const ecashLogin = src("src/components/EcashLogin.svelte");
const network = src("src-tauri/src/network.rs");

const out = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/node.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(here, "..", "node_modules")],
});
const n_ = await import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));
const ecashOut = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/ecash.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(here, "..", "node_modules")],
});
const e_ = await import("data:text/javascript," + encodeURIComponent(ecashOut.outputFiles[0].text));
const firstOut = buildSync({
  entryPoints: [path.resolve(here, "..", "src/lib/ecashFirst.ts")],
  bundle: true,
  format: "esm",
  write: false,
  logLevel: "error",
  nodePaths: [path.resolve(here, "..", "node_modules")],
});
const f_ = await import("data:text/javascript," + encodeURIComponent(firstOut.outputFiles[0].text));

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

// A sentence that starts with the folder checked: format!("{} …", datadir.display()), as the mount words do.
const named = (f, words) => {
  const i = f.indexOf(`"{} ${words}",`);
  assert.ok(i >= 0, `"{} ${words}"`);
  assert.match(f.slice(i), /^"[^"]*",\s*datadir\.display\(\)\s*\)/, `the folder checked fills the {} of "${words.slice(0, 30)}…"`);
};

check("an older node's folder and anything else get their own words, each naming the folder", () => {
  const f = joined(rsFn(detect, "pub fn check_datadir("));
  named(f, "holds data from an older FreeBank node that this version can't use. It will be moved aside, and nothing is deleted.");
  named(
    f,
    "already holds other files, not FreeBank's. It will be moved aside, and nothing is deleted. To leave it where it is, choose another data folder under Advanced."
  );
  assert.doesNotMatch(f, /"This folder (holds data|already holds other|holds another node)/, "never the unnamed form");
  assert.match(f, /let freebanks = FREEBANK_NAMES\.iter\(\)\.any\(\|n\| datadir\.join\(n\)\.exists\(\)\);/);
  assert.match(f, /let message = if freebanks \{\s*format!\(\s*"\{\} holds data from an older/);
  assert.match(f, /mk\("other", message, Some\(away_path\(datadir\)\)\)/, "both still the kind Setup moves aside");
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
  named(branch, "holds another node's chain data, so FreeBank won't move it. Choose another data folder under Advanced.");
  assert.match(branch, /mk\(\s*"node",\s*format!\([\s\S]*?\),\s*None,\s*\)/, "its words, and no place to move it to");
  // The install refuses it, whatever the screen sent; the move's rule never takes it.
  assert.match(rsFn(install, "async fn install_release("), /if dd\.kind == "node" \|\| \(dd\.kind == "other" && !move_aside\) \{\s*return Err\(dd\.message\);/);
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
  assert.match(nodeTs, /export interface InstallProgress \{[\s\S]*?\n  aside: boolean;\n[\s\S]*?\}/);
});

check("Setup lists installStages and marks the stage the backend is in", () => {
  assert.match(setup, /\$: stages = installStages\(install\);/);
  assert.match(setup, /\$: stageIndex = install \? stages\.findIndex\(\(\[id\]\) => id === install!\.stage\) : -1;/);
  assert.match(setup, /\{#each stages as \[id, label\], i\}/);
  assert.match(setup, /\{@const state = install\?\.error && i === stageIndex \? "failed"/, "the failed mark on the current stage");
  assert.doesNotMatch(setup, /\{#each (STAGES|INSTALL_STAGES) as/, "never the full list");
});

check("the backend moves the folder in the aside stage, and says so from the start", () => {
  const f = rsFn(install, "async fn install_release(");
  assert.match(f, /let aside = moves_aside\(&dd, move_aside\);/);
  assert.match(f, /s\.stage = "release"\.into\(\);\s*s\.aside = aside;/, "set with the first stage");
  const stage = f.indexOf(`s.stage = if aside { "aside" } else { "config" }.into();`);
  const settle = f.indexOf("settle_datadir(&d, &dd, &created, move_aside)");
  const config = f.indexOf(`s.stage = "config".into();\n        s.moved_to = moved.clone();`);
  const write = f.indexOf("configure(&mut s2, &settings.datadir, creates_datadir, moved, tag_name, &tag)?;");
  assert.ok(stage > 0 && stage < settle && settle < config && config < write, "aside, the move, then config for the rest");
  assert.match(rsFn(install, "fn settle_datadir_with("), /if !moves_aside\(seen, move_aside\) \{\s*return Ok\(None\);/);
  assert.match(
    rsFn(install, "fn moves_aside("),
    /seen\.kind == "other" \|\| \(seen\.kind == "earlier" && move_aside\)/,
    "the same rule decides the step and the move"
  );
  assert.match(install, /pub aside: bool,/);
});

check("the move goes where the card's \"Move to\" said, while that name is free", () => {
  // Picked once, when the card comes up, and sent with the install.
  assert.equal(setup.split("await node.datadirCheck()").length - 1, 1, "one look per card");
  assert.match(setup, /await node\.installStart\(tag, datadir\?\.kind === "earlier" \? earlier === "fresh" : moveAside, datadir\?\.away \?\? null\);/);
  assert.match(nodeTs, /installStart: \(tag: string, moveAside: boolean, away: string \| null\) =>\s*tauriInvoke\("install_start", \{ tag, moveAside, away \}\)/);
  assert.match(commands, /pub async fn install_start\(mgr: State<'_, Mgr>, tag: String, move_aside: bool, away: Option<String>\)/);
  assert.match(commands, /install::run\(mgr\.inner\(\)\.clone\(\), tag, move_aside, away\)/);
  assert.match(install, /let result = install\(&mgr, &tag_name, move_aside, away\)\.await;/);
  // Used only if it is a name setup gives this folder (beside it, <name>.old-<stamp>): the screen can't send it
  // anywhere else.
  const f = rsFn(install, "async fn install_release(");
  const shown = f.indexOf("if let Some(a) = shown.filter(|a| detect::is_away_name(&datadir, a)) {");
  assert.ok(shown > 0 && shown < f.indexOf("settle_datadir(&d, &dd, &created, move_aside)"), "before the move");
  assert.match(f.slice(shown), /^[^\n]*\n\s*dd\.away = Some\(a\);/);
  const is = rsFn(detect, "pub(crate) fn is_away_name(");
  assert.match(is, /a\.parent\(\) == datadir\.parent\(\)/, "beside the folder");
  assert.match(is, /let prefix = format!\("\{\}\.old-", name\.to_string_lossy\(\)\);/);
  assert.match(is, /strip_prefix\(&prefix\)\)\.is_some_and\(super::aside_stamp\)/);
  // At the move: that name if still free, else a fresh one.
  assert.match(
    rsFn(install, "fn settle_datadir_with("),
    /let away = seen\s*\.away\s*\.clone\(\)\s*\.filter\(\|a\| std::fs::symlink_metadata\(a\)\.is_err\(\)\)\s*\.unwrap_or_else\(\|\| detect::away_path\(datadir\)\);\s*crate::fsmove::move_with\(datadir, Path::new\(&away\), rename\)/
  );
});

check("the step says where the folder went", () => {
  assert.match(install, /\/\/\/ Where the folder went once moved[^\n]*\n    pub moved_to: Option<String>,/);
  assert.match(nodeTs, /\n  moved_to: string \| null;\n/);
  assert.match(rsFn(install, "async fn install_release("), /s\.stage = "config"\.into\(\);\s*s\.moved_to = moved\.clone\(\);/);
  assert.match(
    setup,
    /\{#if id === "aside" && state === "done" && install\?\.moved_to\}\s*(<!--[^>]*-->\s*)?<span class="stage-note">Moved to <PathText path=\{install\.moved_to\} \/><\/span>\s*\{\/if\}/
  );
});

check("the moved name reads as a date and time, every reader of moved names takes it, and no tidy deletes keys", () => {
  const away = rsFn(detect, "pub(crate) fn away_path(");
  assert.match(away, /let stamp = crate::recovery::stamp\(\);/);
  // Beside the folder by its name, a path written with a slash at the end too.
  assert.match(away, /let mut away = name\.to_os_string\(\);\s*away\.push\(format!\("\.old-\{\}", stamp\)\);\s*datadir\.with_file_name\(away\)/);
  assert.match(rsFn(recovery, "pub(crate) fn stamp("), /"\{:04\}\{:02\}\{:02\}-\{:02\}\{:02\}\{:02\}"/, "YYYYMMDD-HHMMSS");
  assert.match(restart, /real\.join\(format!\("old-chain-\{\}", crate::recovery::stamp\(\)\)\)/);
  // A restore's folder for the wallet it replaced, beside the data folder, is named the same way.
  assert.match(rsFn(job, "pub(crate) fn move_wallet_aside("), /let base = format!\("\{\}\.old-\{\}", name, stamp\(\)\);/);
  assert.doesNotMatch(rsFn(job, "pub(crate) fn move_wallet_aside("), /secs/, "no unix time");
  // One grammar for the stamp, both forms, and the dated form after every unix time.
  const order = rsFn(nodeMod, "pub fn aside_order(");
  assert.match(order, /\[d, t\] if dated\(d, t\) => Some\(\(true,/);
  assert.match(order, /\[d, t, n\] if dated\(d, t\) => Some\(\(true,/);
  assert.match(order, /\[t\] => Some\(\(false,/);
  assert.match(order, /\[t, n\] => Some\(\(false,/);
  assert.match(order, /let dated = \|d: &str, t: &str\| d\.len\(\) == 8 && t\.len\(\) == 6;/);
  assert.match(rsFn(nodeMod, "pub fn aside_stamp("), /aside_order\(rest\)\.is_some\(\)/);
  // The readers: the old chains' tidy (newest first), Remove FreeBank's look-alikes, and the moved wallets.
  assert.match(rsFn(restart, "fn old_chain_folders("), /let stamp = crate::node::aside_order;/);
  assert.doesNotMatch(rsFn(restart, "fn old_chain_folders("), /split_once\('-'\)/, "no stamp parsed by hand");
  // The tidy deletes only chain data: nothing else at the top, and no wallet or keys anywhere inside.
  assert.match(rsFn(restart, "fn old_chain_folders("), /if only_chain_data\(&e\.path\(\)\) && !holds_keys\(&e\.path\(\)\) \{/);
  assert.match(rsFn(restart, "pub fn tidy("), /for p in old_chain_folders\(datadir\)\.into_iter\(\)\.skip\(KEEP_OLD_CHAINS\)/);
  assert.match(rsFn(restart, "fn holds_keys("), /let Ok\(rd\) = std::fs::read_dir\(&d\) else \{ return true \};/, "unreadable: kept");
  assert.match(rsFn(restart, "fn holds_keys("), /let keyish = crate::node::keyish;/);
  // The eCash node's old chains: never one with a wallet or keys besides FreeBank's own watch-only wallets, and such a
  // folder isn't counted among the newest.
  const tidy = rsFn(stack, "fn tidy_old_chains_in(");
  const guard = tidy.indexOf(".filter(|d| !holds_others_keys(d))");
  assert.ok(guard > 0 && guard < tidy.indexOf(".skip(crate::node::restart::KEEP_OLD_CHAINS)"), "before the newest are counted");
  const others = rsFn(stack, "fn holds_others_keys(");
  assert.match(others, /let Ok\(rd\) = std::fs::read_dir\(&d\) else \{ return true \};/, "unreadable: kept");
  assert.match(others, /if is_dir && crate::ecash::wallet::is_own_name\(&n\) \{\s*continue;/);
  assert.match(others, /if in_wallets \{\s*return true;/, "any other wallet in wallets/");
  assert.match(others, /\} else if crate::node::keyish\(&n\) \{\s*return true;/);
  assert.match(rsFn(ecashWallet, "pub fn is_own_name("), /strip_prefix\("freebank-ecash-"\)\s*\.or_else\(\|\| name\.strip_prefix\("freebank-bids-"\)\)/);
  assert.match(rsFn(ecashWallet, "pub fn names("), /\(format!\("freebank-ecash-\{\}", fingerprint\), format!\("freebank-bids-\{\}", fingerprint\)\)/, "the same two names");
  assert.match(rsFn(obliterate, "fn look_alikes("), /super::aside_stamp\(n\.strip_prefix\(&prefix\)\?\)/);
  assert.match(rsFn(security, "pub fn aside_folders("), /n\.strip_prefix\(&prefix\)\.is_some_and\(crate::node::aside_stamp\)/);
});

check("setup waits for Install after Remove FreeBank and after a save under Advanced; a first run carries on", () => {
  // The install card goes on by itself only with nothing to decide, and never while the settings say to wait.
  const show = setup.slice(setup.indexOf("async function showInstall(go = true) {"));
  assert.match(
    show.slice(0, show.indexOf("\n  }\n")),
    /if \(go && !info\?\.settings\.install_waits && !problem && \(datadir\?\.kind === "new" \|\| datadir\?\.kind === "ours"\)\) \{\s*await startInstall\(\);\s*\}/
  );
  assert.equal(setup.split("await startInstall()").length - 1, 1, "no other way into the install by itself");
  // Each look reads the settings afresh: Remove's Done mounts setup again (it looks on mount), an Advanced save looks
  // again; a first run gets there through the same look, and an installed node starts (the eCash update's way on).
  assert.match(setup, /onMount\(\(\) => \{\s*settingsOpen = false;\s*check\(\);\s*\}\);/);
  assert.match(rsFn(setup.replace(/\n  }\n/g, "\n}\n"), "async function look(auto: boolean) {"), /info = await node\.setupInfo\(\);/);
  assert.match(setup, /async function proceed\(\) \{\s*if \(info\?\.installed\) \{\s*await startNode\(\);\s*\} else \{\s*await showInstall\(\);\s*\}\s*\}/);
  const saves = setup.match(/<AdvancedSettings[\s\S]*?\/>/g) ?? [];
  assert.ok(saves.length >= 4, "the Advanced forms on setup's screens");
  for (const a of saves) assert.match(a, /on:saved=\{\(\) => check\(\)\}/);
  assert.match(nodeTs, /\n  install_waits: boolean;\n/);
  // Kept in the settings, so a restart waits too: set by Remove and by such a save, off by default (a first run, and
  // settings from before), cleared by every install.
  assert.match(nodeMod, /\n    pub install_waits: bool,\n/);
  assert.match(nodeMod.slice(nodeMod.indexOf("pub fn on(n: &crate::network::Network) -> Self {")), /^[^]*?install_waits: false,\n        \}\n    \}/);
  assert.match(nodeMod, /pub fn record_install\(&mut self, tag: &str\) \{\s*self\.installed_tag = Some\(tag\.to_owned\(\)\);\s*self\.install_waits = false;\s*\}/);
  // Cleared by every install (configure); an update changes only the release, so a folder saved since still waits
  // for its card, and the update doesn't start the node there.
  assert.match(rsFn(install, "fn configure("), /\n    s\.record_install\(tag\);\n/);
  assert.equal(install.split(".record_install(").length - 1, 1, "only the install's");
  const upd = rsFn(install, "async fn update_to(");
  assert.match(upd, /s\.installed_tag = Some\(tag\.clone\(\)\);\s*let waits = s\.install_waits;\s*mgr\.save_settings\(s\)\.await\?;/);
  assert.match(upd, /if \(running \|\| crate::network::below_min\(net, old\)\) && !waits \{\s*super::process::start\(mgr\)\.await\?;/);
  assert.equal(install.split("installed_tag = Some(").length - 1, 1, "the update's alone");
  const remove = rsFn(processRs, "async fn remove_programs_with(");
  const set = remove.indexOf("s.install_waits = true;");
  assert.ok(set > remove.indexOf("s.installed_tag = None;") && set < remove.indexOf("mgr.save_settings(s.clone()).await?;"), "saved with the removal");
  assert.match(commands, /pub async fn setup_save\(mgr: State<'_, Mgr>, input: SettingsInput\) -> Result<Settings, String> \{\s*save_setup\(&mgr, input, crate::network::current\(\)\)\.await\s*\}/);
  const save = rsFn(commands, "pub(crate) async fn save_setup(");
  const waits = save.indexOf("if s.installed_tag.is_none() || Path::new(&fitted) != Path::new(&s.datadir) {");
  assert.ok(waits > 0 && waits < save.indexOf("s.datadir = fitted;"), "compared with the folder before");
  assert.match(save.slice(waits), /^[^\n]*\n\s*s\.install_waits = true;/);
});

check("after a save, Advanced shows the folder as saved, and saving it again keeps it", () => {
  // Every field from the saved settings: when the form opens and after each save, so nothing edited leaves the button
  // unlit and the folder shown is the one checked (on easynet, its own folder inside the one typed).
  assert.match(
    adv,
    /function fill\(s: SettingsInput\) \{\s*rest = s\.rest;\s*enforcer = s\.enforcer;\s*datadir = s\.datadir;\s*rpcPort = s\.rpc_port;\s*p2pPort = s\.p2p_port;\s*\}/
  );
  assert.match(adv, /let base: SettingsInput = settings;\s*fill\(settings\);/);
  assert.match(adv, /const s = await node\.saveSettings\(\{[\s\S]*?\}\);\s*settings = s;\s*base = s;\s*fill\(s\);\s*dispatch\("saved", s\);/);
  assert.match(
    adv,
    /\$: dirty =\s*rest !== settings\.rest \|\|\s*enforcer !== settings\.enforcer \|\|\s*datadir !== settings\.datadir \|\|\s*Number\(rpcPort\) !== settings\.rpc_port \|\|\s*Number\(p2pPort\) !== settings\.p2p_port;/
  );
  assert.match(adv, /disabled=\{!dirty \|\| saving \|\| !!lockedReason\}/);
  // The backend saves the network's folder inside the one typed only if it isn't that folder already.
  // Saved as a path: a slash at the end (pasted) gone, so the folder's moved-aside name falls beside it.
  assert.match(rsFn(commands, "pub(crate) async fn save_setup("), /let datadir: std::path::PathBuf = Path::new\(input\.datadir\.trim\(\)\)\.components\(\)\.collect\(\);/);
  assert.match(rsFn(commands, "pub(crate) async fn save_setup("), /let fitted = crate::network::fit_datadir\(net, &datadir\);/);
  assert.match(
    rsFn(network, "pub fn fit_datadir("),
    /Some\(f\) if chosen\.file_name\(\)\.and_then\(\|x\| x\.to_str\(\)\) != Some\(f\) => chosen\.join\(f\),\s*_ => chosen\.to_path_buf\(\),/
  );
});

check("Advanced's Defaults are the network's own, and Advanced stays open across looks", () => {
  // Defaults: the values a new install on this network has (Settings::on, from network.rs), sent with setup_info; no
  // addresses or ports written into the form itself.
  const script = adv.slice(adv.indexOf("<script"), adv.indexOf("</script>"));
  assert.match(script, /export let defaults: SettingsInput;/);
  assert.match(script, /function reset\(\) \{\s*fill\(defaults\);\s*\}/);
  assert.doesNotMatch(script, /127\.0\.0\.1|\b(8454|8455|18302|50051|28454|28455|28532|28551)\b/, "no network's values in the form");
  for (const [file, text] of [["Setup.svelte", setup], ["NodeSettings.svelte", nodeSettings]]) {
    const forms = text.match(/<AdvancedSettings[\s\S]*?\/>/g) ?? [];
    assert.ok(forms.length > 0, file);
    for (const f of forms) assert.match(f, /defaults=\{info\.defaults\}/, `${file}: ${f}`);
  }
  assert.match(nodeTs, /\n  defaults: SettingsInput;\n/);
  assert.match(rsFn(commands, "pub async fn setup_info("), /defaults: Defaults::of\(crate::network::current\(\), &settings\),/);
  assert.match(commands, /impl Defaults \{\s*pub fn of\(n: &crate::network::Network, settings: &Settings\) -> Self \{\s*let s = Settings::on\(n\);/);
  assert.match(nodeMod, /impl Default for Settings \{\s*fn default\(\) -> Self \{\s*Self::on\(crate::network::current\(\)\)\s*\}\s*\}/);
  const on = nodeMod.slice(nodeMod.indexOf("pub fn on(n: &crate::network::Network) -> Self {"));
  assert.match(on, /^[^]*?rest: n\.rest\.into\(\),\s*enforcer: n\.enforcer\.into\(\),\s*datadir: \(n\.datadir\)\(\)\.to_string_lossy\(\)\.into_owned\(\),\s*rpc_port: n\.rpc_port,\s*p2p_port: n\.p2p_port,/);
  // Open: when the eCash node is found (first show, or once it turns up), else as the user left it; a look replacing
  // `stack` never shuts it.
  assert.match(setup, /\$: stackFound = !!stack\?\.found;\s*\$: if \(stackFound\) advOpen = true;/);
  const forms = setup.match(/<AdvancedSettings[\s\S]*?\/>/g);
  assert.equal(forms.filter((f) => /bind:open=\{advOpen\}/.test(f)).length, 1, "the eCash node screen's");
  for (const f of forms) assert.doesNotMatch(f, /\bopen=\{[^}]*stack/, "never open={…stack…}, which each look sends again");
});

check("no port that isn't the network's: the own stack's in Defaults, the placeholders, the other computer's hint", () => {
  // Defaults: while the app has its own eCash stack, its addresses on the ports it was given, as use_own points
  // FreeBank; the network's otherwise.
  assert.match(
    rsFn(commands, "impl Defaults {"),
    /let \(rest, enforcer\) = match &settings\.stack \{\s*Some\(own\) => \(own\.rest\(\), own\.enforcer\(\)\),\s*None => \(s\.rest, s\.enforcer\),\s*\};\s*Defaults \{ rest, enforcer, datadir: s\.datadir, rpc_port: s\.rpc_port, p2p_port: s\.p2p_port \}/
  );
  assert.match(stack, /pub fn rest\(&self\) -> String \{\s*format!\("127\.0\.0\.1:\{\}", self\.ports\.rpc\)\s*\}/);
  assert.match(stack, /pub fn enforcer\(&self\) -> String \{\s*format!\("127\.0\.0\.1:\{\}", self\.ports\.grpc\)\s*\}/);
  assert.match(rsFn(stack, "pub fn use_own("), /settings\.rest = st\.rest\(\);\s*settings\.enforcer = st\.enforcer\(\);\s*settings\.l1_rpc = Some\(st\.rest\(\)\);/);
  // The placeholders: the defaults sent with setup_info, and the eCash login's address in use (nothing before it loads).
  assert.match(adv, /bind:value=\{rest\} spellcheck="false" placeholder=\{defaults\.rest\}/);
  assert.match(adv, /bind:value=\{enforcer\} spellcheck="false" placeholder=\{defaults\.enforcer\}/);
  assert.doesNotMatch(adv, /127\.0\.0\.1|\b(8454|8455|18302|50051)\b/, "no address or port written into the form");
  assert.match(ecashLogin, /placeholder=\{login\?\.rpc \?\? ""\}/);
  assert.doesNotMatch(ecashLogin, /127\.0\.0\.1|\b(18302|50051)\b/);
  // Another computer's enforcer not found: the hint names the port FreeBank tried first, the network's.
  assert.match(setup, /its enforcer needs <code>--serve-grpc-addr=<\/code>\s*its address and port \{remote\.enforcer_port\}\. FreeBank tried \{remote\.tried\.join\(", "\)\}\./);
  assert.doesNotMatch(setup, /\b50051\b/);
  assert.match(rsFn(stack, "pub async fn find_remote("), /let \(node_ports, enf_ports\) = remote_ports\(n, port\);\s*out\.enforcer_port = enf_ports\[0\];/);
  assert.match(rsFn(stack, "fn remote_ports("), /let enf_ports: Vec<u16> = \[port_of\(n\.enforcer\), own\.map\(\|s\| s\.grpc\)\]/);
  // Each address tried once, in order: the first try kept.
  assert.match(rsFn(stack, "fn remote_ports("), /\(each_once\(node_ports\), each_once\(enf_ports\)\)/);
  assert.match(rsFn(stack, "fn each_once("), /let mut seen = std::collections::HashSet::new\(\);\s*ports\.retain\(\|p\| seen\.insert\(\*p\)\);/);
  assert.doesNotMatch(rsFn(stack, "fn remote_ports("), /\.dedup\(\)/);
  assert.match(src("src/lib/network.ts"), /\n  enforcer_port: number;\n/);
});

check("a fresh Advanced form holds nothing typed, and an unedited one follows the saved settings", () => {
  // "edited" goes out once the form is mounted (sent while it is made, nobody listens yet), and only from there.
  assert.match(adv, /let mounted = false;\s*onMount\(\(\) => \(mounted = true\)\);\s*\$: if \(mounted\) dispatch\("edited", rest !== settings\.rest \|\| enforcer !== settings\.enforcer\);/);
  assert.equal(adv.split('dispatch("edited"').length - 1, 1, "one place sends it");
  // The saved settings changing elsewhere: refilled only when unedited, from the values it was last filled from.
  assert.match(adv, /\$: follow\(settings\);/);
  assert.match(
    adv,
    /function follow\(s: Settings\) \{\s*const refill = refillAfter\(\{ rest, enforcer, datadir, rpc_port: rpcPort, p2p_port: p2pPort \}, base, s\);\s*if \(refill === null\) return;\s*base = s;\s*if \(refill\) fill\(s\);\s*\}/
  );
  assert.match(adv, /function reset\(\) \{\s*fill\(defaults\);\s*\}/, "Defaults fills, it doesn't move what the form was filled from");
  const saved = { rest: "127.0.0.1:28532", enforcer: "127.0.0.1:28551", datadir: "/h/.freebank-easynet/easynet", rpc_port: 28454, p2p_port: 28455 };
  const moved = { ...saved, rest: "127.0.0.1:28536" };
  assert.equal(n_.refillAfter(saved, saved, { ...saved }), null, "nothing saved changed");
  assert.equal(n_.refillAfter(saved, saved, moved), true, "unedited: follows the own node's moved port");
  assert.equal(n_.refillAfter({ ...saved, rpc_port: "28454" }, saved, moved), true, "a port as typed text is the same number");
  assert.equal(n_.refillAfter({ ...saved, rest: "10.1.2.3:9999" }, saved, moved), false, "edited: left as typed");
  assert.equal(n_.refillAfter({ ...saved, datadir: "/h/other" }, saved, moved), false);
  assert.equal(n_.refillAfter({ ...saved, p2p_port: 1111 }, saved, moved), false);
  assert.equal(n_.sameInput(saved, { ...saved, enforcer: "127.0.0.1:50051" }), false);
});

check("setup's list names the ports the app's own eCash node was given, from the moment they are saved", () => {
  // The install saves its ports, then shows the next step; setup reads the saved settings again at each new step.
  assert.match(rsFn(stack, "async fn install_stack("), /mgr\.save_settings\(settings\)\.await\?;\s*set\(\|p\| p\.stage = "start"\.into\(\)\);/);
  const watch = setup.slice(setup.indexOf("function watchOwn() {"), setup.indexOf("function watchSyncingOwn() {"));
  assert.match(
    watch,
    /let step = "";\s*listOld = true;\s*poll\(async \(\) => \{\s*ownProg = await ownStack\.progress\(\)\.catch\(\(\) => ownProg\);[\s\S]*?if \(ownProg && ownProg\.stage !== step\) \{\s*step = ownProg\.stage;\s*info = await node\.setupInfo\(\)\.catch\(\(\) => info\);\s*\}\s*if \(ownProg && !ownProg\.running\)/
  );
  // The list and Advanced read those settings.
  assert.match(setup, /eCash node at <code>\{info\?\.settings\.rest\}<\/code>/);
  assert.match(setup, /Enforcer at <code>\{info\?\.settings\.enforcer\}<\/code>/);
});

check("setup's list hides behind the eCash node's steps, and comes back only with a fresh check", () => {
  // Hidden while an install or update runs, and after one ends until the list is checked again.
  assert.match(setup, /\{:else if stack && !listOld && \(stack\.found \|\| \(!ownStepsShow && !ownStarting\)\)\}/);
  assert.match(setup, /let listOld = false;\s*function setStack\(c: StackCheck\) \{\s*stack = c;\s*listOld = false;\s*\}/);
  assert.equal(setup.match(/(?<![\w.$])stack = /g)?.length, 1, "the list's check is set in one place, which marks it fresh");
  const watch = setup.slice(setup.indexOf("function watchOwn() {"), setup.indexOf("function watchSyncingOwn() {"));
  assert.match(watch, /^function watchOwn\(\) \{\s*let step = "";\s*listOld = true;/);
  // Stopped or failed: checked again before the list shows.
  assert.match(
    watch,
    /\} else \{\s*own = await ownStack\.status\(true\)\.catch\(\(\) => own\);[\s\S]*?const c = await node\.stackCheck\(\)\.catch\(\(\) => null\);\s*if \(c\) setStack\(c\);\s*\}/
  );
  assert.match(setup, /held = \{ stack: next \};\s*else setStack\(next\);/);
  // check() stops any watchOwn: steps it last read as running give way to what check() reads, found or not.
  const f = setup.slice(setup.indexOf("async function look(auto: boolean) {"), setup.indexOf("async function proceed() {"));
  assert.match(f, /const p = ownInstalling;\s*(?:\/\/[^\n]*\s*)*if \(!p\?\.running && ownProg\?\.running\) ownProg = p;\s*if \(p\?\.running\) \{/);
  assert.match(f, /const p = await ownStack\.progress\(\)\.catch\(\(\) => null\);\s*if \(p\?\.running\) \{\s*ownProg = p;\s*watchOwn\(\);\s*\} else if \(ownProg\?\.running\) ownProg = p;/);
  assert.match(setup, /setStack\(held\.stack\);/);
});

check("Settings' connection and eCash login follow the saved addresses while open; typed ones stay", () => {
  // Node settings: read again every 5 s while open, never two reads at once.
  assert.match(nodeSettings, /async function load\(\) \{\s*if \(loading\) return;\s*loading = true;\s*try \{\s*\[info, st\] = await Promise\.all\(\[node\.setupInfo\(\), node\.status\(\)\]\);/);
  assert.match(nodeSettings, /onMount\(\(\) => \{\s*load\(\);\s*timer = setInterval\(load, 5000\);\s*\}\);\s*onDestroy\(\(\) => clearInterval\(timer\)\);/);
  assert.match(nodeSettings, /<AdvancedSettings\s+settings=\{info\.settings\}/, "Advanced follows them (refillAfter) while unedited");
  // The eCash login: read again every 5 s, refilled only while nothing is typed; a save fills it from what was saved.
  assert.match(ecashLogin, /function fill\(l: EcashLogin\) \{\s*login = l;\s*rpc = l\.l1_rpc;\s*datadir = l\.l1_datadir;\s*user = l\.user;\s*filled = \{ rpc, datadir, user \};\s*\}/);
  assert.match(ecashLogin, /async function reread\(\) \{\s*const l = await ecashLoginGet\(\)\.catch\(\(\) => null\);\s*if \(!l\) return;\s*if \(loginUntouched\(\{ rpc, datadir, user \}, password, filled\)\) fill\(l\);\s*else login = l;\s*\}/);
  assert.match(ecashLogin, /fill\(await ecashLoginGet\(\)\);[\s\S]*?timer = setInterval\(reread, 5000\);\s*\}\);\s*onDestroy\(\(\) => clearInterval\(timer\)\);/);
  assert.match(ecashLogin, /password = "";\s*fill\(await ecashLoginGet\(\)\);/);
  assert.doesNotMatch(ecashLogin, /\n\s*rpc = login\.l1_rpc;/, "filled in one place");
  const filled = { rpc: "127.0.0.1:28536", datadir: "/h/stack/node", user: "" };
  assert.equal(e_.loginUntouched({ ...filled }, "", filled), true, "untouched: follows the moved address");
  assert.equal(e_.loginUntouched({ ...filled, rpc: "10.0.0.2:8332" }, "", filled), false, "typed address kept");
  assert.equal(e_.loginUntouched({ ...filled, rpc: "" }, "", filled), false, "emptied address kept");
  assert.equal(e_.loginUntouched({ ...filled, datadir: "/other" }, "", filled), false);
  assert.equal(e_.loginUntouched({ ...filled, user: "me" }, "", filled), false);
  assert.equal(e_.loginUntouched({ ...filled }, "secret", filled), false, "a password being typed");
});

check("a start that moves the app's own eCash node restarts the FreeBank node the app runs, under one claim", () => {
  const live = stack.slice(0, stack.indexOf("#[cfg(test)]\nmod tests {"));
  // The move keeps the addresses from before it, when they change.
  assert.match(
    rsFn(stack, "async fn start_inner("),
    /let was = \(settings\.rest\.clone\(\), settings\.enforcer\.clone\(\)\);\s*record_stack\(&mut settings, s, &st, false\);\s*let moved = \(settings\.rest\.clone\(\), settings\.enforcer\.clone\(\)\) != was;\s*mgr\.save_settings\(settings\)\.await\?;[\s\S]*?if moved \{\s*mgr\.moved_from\.lock\(\)\.unwrap\(\)\.get_or_insert\(was\);\s*\}/
  );
  // Followed once OPS is let go, from the two places that hold no claim: Start them and setup's look, and the watch.
  assert.match(live, /pub async fn stack_start\(mgr: tauri::State<'_, Arc<NodeManager>>\) -> Result<\(\), String> \{\s*start\(&mgr\)\.await\?;\s*follow_move\(&mgr\)\.await;\s*Ok\(\(\)\)\s*\}/);
  assert.match(rsFn(stack, "pub fn spawn_watch("), /check_gone\(&mgr, &st, s\)\.await;\s*(?:\/\/[^\n]*\s*)*follow_move\(&mgr\)\.await;/);
  assert.equal(live.match(/follow_move\(&mgr\)\.await/g)?.length, 2, "never from the FreeBank node's own start (ensure_stack), which may hold a claim");
  assert.doesNotMatch(rsFn(processRs, "pub async fn ensure_stack("), /follow_move|stack_start/);
  // Only the app's own running node, started with an address that moved; one claim across the stop and the start.
  const f = rsFn(stack, "pub async fn follow_move(");
  assert.match(f, /let Some\(was\) = mgr\.moved_from\.lock\(\)\.unwrap\(\)\.take\(\) else \{ return \};/);
  assert.match(f, /if was == \(s\.rest\.clone\(\), s\.enforcer\.clone\(\)\) \|\| !crate::node::process::child_alive\(mgr\)\.await \{\s*return;\s*\}/);
  assert.match(
    f,
    /let Ok\(_busy\) = mgr\.busy\(RESTARTING\) else \{\s*mgr\.moved_from\.lock\(\)\.unwrap\(\)\.get_or_insert\(was\);\s*return;\s*\};[\s\S]*?crate::node::process::stop\(mgr\)\.await[\s\S]*?crate::node::process::start\(mgr\)\.await/
  );
  assert.doesNotMatch(f, /drop\(_busy\)|\bbusy\(.*\n[\s\S]*\bbusy\(/, "one claim, held to the end");
  assert.match(live, /const RESTARTING: &str = "Restarting FreeBank…";/);
  // A start of the node takes the addresses as saved: a move before it is done with.
  assert.match(
    rsFn(processRs, "async fn start_opts("),
    /\*mgr\.moved_from\.lock\(\)\.unwrap\(\) = None;\s*let s = mgr\.settings\.lock\(\)\.await\.clone\(\);[\s\S]*?\.spawn\(\)/
  );
});

check("Stop them stops the FreeBank node the app runs on them first, under one claim, as the card says", () => {
  const live = stack.slice(0, stack.indexOf("#[cfg(test)]\nmod tests {"));
  assert.match(live, /pub async fn stack_stop\(mgr: tauri::State<'_, Arc<NodeManager>>\) -> Result<\(\), String> \{\s*stop_them\(&mgr\)\.await\s*\}/);
  const f = rsFn(stack, "pub async fn stop_them(");
  // Only the app's own node, running, pointed at them; never during an install (that stops as `stop` stops it).
  assert.match(f, /let feeds = settings\.stack\.as_ref\(\)\.is_some_and\(\|st\| st\.in_use\(&settings\)\);/);
  assert.match(
    f,
    /let _busy = if !installing\(\) && feeds && crate::node::process::child_alive\(mgr\)\.await \{\s*let busy = mgr\.busy\("Stopping FreeBank…"\)\?;\s*crate::node::process::stop\(mgr\)\.await\?;\s*Some\(busy\)\s*\} else \{\s*None\s*\};\s*(?:HELD\.store\(true, [^)]*\);\s*)?stop\(mgr\)\.await\s*\}/
  );
  // The claim lives to the end (bound to _busy, not dropped) and `stop` itself is unchanged for its other callers.
  assert.doesNotMatch(f, /drop\(/);
  assert.doesNotMatch(rsFn(stack, "pub async fn stop("), /process::stop|busy\(/);
  assert.equal(live.match(/stop_them\(/g)?.length, 2, "only the command calls it");
  // The card's words, which this makes true, stay as they are.
  const card = src("src/components/NetworkCard.svelte");
  assert.ok(card.includes('"The FreeBank node needs both: stop it first (Node tab), or it stops when they do."'));
  assert.ok(card.includes('"The FreeBank node needs both, so it stops when they do."'));
});

check("a stop during the eCash node's catch-up ends its install as stopped, and setup leaves a stop by hand stopped", () => {
  const live = stack.slice(0, stack.indexOf("#[cfg(test)]\nmod tests {"));
  // The install's last step: stopped meanwhile, it ends with the stop's reason, never as done.
  assert.match(rsFn(stack, "async fn start_inner("), /catch_up\(&st, s, if installing \{ 900 \} else \{ 120 \}, installing && from_snapshot\)\.await\s*\}\s*$/);
  assert.match(
    rsFn(stack, "async fn catch_up("),
    /if !wait_synced\(st, s, secs, while_moving, false\)\.await \{\s*(?:\/\/[^\n]*\s*)*check_cancel\(\)\?;\s*crate::activity::note\("[^"]*"\);\s*\}\s*check_cancel\(\)\s*\}/
  );
  // A stop by hand holds them: set by Stop them, cleared by a start by hand (never the watch's) or an install's run.
  assert.match(rsFn(stack, "pub async fn stop_them("), /HELD\.store\(true, [^)]*\);\s*stop\(mgr\)\.await\s*\}/);
  assert.match(rsFn(stack, "async fn start_locked("), /if why != Why::Watch \{[^}]*HELD\.store\(false, [^)]*\);\s*\}/);
  assert.match(rsFn(stack, "pub async fn stack_install("), /\*p = Progress \{ running: true, \.\.Default::default\(\) \};\s*(?:\/\/[^\n]*\s*)*HELD\.store\(false, [^)]*\);/);
  assert.equal(live.match(/HELD\.store\(/g)?.length, 3);
  assert.match(rsFn(stack, "pub async fn status(mgr: &NodeManager, with_offers: bool)"), /out\.held = HELD\.load\([^)]*\);/);
  assert.match(src("src/lib/network.ts"), /\n  held: boolean;\n\}/);
  // Setup starts the app's own stopped eCash node by itself only when no stop by hand holds it.
  const look = setup.slice(setup.indexOf("async function look(auto: boolean)"), setup.indexOf("async function proceed()"));
  assert.match(
    look,
    /if \(\s*!next\.found &&\s*ownStack_ &&\s*!ownInstalling\?\.running &&\s*info\.settings\.rest === `127\.0\.0\.1:\$\{ownStack_\.ports\.rpc\}` &&\s*!\(await ownStack\.status\(\)\.catch\(\(\) => null\)\)\?\.held\s*\) \{\s*try \{\s*await ownStack\.start\(\);/
  );
  assert.equal(look.match(/ownStack\.start\(\)/g)?.length, 1);
});

check("the stopped card's line names Start it, and Start it shows the start's steps, not the stopped card", () => {
  // The stop's line as the node writes it; on the card that offers Start it, it names that button.
  assert.ok(stack.includes('halt_install(mgr, "Stopped. Continue carries on from where it was.")'));
  assert.equal(f_.STOPPED_CONTINUE, "Stopped. Continue carries on from where it was.");
  assert.equal(f_.stopLine(f_.STOPPED_CONTINUE, true), "Stopped. Start it carries on from where it was.");
  assert.equal(f_.stopLine(f_.STOPPED_CONTINUE, false), f_.STOPPED_CONTINUE, "where Continue is the button");
  assert.equal(f_.stopLine("Port 28551 is in use by x.", true), "Port 28551 is in use by x.", "other lines as they came");
  assert.match(setup, /\{#if ownProg\?\.error\}<p class="soft-error">\{stopLine\(ownProg\.error, ownStartIt\)\}<\/p>\{\/if\}\s*\{#if ownError\}<p class="soft-error" data-testid="own-error">/);
  assert.match(setup, /\$: ownStartIt =\s*!\(ownStepsShow && ownProg\) && !ownStarting && !own\?\.snapshot_pending && !\(ownUpdateWaits && own\) && !!\(own\?\.installed && canStartThem\(own\)\);/);
  // The start's two steps, from the node's status: Start them until both run, then Catch up with its block.
  const own = { node_up: false, enforcer_up: false, blocks: null, headers: null };
  assert.equal(f_.startSteps(own).stage, "start");
  assert.equal(f_.startSteps({ ...own, node_up: true }).stage, "start");
  const s = f_.startSteps({ ...own, node_up: true, enforcer_up: true, blocks: 224, headers: 8301 });
  assert.deepEqual([s.stage, s.blocks, s.headers, s.running, s.done, s.snapshot], ["sync", 224, 8301, true, false, null]);
  assert.deepEqual(f_.START_STEPS, ["start", "sync"]);
  const stages = src("src/components/StackStages.svelte");
  assert.match(stages, /export let only: string\[\] \| null = null;\s*\$: stages = stackStages\(prog\.snapshot\)\.filter\(\(\[id\]\) => !only \|\| only\.includes\(id\)\);/);
  // Shown in place of the stopped card while Start it runs and setup looks again; the stop's line goes at once.
  assert.match(setup, /\{#if ownStepsShow && ownProg\}\s*<StackStages prog=\{ownProg\} \/>[\s\S]*?\{:else if ownStarting && own\}\s*<StackStages prog=\{startSteps\(own\)\} only=\{START_STEPS\} testid="own-stack-starting" \/>\s*\{:else if own\?\.snapshot_pending\}/);
  const f = setup.slice(setup.indexOf("async function startOwn()"), setup.indexOf("// Another computer's eCash node"));
  assert.match(
    f,
    /ownStarting = true;\s*if \(ownProg && !ownProg\.running\) ownProg = null;\s*const follow = setInterval\(async \(\) => \(own = await ownStack\.status\(\)\.catch\(\(\) => own\)\), 2000\);\s*try \{\s*await goOn\(async \(\) => \{\s*await ownStack\.start\(\);\s*\}\);\s*await check\(\);\s*\} finally \{\s*clearInterval\(follow\);\s*ownStarting = false;\s*\}/
  );
});

check("the folders setup uses as they are are named too, as the ones it moves aside or won't touch", () => {
  const f = joined(rsFn(detect, "pub fn check_datadir("));
  named(f, "holds only leftovers from an earlier start (no blocks, no wallet). FreeBank will use it as it is.");
  named(f, "already holds a FreeBank beta node's data; FreeBank will use it.");
  assert.match(f, /mk\("ours", format!\("FreeBank will keep using the data already in \{\}\.", datadir\.display\(\)\), None\)/);
  assert.doesNotMatch(f, /[Tt]his folder/, "never the unnamed form");
});

check("the Node tab keeps saying where FreeBank last moved a folder aside, while that folder is there", () => {
  // This data folder's last move only (ux 126: not one moved aside from a folder tried under Advanced), and nothing
  // once it has gone, never an older one in its place.
  assert.match(
    rsFn(processRs, "fn last_moved_aside("),
    /\.rev\(\)\s*\.find\(\|p\| from_here\(Path::new\(p\)\)\)\s*\.filter\(\|p\| std::fs::symlink_metadata\(p\)\.is_ok\(\)\)\s*\.cloned\(\)/,
    "this folder's last one, and nothing once it has gone"
  );
  assert.match(rsFn(processRs, "fn last_moved_aside("), /\[Some\(datadir\), real\.as_deref\(\)\]\.into_iter\(\)\.flatten\(\)\.any\(\|d\| moved_from\(d, p\)\)/);
  const from = rsFn(processRs, "fn moved_from(");
  assert.match(from, /aside\.parent\(\) == datadir\.parent\(\) && n\.starts_with\(&format!\("\{\}\.old-", name\.to_string_lossy\(\)\)\)/, "<folder>.old-… beside it");
  assert.match(from, /aside\.parent\(\) == Some\(datadir\) && n\.starts_with\("old-chain-"\)/, "old-chain-… inside it");
  assert.match(rsFn(processRs, "pub async fn status("), /moved_aside: last_moved_aside\(&s\),/);
  assert.match(processRs, /pub moved_aside: Option<String>,\n\}/);
  assert.match(nodeTs, /moved_aside\?: string \| null;\s*versions: Versions;/);
  const tab = src("src/components/NodeStatus.svelte");
  assert.match(
    tab,
    /<div><dt>Data folder<\/dt><dd class="mono path-dd"><PathText path=\{st\.datadir\} \/><\/dd><\/div>\s*(<!--[^>]*-->\s*)?\{#if st\.moved_aside\}<div data-testid="moved-aside">\s*<dt>Moved aside<\/dt><dd class="mono path-dd"><PathText path=\{st\.moved_aside\} \/><\/dd>\s*<\/div>\{\/if\}/,
    "straight under Data folder"
  );
  // Each move FreeBank makes is recorded where the tab reads it: setup's, a reset's and a restore's.
  assert.match(rsFn(install, "fn configure("), /s\.moved_aside\.push\(away\);/);
  assert.match(processRs, /let mut now = mgr\.settings\.lock\(\)\.await\.clone\(\);\s*now\.moved_aside\.push\(away\);\s*mgr\.save_settings\(now\)\.await\?;/);
  assert.match(rsFn(job, "pub(crate) async fn record_moved_aside("), /s\.moved_aside\.push\(d\);\s*mgr\.save_settings\(s\)\.await/);
});

check("Remove's confirmation says what goes in plain words, and no screen or Obliterate's list names grpcurl", () => {
  assert.ok(nodeSettings.includes("This stops your FreeBank node and removes the FreeBank node program from the app's own folder."));
  // The row's own line says only what goes: the eCash node and enforcer programs stay (stack/).
  assert.ok(nodeSettings.includes(">Stops the FreeBank node and removes the FreeBank node program. Your data folder and wallet stay.<"));
  assert.doesNotMatch(nodeSettings, /removes the programs/);
  assert.match(rsFn(processRs, "async fn remove_programs_with("), /for name in \["releases", "tools", "tmp"\] \{/, "never stack/");
  const dir = path.resolve(here, "..", "src/components");
  for (const name of readdirSync(dir).filter((x) => x.endsWith(".svelte"))) {
    const words = readFileSync(path.join(dir, name), "utf8").replace(/<script[\s\S]*?<\/script>|<style[\s\S]*?<\/style>|<!--[\s\S]*?-->/g, "");
    assert.doesNotMatch(words, /grpcurl/i, name);
  }
  // Obliterate's list: FreeBank's own grpcurl is part of the node program, said once.
  const f = rsFn(obliterate, "fn app_contents(");
  assert.match(f, /\("tools\/grpcurl", "the FreeBank node program"\),/);
  assert.match(f, /\.fold\(Vec::new\(\), \|mut parts, what\| \{\s*if !parts\.contains\(&what\) \{\s*parts\.push\(what\);\s*\}\s*parts\s*\}\);/);
  assert.doesNotMatch(f.replace(/\/\/[^\n]*/g, "").replace('"tools/grpcurl"', ""), /grpcurl/, "no list item names it");
});

// Async checks: run in order, after the others.
const later = [];
const checkAsync = (name, f) => later.push([name, f]);

checkAsync("setup looks one at a time: a call meanwhile runs it once more after, with the latest call's auto", async () => {
  const runs = [];
  let active = 0;
  let most = 0;
  const gates = [];
  const run = async (a) => {
    runs.push(a);
    active++;
    most = Math.max(most, active);
    await new Promise((r) => gates.push(r));
    active--;
  };
  let stopped = false;
  const once = n_.oneAtATime(run, () => stopped);
  const tick = () => new Promise((r) => setTimeout(r, 0));
  const done = [];
  const p1 = once(1).then(() => done.push(1));
  const p2 = once(2).then(() => done.push(2));
  const p3 = once(3).then(() => done.push(3));
  const p4 = once(4).then(() => done.push(4));
  await tick();
  assert.deepEqual(runs, [1], "the first runs; the others wait");
  gates.shift()();
  await tick();
  assert.deepEqual(runs, [1, 4], "once more after it, with the latest call's argument");
  assert.deepEqual(done, [], "every caller waits for the run it asked for");
  gates.shift()();
  await Promise.all([p1, p2, p3, p4]);
  assert.deepEqual(runs, [1, 4]);
  assert.equal(most, 1, "never two at once");
  // A call after: a fresh run. Gone meanwhile: no run after it.
  const p5 = once(5);
  await tick();
  once(6);
  stopped = true;
  gates.shift()();
  await p5;
  assert.deepEqual(runs, [1, 4, 5]);
  // A run that fails lets the next call run.
  stopped = false;
  const bad = n_.oneAtATime(async () => {
    throw new Error("x");
  });
  await assert.rejects(bad(1));
  await assert.rejects(bad(2));
  // In setup: every look goes through it; nothing calls the body itself.
  assert.match(setup, /let gone = false;\s*onDestroy\(\(\) => \(gone = true\)\);\s*const lookOnce = oneAtATime\(look, \(\) => gone\);\s*function check\(auto = true\): Promise<void> \{\s*return lookOnce\(auto\);\s*\}\s*async function look\(auto: boolean\) \{/);
  const code = setup.replace(/\/\/[^\n]*|\/\*[\s\S]*?\*\//g, "");
  assert.equal(code.match(/\blook\(/g)?.length, 1, "only the definition");
  assert.equal(code.match(/\blook\b/g)?.length, 2, "the definition and oneAtATime");
});

for (const [name, f] of later) {
  try {
    await f();
    n++;
  } catch (e) {
    console.error(`folders: FAILED: ${name}\n${e.message}`);
    process.exit(1);
  }
}

console.log(`folders: ${n} checks passed`);
