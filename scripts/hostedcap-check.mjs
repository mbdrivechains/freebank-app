// The day's cap on what this computer pays for hosted wallets without a phone's approval (src-tauri/src/phone/hosted.rs
// FLOAT_DAY_CAP), checked without a browser.
//
//   npm run check:hostedcap
//
// Fails if Home's line names another amount than the cap, if the banner leaves Home, or if a join or a top-up pays
// without first finding room under the cap.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const src = (f) => fs.readFileSync(path.resolve(root, f), "utf8");
let n = 0;
const check = (name, f) => {
  try {
    f();
    n++;
  } catch (e) {
    console.error(`FAIL: ${name}`);
    throw e;
  }
};

const hosted = src("src-tauri/src/phone/hosted.rs");
const cap = Number(hosted.match(/pub const FLOAT_DAY_CAP: u64 = ([0-9_]+);/)[1].replaceAll("_", ""));

check("Home's line names the cap", () => {
  const line = src("src/lib/phone.ts");
  assert.ok(line.includes(`up to ${cap / 1e8} sECX a day`), `${cap / 1e8} sECX`);
});

check("the banner is on Home, under the wallet's, desktop only", () => {
  assert.match(src("src/App.svelte"), /<WalletBanner \/>\n\s*\{#if !isPWA\}<MembersWaitBanner \/>\{\/if\}/);
  assert.ok(src("src/components/MembersWaitBanner.svelte").includes("members_wait"));
});

check("a join and a top-up find room under the cap before they pay", () => {
  const join = hosted.slice(hosted.indexOf("pub(super) async fn join("), hosted.indexOf("fn after_member_change("));
  assert.ok(join.indexOf("self.float_reserve(cost)") > 0 && join.indexOf("self.float_reserve(cost)") < join.indexOf("self.add_member("), "join");
  const top = hosted.slice(hosted.indexOf("async fn top_up("), hosted.indexOf("async fn top_up(") + 2500);
  assert.ok(top.indexOf("self.float_reserve(cost)") > 0 && top.indexOf("self.float_reserve(cost)") < top.indexOf('"sendtoaddress"'), "top-up");
});

console.log(`hostedcap: ${n} checks passed`);
