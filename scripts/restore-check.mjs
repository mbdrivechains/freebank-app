// Restore from a backup file (src/components/WalletSettings.svelte, WalletFlow.svelte, src/lib/walletSeed.ts and
// src-tauri/src/recovery/commands.rs and job.rs), checked without a browser.
//
//   npm run check:restore
//
// Fails if the restore box stops asking for the backup's passphrase when the file has one or can't tell (or asks when
// it has none), if Restore can go ahead with the field empty for a file that has one, if the passphrase stops reaching the restore job (the
// screen's call, the command, the job), if the flow keeps it after sending it, if leaving the box keeps it, if the job
// keeps it past the unlock, or if the job stops opening the backup before its scan, or stops putting the wallet back
// when the passphrase doesn't open it; or (v0.7.30) if a backup it couldn't open could be scanned locked or end as
// "done", or the "not scanned yet" mark stops being set before the swap, cleared only after a full scan, or shown on
// Home and in Settings › Wallet; or if "Move my coins" stops reading, unlocking and locking the main wallet whichever
// wallet the header shows (it moves main's coins).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const src = (f) => readFileSync(path.resolve(here, "..", f), "utf8");
const settings = src("src/components/WalletSettings.svelte");
const flow = src("src/components/WalletFlow.svelte");
const seedTs = src("src/lib/walletSeed.ts");
const commands = src("src-tauri/src/recovery/commands.rs");
const job = src("src-tauri/src/recovery/job.rs");

const has = (text, re, what) => assert.match(text, re, what);

// The box: a field unless the file has no passphrase, and Restore held until it is filled.
has(settings, /\$: fileAsksPass = !!picked && picked\.encrypted !== false;/, "asked unless the file has no passphrase");
has(settings, /\$: fileNeedsPass = !!picked && picked\.encrypted === true;/, "needed when it surely has one");
has(settings, /\{#if fileAsksPass\}\s*<PassphraseFields bind:this=\{fileFields\} bind:value=\{filePass\} bind:valid=\{filePassOk\} twice=\{false\} label="The backup's passphrase" \/>/, "the field");
has(settings, /disabled=\{fileNeedsPass && !filePassOk\} data-testid="backup-restore"/, "Restore held until the field is filled");
has(settings, /if \(!picked \|\| \(fileNeedsPass && !filePassOk\)\) return;/, "Enter can't go ahead without it either");
has(settings, /openWalletFlow\(\{ kind: "restore-file", file: picked, passphrase: fileAsksPass && filePassOk \? filePass : undefined \}\);/, "handed to the flow");
// Leaving the box (Cancel, Restore, another file, the window hidden) forgets it.
const cancel = settings.slice(settings.indexOf("function cancelFile()"));
has(cancel.slice(0, 200), /fileFields\?\.clear\(\);\s*filePass = "";/, "cancel forgets it");
has(settings, /on:click=\{cancelFile\}/, "Cancel goes through cancelFile");
const hide = settings.slice(settings.indexOf("function hideSecrets()"));
has(hide.slice(0, 300), /fileFields\?\.clear\(\);\s*filePass = "";/, "hiding secrets forgets it");

// The flow sends it once and keeps no copy.
has(flow, /const passphrase = request\.passphrase;\s*request\.passphrase = undefined;\s*try \{\s*await walletSeed\.restoreFileStart\(request\.file\.token, passphrase\);/, "the flow sends it once");
has(seedTs, /tauriInvoke\("wallet_restore_file_start", \{ token, passphrase: passphrase \|\| null \}\)/, "the call carries it");

// The command and the job.
has(commands, /token: String,\s*passphrase: Option<String>,\s*\) -> Result<\(\), String> \{\s*let passphrase = passphrase\.map\(Zeroizing::new\);/, "the command takes it, wrapped at once");
has(commands, /Job::RestoreFile \{ upload: upload\.clone\(\), passphrase \}\)\s*\.inspect_err\(\|_\| ops::put_upload_back\(&token, upload\)\)/, "the job gets it; refused, the chosen file stays");
has(job, /restore_file\(mgr, guard, &upload, passphrase, report\)/, "restore_file gets it");
const restore = job.slice(job.indexOf("async fn restore_file("), job.indexOf("/// A restored backup's passphrase"));
has(restore, /pass: Option<Zeroizing<String>>,/, "kept wiped on drop");
has(restore, /let opened = open_restored\(&mut c, guard, &mgr\.app_dir, pass\.as_deref\(\)\.map\(\|p\| p\.as_str\(\)\)\)\.await;\s*\/\/[^\n]*\n\s*drop\(pass\);(\s*\/\/[^\n]*)*\s*let opens = match opened \{/, "the backup opens before its scan, and the typed passphrase goes at once");
has(restore, /Err\(e\) if e == WRONG_PASSPHRASE => \{\s*return Err\(wallet_back\(mgr, &s, &back_to, report, BACKUP_PASSPHRASE\.into\(\), &e\)\.await\);/, "a passphrase that doesn't open it puts the wallet back");
has(restore, /Err\(e\) if e == BACKUP_NO_PASSPHRASE => \{\s*return Err\(wallet_back\(mgr, &s, &back_to, report, BACKUP_NO_PASSPHRASE\.into\(\), &e\)\.await\);/, "none given, where one would open it: the wallet goes back");
// v0.7.30: never a locked scan, never "done" without a full one.
const opener = job.slice(job.indexOf("pub(crate) async fn open_restored("));
has(opener.slice(0, 1200), /Err\(e\) if e == crate::wallet::MAY_OPEN_WITH_WORDS => Err\(BACKUP_LOCKED\.into\(\)\),/, "may open only with its words: an error, not a locked scan");
has(opener.slice(0, 1200), /return Err\(if words \{ BACKUP_LOCKED \} else \{ BACKUP_NO_PASSPHRASE \}\.into\(\)\);/, "none given for an encrypted backup: an error");
const scan = job.slice(job.indexOf("pub(crate) async fn rescan_renewing("));
has(scan.slice(0, 900), /if unlocking\.is_none\(\) && c\.call_ui\("getwalletinfo", vec!\[\]\)\.await\?\.get\("unlocked_until"\)\.is_some\(\) \{\s*return Err\(SCAN_LOCKED\.into\(\)\);/, "the scan refuses a locked wallet");
has(scan, /until == Some\(0\) \|\| until != deadline/, "each chunk ends on the job's own unlock, or is scanned again");
const swap = restore.indexOf("replace_wallet(");
assert.ok(restore.indexOf("note_unscanned(&mgr.app_dir, Some(now()))?;") < swap, "marked before the swap");
has(restore, /r\?;\s*note_unscanned\(&mgr\.app_dir, None\)\s*\}/, "cleared only after the scan ends well");
has(job, /note_unscanned\(&mgr\.app_dir, Some\(now\(\)\)\)\?;\s*rescan\(c, Some\(\(opens, guard\)\), report\)\.await\?;\s*note_unscanned\(&mgr\.app_dir, None\)\?;/, "a words restore: marked until its scan ends");
const banner = src("src/components/WalletBanner.svelte");
has(banner, /\{@const p = \$protection\}\s*\{#if p\.unscanned\}\s*<div class="wb wb-warn" role="alert" data-testid="wallet-unscanned">\s*<strong>\{UNSCANNED_TITLE\}<\/strong>\s*<span>\{UNSCANNED_LINE\}<\/span>/, "Home says so first");
has(settings, /\{#if \$protection\?\.unscanned\}<p class="soft-error" role="alert" data-testid="wallet-unscanned">\{UNSCANNED_TITLE\}\. \{UNSCANNED_LINE\}<\/p>\{\/if\}/, "Settings › Wallet says so");
has(seedTs, /unscanned: boolean;/, "the screens read the mark");
has(restore, /rescan\(&mut c, opens\.as_deref\(\)\.map\(\|o\| \(o\.as_str\(\), guard\)\), report\)/, "the scan keeps it open");
assert.ok(restore.indexOf("open_restored(") < restore.indexOf("rescan("), "opened before the scan");

// "Move my coins" works on the main wallet: withUnlock reads, unlocks and locks main's lock for it, not the header's.
const walletTs = src("src/lib/wallet.ts");
const apiTs = src("src/lib/api.ts");
const walletRs = src("src-tauri/src/wallet.rs");
has(flow, /withUnlock\(\(\) => walletSeed\.moveCoins\(\), \{ what: "move your coins to your recovery words", main: true \}\)/, "move coins unlocks main");
has(walletTs, /st = await wallet\.status\(main\);/, "main's status");
has(walletTs, /await askToUnlock\(what, main\);/, "the prompt unlocks main");
has(walletTs, /await wallet\.unlock\(passphrase, UNLOCK_SECONDS, pending\.main\);/, "the prompt's unlock goes to main");
has(walletTs, /await wallet\.lock\(main\)\.catch/, "main locked again");
has(apiTs, /tauriInvoke\('wallet_unlock', \{ passphrase, seconds: Math\.round\(seconds\), \.\.\.\(main \? \{ main \} : \{\}\) \}\)/, "main reaches the unlock command");
for (const cmd of ["status(&mut c.for_main())", "unlock(&mut c.for_main(), &guard", "lock(&mut c.for_main())"]) {
  assert.ok(walletRs.includes(cmd), `the command uses main's client: ${cmd}`);
}
console.log("restore: ok");
