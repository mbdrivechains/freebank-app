// The app's own update box (src/components/AppUpdate.svelte, src/lib/appUpdate.ts, src-tauri/src/app_update.rs) when a
// newer .deb is installed under the running app by Software Updater or apt, checked without a browser.
//
//   npm run check:appupdate
//
// Fails if the box stops saying such a version is in place (with Restart now) instead of offering it as out, if the
// app stops reading what is in place when its window comes back or when Settings checks, if Update and restart would
// install a version that is already in place, if the Debian package stops reading dpkg's record for it (or the
// AppImage and the Mac app stop reading theirs as before), if a replaced program stops counting as the Debian package,
// or if the failed-update line doubles its colon again, or if the check takes SHA256SUMS.sig from GitHub's latest
// again instead of from the release its SHA256SUMS names (the two latest redirects can point at two releases for
// minutes while latest moves).
import { buildSync } from "esbuild";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const src = (f) => readFileSync(path.resolve(here, "..", f), "utf8");
const box = src("src/components/AppUpdate.svelte");
const lib = src("src/lib/appUpdate.ts");
const rs = src("src-tauri/src/app_update.rs");

let n = 0;
const check = async (name, f) => {
  try {
    await f();
    n++;
  } catch (e) {
    console.error(`appupdate: FAILED: ${name}\n${e.message}`);
    process.exit(1);
  }
};
const body = (text, start) => {
  const i = text.indexOf(start);
  assert.ok(i >= 0, `no ${start}`);
  return text.slice(i, text.indexOf("\n}\n", i) + 2);
};
const svelteFn = (start) => {
  const i = box.indexOf(start);
  assert.ok(i >= 0, `no ${start}`);
  return box.slice(i, box.indexOf("\n  }\n", i));
};

await check("a version in place is said instead of the offer, with Restart now", () => {
  assert.match(box, /\$: waiting = a\?\.installed \?\? null;/, "waiting is what the app says is in place");
  const inPlace = box.indexOf("{#if waiting}");
  const out = box.indexOf("{:else if c?.available}");
  assert.ok(inPlace > 0 && out > inPlace, "the in-place box comes first, so it wins over the offer");
  const branch = box.slice(inPlace, out);
  assert.ok(
    branch.includes("<p><strong>FreeBank {waiting} is in place.</strong> It runs next time you open FreeBank.</p>"),
    "the in-place words, unchanged"
  );
  assert.match(branch, /<button on:click=\{restartNow\}>Restart now<\/button>/);
  assert.doesNotMatch(branch, /Update and restart/, "no second install from the in-place box");
  assert.match(svelteFn("async function restartNow()"), /await restartForUpdate\(\);/);
  assert.match(box, /\$: show = notice \? \(!!c\?\.available \|\| !!waiting\)/, "the notice shows for it too");
});

await check("the failed-update line ends its sentence before the reason", () => {
  assert.ok(box.includes(`data-testid="app-update-failed">The update didn't finish. {failed}</p>`));
  assert.doesNotMatch(box, /didn't finish: \{failed\}/);
});

await check("Update and restart opens the in-place box instead of installing that version again", () => {
  const f = svelteFn("async function update()");
  const reload = f.indexOf("if ((await loadAutoUpdate())?.installed) return;");
  assert.ok(reload > 0, "reads what is in place first");
  assert.ok(reload < f.indexOf("await startAppUpdate();"), "before the install starts");
});

await check("Settings' Check for updates reads what is in place too", () => {
  assert.match(svelteFn("async function check()"), /await Promise\.all\(\[checkAppUpdate\(true\), loadAutoUpdate\(\)\]\);/);
});

await check("the window coming back reads what is in place (behaviour)", async () => {
  // A window and a page the module can listen on, and Tauri's invoke, recorded.
  const on = {};
  const calls = [];
  let installed = null;
  globalThis.window = {
    addEventListener: (ev, f) => ((on[ev] ??= []).push(f)),
    __TAURI_INTERNALS__: {
      invoke: async (cmd) => {
        calls.push(cmd);
        if (cmd === "app_auto_update_get") return { on: false, installed, can: false, failed: null };
        if (cmd === "app_update_check") return null;
        throw new Error(`unexpected ${cmd}`);
      },
    },
  };
  globalThis.document = { hidden: false, addEventListener: (ev, f) => ((on[ev] ??= []).push(f)) };
  const [setT, setI] = [globalThis.setTimeout, globalThis.setInterval];
  globalThis.setTimeout = () => 0;
  globalThis.setInterval = () => 0;
  const out = buildSync({
    entryPoints: [path.resolve(here, "..", "src/lib/appUpdate.ts")],
    bundle: true,
    format: "esm",
    write: false,
    logLevel: "error",
    nodePaths: [path.resolve(here, "..", "node_modules")],
  });
  const m = await import("data:text/javascript," + encodeURIComponent(out.outputFiles[0].text));
  const get = (store) => {
    let v;
    store.subscribe((x) => (v = x))();
    return v;
  };
  m.startAppUpdateChecks();
  globalThis.setTimeout = setT;
  const settle = () => new Promise((r) => setT(r, 20));
  await settle();
  const reads = () => calls.filter((c) => c === "app_auto_update_get").length;
  assert.equal(reads(), 1, "read once at the start");
  assert.equal(get(m.autoUpdate).installed, null);
  // Software Updater installs 0.7.24 while the app runs; the window comes back.
  installed = "0.7.24";
  for (const f of on.focus ?? []) f();
  await settle();
  assert.equal(reads(), 2, "read again when the window comes back");
  assert.equal(get(m.autoUpdate).installed, "0.7.24", "the box's version");
  document.hidden = true;
  for (const f of on.visibilitychange ?? []) f();
  await settle();
  assert.equal(reads(), 2, "not while hidden");
  document.hidden = false;
  for (const f of on.visibilitychange ?? []) f();
  await settle();
  assert.equal(reads(), 3, "and when it is shown again");
  globalThis.setInterval = setI;
});

await check("Restart now and the box read the app's commands", () => {
  assert.match(body(lib, "export async function restartForUpdate()"), /await tauriInvoke\("app_update_restart"\);/);
  assert.match(body(lib, "export async function loadAutoUpdate()"), /tauriInvoke\("app_auto_update_get"\)/);
});

await check("the Debian package reads dpkg's record; the AppImage and the Mac app as before", () => {
  const get = body(rs, "pub async fn app_auto_update_get(");
  assert.match(get, /Install::Deb \{ \.\. \} => deb_waiting\(\)\.await,/);
  assert.match(get, /_ => pending_in\(&mgr\.app_dir, VERSION, version_in_place\(&how\)\.as_deref\(\)\),/);
  const restart = body(rs, "pub async fn app_update_restart(");
  assert.match(restart, /Install::Deb \{ \.\. \} => deb_waiting\(\)\.await,/);
  assert.match(restart, /_ => installed_pending\(&mgr\.app_dir, VERSION\),/);
  assert.ok(restart.indexOf("if waiting.is_none()") < restart.indexOf("restart_when_free"), "nothing waiting, no restart");
  assert.match(rs, /const DPKG_STATUS: &str = "\/var\/lib\/dpkg\/status";/);
  assert.match(body(rs, "async fn deb_waiting()"), /deb_waiting_in\(&exe, Path::new\(DPKG_STATUS\), VERSION\)/);
  assert.match(body(rs, "fn deb_waiting_in("), /newer\(&v, running\)\.then_some\(v\)/, "only a newer one");
});

await check("a replaced program still counts as the Debian package, and the restart opens its path", () => {
  const kind = body(rs, "fn this_install()");
  assert.match(kind, /let Ok\(exe\) = current_exe\(\) else/);
  assert.match(kind, /if exe == Path::new\("\/usr\/bin\/freebank"\) \{\s*return Install::Deb/);
  assert.match(body(rs, "pub(crate) fn current_exe()"), /std::env::current_exe\(\)\.map\(running_path\)/);
  assert.match(body(rs, "fn running_path("), /strip_suffix\(" \(deleted\)"\)/);
  // Tauri's restart starts the path the app was started from (/usr/bin/freebank), which apt has filled with the new
  // version; the app keeps to that restart.
  assert.match(body(rs, "async fn restart_when_free("), /app\.request_restart\(\);/);
});

await check("the check takes the signature from the release its checksums name, by tag, never from latest", () => {
  const f = body(rs, "async fn latest(");
  assert.match(f, /install::download_bytes\(http, &format!\("\{\}\/SHA256SUMS", src\.latest\)\)\.await\? else \{ return Ok\(None\) \};/);
  assert.match(f, /let version = release_version\(&sums\)\?;/);
  assert.match(f, /install::download_bytes\(http, &format!\("\{\}\/v\{version\}\/SHA256SUMS\.sig", src\.by_tag\)\)\.await\? else \{\s*return Ok\(None\);\s*\};/);
  assert.doesNotMatch(f, /src\.latest\)?[^;]*SHA256SUMS\.sig|SHA256SUMS\.sig[^;]*src\.latest/, "the signature never from latest");
  const order = ["/SHA256SUMS\", src.latest", "release_version(&sums)", "SHA256SUMS.sig\", src.by_tag", "release_key::verify_with(&src.key, sums.as_bytes(), &sig)", "Ok(Some(Release { version, sums }))"];
  const at = order.map((x) => f.indexOf(x));
  assert.ok(at.every((i) => i >= 0), `all of: ${order.filter((x, i) => at[i] < 0)}`);
  assert.deepEqual([...at].sort((a, b) => a - b), at, "checksums, their version, the tag's signature, the check, then the release");
  assert.match(
    f,
    /release_key::verify_with\(&src\.key, sums\.as_bytes\(\), &sig\)\s*\.map_err\(\|why\| format!\("The latest release's signature didn't check out \(\{why\}\), so it isn't offered\."\)\)\?;/,
    "a failed check is the error, with no try-again ending: one release's files can't be out of step"
  );
  assert.doesNotMatch(rs, /try again in a minute/);
  // The version only picks the address: three runs of digits.
  assert.match(body(rs, "fn package_version("), /parse_version\(v\)\.map\(\|_\| v\)/);
  assert.match(body(rs, "fn parse_version("), /!p\.bytes\(\)\.all\(\|b\| b\.is_ascii_digit\(\)\)/);
  // The messages stay.
  assert.ok(f.includes("The latest release's checksums file isn't plain text."));
});

console.log(`appupdate: ${n} checks passed`);
