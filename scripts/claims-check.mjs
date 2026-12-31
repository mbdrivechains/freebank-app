// A failed house's claims under node v1.2.12's family rules (claim, then collect), pinned in the source without a
// browser.
//
//   npm run check:claims
//
// Fails if the rule switch isn't read from the node's own getblockchaininfo answer (the typed get_blockchain_info
// command keeps six fields only, so familyruleheight never reached the screen and Claim stayed one-step: the 12-31
// walk), if the claims read decides on the reactive twoStep (it catches up only after checkNodeVersion's call), if
// Collect names anything but this wallet's own claims or sends with clearbills on, if the ready-bill step isn't
// matched on Collect's answer, or if collectclaims is missing from the allowlist or the phone's payments.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const read = (f) => readFileSync(path.resolve(here, "..", f), "utf8");
const api = read("src/lib/api.ts");
const panel = read("src/components/CreditPanel.svelte");
const security = read("src-tauri/src/security.rs");
const phone = read("src-tauri/src/phone/mod.rs");
let n = 0;
const ok = (cond, what) => {
  assert.ok(cond, what);
  n++;
};

const body = (src, start) => {
  const i = src.indexOf(start);
  assert.ok(i >= 0, `${start} not found`);
  return src.slice(i, src.indexOf("\n  }", i) + 4);
};

const frh = body(api, "async familyRuleHeight(");
ok(/fbCall\('getblockchaininfo'\)/.test(frh), "familyRuleHeight reads the node's own getblockchaininfo");
ok(!/get_blockchain_info|getBlockchainInfo/.test(frh), "familyRuleHeight doesn't use the typed command");
ok(/typeof f === "number" \? f : null/.test(frh), "null (never) and a missing field both read as no rules");

const cnv = body(panel, "async function checkNodeVersion(");
ok(/familyFrom = await api\.familyRuleHeight\(\)/.test(cnv), "checkNodeVersion sets familyFrom from the node");
ok(/loadClaims\(\)/.test(cnv), "checkNodeVersion reads the claims once the switch is known");

const lc = body(panel, "async function loadClaims(");
ok(/familyFrom === null \|\| height \+ 1 < familyFrom/.test(lc), "loadClaims decides on familyFrom itself");
ok(!/twoStep/.test(lc.replace(/\/\/.*$/gm, "")), "loadClaims doesn't read the reactive twoStep");
ok(/collectheight === 0/.test(lc), "only unpaid claims are listed");
ok(/api\.isMine\(c\.payout\)/.test(lc), "only claims paying this wallet are listed");
ok(/effective_status === "insolvent"/.test(lc), "only failed houses are read");
ok(/if \(run !== claimsRead\) return;/.test(lc), "a slower earlier read can't overwrite a later one");
ok(/collecting = Object\.fromEntries\(Object\.entries\(collecting\)\.filter\(\(\[k\]\) => unpaid\.has\(k\)\)\)/.test(lc), "a paid claim leaves the collecting list");
ok(/\$: if \(height !== claimsAt && \(Object\.keys\(myClaims\)\.length > 0 \|\| \(claimSentAt !== null && height < claimSentAt \+ 3\)\)\) \{\s*claimsAt = height;\s*loadClaims\(\);/.test(panel), "listed claims, and for 3 blocks a just-registered one, are read again each block");
ok(/if \(twoStep\) \{\s*claimSentAt = height;/.test(panel), "a registered claim starts the block reads");
ok(/h < sent\[c\.claim\] \+ 3/.test(panel), "a collect that never made a block gives Collect back after 3 blocks");
// The markup names collecting and height itself, so Svelte redraws when either moves.
ok(/\{#if cs\.every\(\(c\) => collectingAt\(c, collecting, height\)\)\}/.test(panel), "no Collect while the house's claims are being paid");

const dc = body(panel, "async function doCollect(");
ok(/\(myClaims\[houseId\] \?\? \[\]\)\.filter\(\(c\) => !isCollecting\(c\)\)\.slice\(0, 100\)\.map\(\(c\) => c\.claim\)/.test(dc), "Collect names this wallet's claims not already being collected, at most 100");
ok(/collecting = \{ \.\.\.collecting, \.\.\.Object\.fromEntries\(keys\.map\(\(k\) => \[k, height\]\)\) \}/.test(dc), "a sent collect marks its claims as being paid");
ok(/api\.collectClaims\(houseId, keys\)/.test(dc), "Collect sends with the API's defaults");
ok(/Bill \(\\d\+\) is ready to clear from the failed house's loan book/.test(dc), "Collect's answer offers the ready bill");
const cc = body(api, "async collectClaims(");
ok(/clearBills = false/.test(cc), "collectClaims sends clearbills off unless told");
ok(/\[houseId, claims, fee, clearBills\]/.test(cc), "collectclaims' arguments in the node's order");

const claimBlock = panel.slice(panel.indexOf("async function doClaim("), panel.indexOf("async function doCollectFirst("));
ok(/if \(twoStep\)/.test(claimBlock), "Claim's receipt follows the rules");
ok(/collectFirst\[n\.house_id\] && !twoStep/.test(panel), "under the rules the note card always offers Claim");

ok(/"collectclaims",/.test(security) && /"getfailedclaims",/.test(security), "the allowlist takes collectclaims and getfailedclaims");
const pays = phone.slice(phone.indexOf("pub const CREDIT_PAYMENTS"), phone.indexOf("];", phone.indexOf("pub const CREDIT_PAYMENTS")));
ok(/"collectclaims",/.test(pays), "a collect goes through Approve sends on my phone");

console.log(`claims-check: ${n} checks passed`);
