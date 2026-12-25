// First run and the Node tab: typed wrappers over the Rust node commands (desktop app only).

import { writable } from "svelte/store";
import { tauriInvoke } from "./api";

export interface Settings {
  rest: string;
  enforcer: string;
  datadir: string;
  rpc_port: number;
  p2p_port: number;
  installed_tag: string | null;
  grpcurl: string | null;
  /** The data folder the app created when it last installed, if it did. */
  datadir_created: string | null;
  /** Every data folder the app created. */
  datadirs_created: string[];
  /** The folders FreeBank moved aside, during setup or a restore. */
  moved_aside: string[];
  /** "Keep FreeBank's node running after I close the app". */
  keep_running: boolean;
  /** Setup shows the install card and waits for Install (after Remove FreeBank, or a save under Advanced with another
   *  folder or before any install), never installing by itself; cleared once an install puts a node in place. */
  install_waits: boolean;
  /** The eCash node and enforcer the app installed and runs itself (v0.5.0), or none. */
  stack?: { tag: string; dir: string; ports: import("./network").Ports } | null;
}

export interface SetupInfo {
  settings: Settings;
  platform_error: string | null;
  suggested_tag: string;
  current_tag: string | null;
  installed: boolean;
  /** The installed release, when an earlier app build put it there without checking its signature:
   * it isn't started, and setup installs again. */
  unverified: string | null;
  /** What "Defaults" under Advanced fills in: this network's own addresses, ports and data folder. */
  defaults: SettingsInput;
  app_version: string;
}

export interface StackCheck {
  found: boolean;
  rest_ok: boolean;
  on_beta: boolean;
  enforcer_ok: boolean;
  l1_blocks: number | null;
  /** The eCash node answers with fewer blocks than the chain's check block: still catching up to it, not on another
   *  chain (on_beta is false for both). */
  l1_behind: boolean;
  detail: string;
}

export type RpcState = "down" | "warming" | "up" | "locked" | "busy";

export interface Probe {
  state: RpcState;
  message: string;
  /** Warming only because the node answered too late (busy connecting blocks). */
  busy?: boolean;
  blocks: number | null;
  headers: number | null;
}

export interface DatadirCheck {
  /** "earlier": a folder FreeBank set up for an earlier install; Setup asks Use it or Start fresh. */
  /** "node": another node's chain data (blocks and chainstate, none of FreeBank's names), which is never moved. */
  kind: "new" | "ours" | "other" | "node" | "earlier";
  message: string;
  away: string | null;
  has_wallet: boolean;
  /** For "earlier": the name on its blocks and the last block its log shows. */
  tag: string | null;
  height: number | null;
}

export interface InstallProgress {
  running: boolean;
  done: boolean;
  stage: string;
  tag: string | null;
  bytes: number;
  total: number | null;
  note: string | null;
  error: string | null;
  cancelled: boolean;
  /** On the Update progress: "update", or "refetch" (the installed release downloaded and checked again). */
  what: string | null;
  /** This install moves the data folder aside, in its own stage ("aside"). */
  aside: boolean;
  /** Where the folder went once moved: the card's "Move to" name, or a fresh one if that was taken. */
  moved_to: string | null;
}

/** The first install's steps, in order, as the backend names its stages (node/install.rs). The download comes before
 *  the folder's move, so its place is the same in both lists. */
export const INSTALL_STAGES: [string, string][] = [
  ["release", "Find the newest release"],
  ["signature", "Check its signature"],
  ["download", "Download"],
  ["verify", "Check it against the signed checksums"],
  ["unpack", "Unpack"],
  ["aside", "Move the folder aside"],
  ["config", "Save your name"],
  ["start", "Start FreeBank"],
];

/** The steps the install screen lists: the folder's move only for an install that moves it (`aside`), so a move that
 *  fails marks its own step rather than the name's. */
export function installStages(p: InstallProgress | null): [string, string][] {
  return INSTALL_STAGES.filter(([id]) => id !== "aside" || !!p?.aside);
}

export interface NodeProgress {
  running: boolean;
  exited: string | null;
  rpc: Probe;
  explorer_tip: number | null;
  peers: number | null;
  log_line: string | null;
  /** The node is rebuilding its data with -reindex, once, for a new release. */
  reindexing: boolean;
  /** v0.7.11: a start waiting for the eCash node after an unclean stop, in words. */
  waiting?: string | null;
}

export interface Peer {
  addr: string;
  subver: string;
  inbound: boolean;
  synced_blocks: number | null;
}

export interface Versions {
  app: string;
  node: string | null;
  commit: string | null;
}

export interface NodeStatus {
  state: RpcState;
  activity: string | null;
  message: string;
  managed: boolean;
  installed: boolean;
  /** The installed freebankd wasn't checked against its signature by this app, so it isn't started. */
  unverified: boolean;
  /** Started before the app last closed, and managed again since this launch. */
  adopted: boolean;
  /** For such a node: since when it has run without the app (unix seconds). */
  background_since: number | null;
  /** The "Keep running" setting. */
  keep_running: boolean;
  /** The node the app manages keeps running when the app closes. */
  keeps_running: boolean;
  exited: string | null;
  log_line: string | null;
  /** The node is rebuilding its data with -reindex, once, for a new release. */
  reindexing: boolean;
  version: string;
  blocks: number;
  headers: number;
  explorer_tip: number | null;
  /** Its newest block's time (unix seconds). */
  tip_time: number | null;
  /** Whole hours without a new block, once that is two hours with nothing left to download (v0.7.6): its network has
   *  paused, or it can't reach it. Not "In sync" then. */
  quiet_hours: number | null;
  l1_blocks: number | null;
  /** Peers that finished the handshake (v0.7.6): a connection that never answered isn't one. */
  peers: Peer[];
  tag: string | null;
  explorer: string;
  datadir: string;
  rest: string;
  enforcer: string;
  release: string | null;
  p2p_port: number;
  /** False when freebank.conf says listen=0: no incoming peers. */
  listens: boolean;
  /** freebank.conf binds the peer port to this computer only (v0.2.6). */
  peers_local?: boolean;
  /** v0.5.0: the eCash node and enforcer are the app's own; it starts and stops them. */
  own_stack?: boolean;
  /** v0.6.8: blocks the node marked invalid while its eCash view was behind, checked again, in words. */
  rechecked?: string | null;
  restarted?: string | null;
  /** The folder FreeBank last moved this data folder aside into (setup, a reset or a restore), while it is still there (v0.7.28). */
  moved_aside?: string | null;
  versions: Versions;
}

export interface ConnCheck {
  label: string;
  ok: boolean;
  detail: string;
}

export interface UpdateInfo {
  installed: string | null;
  latest: string | null;
  available: boolean;
  error: string | null;
  /** Easynet: why the newest release's chain wasn't taken (the chain in use stays). */
  chain_error: string | null;
  /** Easynet (v0.7.10): the chain needs this node release or newer, and the installed one is older. */
  needs: string | null;
}

export interface Removed {
  datadir: string;
  wallets: string[];
}

/** One line of the Obliterate list. The screen sends back each ticked id with the path it showed;
 * the app acts only on its own fresh list, and refuses a tick whose item now names another path. */
export interface WipeItem {
  id: string;
  kind: "app" | "node" | "earlier" | "aside" | "cache";
  label: string;
  path: string;
  size: number;
  /** Ticked when the list opens. */
  checked: boolean;
  /** Can be ticked at all. */
  allowed: boolean;
  note: string;
  /** The wallets deleting it would delete (none for a link, which goes alone). */
  wallets: string[];
}

/** A wallet backup: the wallet file it copies, and where the copy is. It covers only that wallet. */
export interface WalletBackup {
  wallet: string;
  saved: string;
  /** Written by this backup; false when an identical copy was already there (v0.7.21). */
  copied: boolean;
}

export interface WipeTick {
  id: string;
  path: string;
}

export interface ObliteratePlan {
  items: WipeItem[];
  wallets: string[];
  /** Everything the node's wallet holds, spendable or not yet: only with one wallet and the node
   * caught up. */
  balance: number | null;
  /** How much of balance isn't spendable yet (unconfirmed or newly mined), when any. */
  pending: number | null;
  balance_note: string | null;
  backups: WalletBackup[];
  /** What backing up will do beyond copying (stop the node for a moment), or why it can't. */
  backup_note: string | null;
  /** The app's copy of the recovery words (encrypted), which goes with the app's own folder. */
  seed: string | null;
  /** Why it can't run right now. */
  blocked: string | null;
  /** The eCash node is on another computer (v0.5.1): nothing there is deleted, in words. */
  elsewhere: string | null;
}

/** How to remove the app itself: "deb" (sudo apt remove freebank), "appimage" (delete the file at
 * path), "mac" (drag it to the Trash) or "other" (delete the program at path). */
export interface RemoveApp {
  kind: "deb" | "appimage" | "mac" | "other" | "network"; // "network": another network's data stays, so the app does (v0.5.0)
  path: string | null;
  /** "Remove the app too" can do it (v0.2.9): the .deb through the password prompt, the Mac app to the Bin. */
  can_remove: boolean;
}

export interface Obliterated {
  removed: string[];
  /** Deleted when the app closes. */
  at_exit: string[];
  /** On the list but not ticked. */
  kept: string[];
  backups: string[];
  app_removed: boolean;
  app: RemoveApp;
}

/** Sent when the window is closed with "Keep running" on and the app's node running. */
export interface QuitAsk {
  /** The node keeps running after the app closes (false: it started before the setting was on). */
  outlives: boolean;
  /** "Keep your phone connected when FreeBank is closed" is on and a phone is paired. */
  phone?: boolean;
  /** Phone sends are on: keeping the phone connected hands the passphrase to the background part. */
  phone_send?: boolean;
}

/** "restarted" | "external" (another program runs the node) | "saved" (the node isn't running) */
export type SetTagResult = "restarted" | "external" | "saved";

// Shared by the footer, the Node tab and Settings.
export const versions = writable<Versions | null>(null);
export const update = writable<UpdateInfo | null>(null);
/** The start screen is updating the FreeBank node (v0.7.11): the red box's button says so too. */
export const nodeUpdating = writable(false);

export async function checkForUpdate(force = false): Promise<UpdateInfo | null> {
  try {
    const u = (await tauriInvoke("update_check", { force })) as UpdateInfo;
    update.set(u);
    return u;
  } catch {
    return null;
  }
}

export type SettingsInput = Pick<Settings, "rest" | "enforcer" | "datadir" | "rpc_port" | "p2p_port">;

/** The same five fields (a port typed in a number field compares by its number). */
export const sameInput = (a: SettingsInput, b: SettingsInput): boolean =>
  a.rest === b.rest &&
  a.enforcer === b.enforcer &&
  a.datadir === b.datadir &&
  Number(a.rpc_port) === Number(b.rpc_port) &&
  Number(a.p2p_port) === Number(b.p2p_port);

/** Advanced's form when the saved settings change elsewhere (the app's own eCash node installed on other ports than the
 *  network's, a save in Settings): true to fill it again, when it is unedited (its fields still the saved values it was
 *  last filled from); false when edited, so it stays as typed; null when nothing saved changed. */
export function refillAfter(fields: SettingsInput, base: SettingsInput, saved: SettingsInput): boolean | null {
  if (sameInput(saved, base)) return null;
  return sameInput(fields, base);
}

export const BITWINDOW_URL = "https://releases.drivechain.info";

// Same rules as the Rust side (and freebankd), so the form can answer as you type.
const SEED_TAG = "ecxfreebank.com";
export function tagProblem(t: string): string {
  if (!t) return "Please enter a name.";
  if (t.length > 64) return "The name can be at most 64 characters.";
  if (/[^\x20-\x7e]/.test(t)) return "Use plain letters, digits, punctuation and spaces.";
  if (t.includes("#")) return "The name can't contain #.";
  if (/^["']|["']$/.test(t)) return "No quotes around the name, please.";
  if (/^ | $/.test(t)) return "No spaces at the start or end.";
  if (t === SEED_TAG) return `${SEED_TAG} is the FreeBank seed's name; pick your own.`;
  return "";
}

const TAG_ALPHABET = "abcdefghjkmnpqrstuvwxyz23456789";
export function randomTag(): string {
  const b = new Uint8Array(4);
  crypto.getRandomValues(b);
  return "freebank-" + Array.from(b, (x) => TAG_ALPHABET[x % TAG_ALPHABET.length]).join("");
}

// The only links the app opens: the explorers (beta's, and easynet's FreeBank one from v0.6.1), BitWindow's downloads, FreeBank's release pages (v0.2.0),
// the app's new-issue and private security-report pages on GitHub (v0.2.1, lib/report.ts), and the apt
// repository's page (v0.2.4, lib/appUpdate.ts). Beta's Telegram bot (Receive's "Get play money", v0.4.4 to v0.6.4) was
// deleted, and its links with it.
// tauri.conf.json's plugins.shell.open holds the same pattern, and the shell plugin enforces it; this
// copy keeps the browser build's window.open to them too. Keep the two alike (security/tests.rs checks).
export const OPENABLE =
  /^https:\/\/((explorer\.ecxfreebank\.com|fbeasy\.ecxfreebank\.com|apt\.ecxfreebank\.com|releases\.drivechain\.info|github\.com\/mbdrivechains\/(freebank|freebank-app)\/releases|github\.com\/mbdrivechains\/freebank-app\/(issues\/new|security\/advisories\/new))([\/?][A-Za-z0-9._~%\/?=&#+-]*)?)$/;

export async function openUrl(url: string): Promise<void> {
  if (!OPENABLE.test(url)) {
    console.warn(`FreeBank opens only its own links, not ${url}`);
    return;
  }
  try {
    await tauriInvoke("plugin:shell|open", { path: url });
  } catch {
    window.open(url, "_blank", "noopener");
  }
}

/** The app's own FreeBank node as a failed refresh finds it (v0.7.25): its status while that says it is down (stopped,
 *  crashed, or stopped on the Node tab), else null. Starting, busy or answering again is not down, and a status that
 *  can't be read proves nothing either way. */
export function downStatus(st: NodeStatus | null | undefined): NodeStatus | null {
  return st?.state === "down" ? st : null;
}

export const node = {
  setupInfo: () => tauriInvoke("setup_info") as Promise<SetupInfo>,
  saveSettings: (input: SettingsInput) => tauriInvoke("setup_save", { input }) as Promise<Settings>,
  stackCheck: () => tauriInvoke("stack_check") as Promise<StackCheck>,
  probe: () => tauriInvoke("node_probe") as Promise<Probe>,
  datadirCheck: () => tauriInvoke("datadir_check") as Promise<DatadirCheck>,
  /** `away`: the card's "Move to" name, which the move uses while it is free. */
  installStart: (tag: string, moveAside: boolean, away: string | null) =>
    tauriInvoke("install_start", { tag, moveAside, away }) as Promise<void>,
  installProgress: () => tauriInvoke("install_progress") as Promise<InstallProgress>,
  installCancel: () => tauriInvoke("install_cancel") as Promise<void>,
  start: () => tauriInvoke("node_start") as Promise<void>,
  stop: () => tauriInvoke("node_stop") as Promise<void>,
  progress: () => tauriInvoke("node_progress") as Promise<NodeProgress>,
  status: () => tauriInvoke("node_status") as Promise<NodeStatus>,
  connectLocal: () => tauriInvoke("connect_local") as Promise<boolean>,
  testConnection: (rest: string, enforcer: string) =>
    tauriInvoke("test_connection", { rest, enforcer }) as Promise<ConnCheck[]>,
  setTag: (tag: string) => tauriInvoke("node_set_tag", { tag }) as Promise<SetTagResult>,
  updateStart: () => tauriInvoke("update_start") as Promise<void>,
  updateProgress: () => tauriInvoke("update_progress") as Promise<InstallProgress>,
  /** When the chain data last moved aside for a new chain (unix seconds), or null (v0.7.11, Home's card). */
  moved: () => tauriInvoke("node_moved") as Promise<number | null>,
  removePrograms: () => tauriInvoke("remove_programs") as Promise<Removed>,
  deleteChainData: () => tauriInvoke("delete_chain_data") as Promise<void>,
  obliteratePlan: () => tauriInvoke("obliterate_plan") as Promise<ObliteratePlan>,
  walletBackup: () => tauriInvoke("wallet_backup") as Promise<string[]>,
  obliterate: (ticks: WipeTick[]) => tauriInvoke("obliterate", { ticks }) as Promise<Obliterated>,
  /** "Remove the app too", after Obliterate removed the app's own folder. */
  removeAppItself: () => tauriInvoke("remove_app_itself") as Promise<void>,
  quit: () => tauriInvoke("app_quit") as Promise<void>,
  /** Ctrl+Q (Linux): ask what to stop, as ⌘Q does on a Mac; quits at once when there is nothing to ask. */
  quitAsked: () => tauriInvoke("app_quit_asked") as Promise<void>,
  setKeepRunning: (on: boolean) => tauriInvoke("node_set_keep_running", { on }) as Promise<Settings>,
  restart: () => tauriInvoke("node_restart") as Promise<void>,
  refetchStart: () => tauriInvoke("refetch_start") as Promise<void>,
};

/** Call `cb` when the window is closed with "Keep running" on. Returns a function that stops listening. */
export async function onQuitRequested(cb: (ask: QuitAsk) => void): Promise<() => void> {
  const { listen } = await import("@tauri-apps/api/event");
  return listen<QuitAsk>("quit-requested", (e) => cb(e.payload));
}

/** "29 Sep 2026, 14:02" for a unix time. */
export function when(unix: number): string {
  return new Date(unix * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** How long a node has had no new block (v0.7.6): "3 hours", "2 days". */
export function quietFor(hours: number): string {
  return hours < 48 ? `${hours} hours` : `${Math.floor(hours / 24)} days`;
}

/** "12.3 of 45.6 MB", or "Connecting…" before the server has answered. */
export function megabytes(bytes: number, total: number | null): string {
  if (!bytes && !total) return "Connecting…";
  const mb = (n: number) => (n / 1e6).toFixed(1);
  return `${mb(bytes)}${total ? ` of ${mb(total)}` : ""} MB`;
}

/** A node log line in words (v0.2.6, the UX walk-through: the sync screen showed raw node lines for minutes). A line
 *  that reads like an error is shown as it is; routine lines get a phrase; anything else isn't shown. */
export function friendlyLog(line: string | null | undefined): string | null {
  if (!line) return null;
  if (/error|fail|corrupt|unable|cannot|refus/i.test(line)) return line;
  const rules: [RegExp, string][] = [
    // A new node lists eCash's block hashes before its first block: about 2 minutes on beta (2026-10), seconds after.
    [/mainchain block cache/i, "Reading the eCash chain… (the first start takes about 2 minutes)"],
    [/bmm|enforcer/i, "Reading the eCash chain…"],
    [/mempool/i, "Loading payments that wait for a block…"],
    [/reindex/i, "Rebuilding the chain index…"],
    [/block index|loading block|block database/i, "Loading the chain…"],
    [/verifying/i, "Checking recent blocks…"],
    [/rewinding|replaying|rolling/i, "Catching up after the last stop…"],
    [/wallet/i, "Opening your wallet…"],
    [/updatetip|height=/i, "Taking in blocks…"],
    [/peer|addrman|bound to|connection/i, "Finding other FreeBank nodes…"],
  ];
  for (const [re, words] of rules) if (re.test(line)) return words;
  return null;
}

/** `run` one at a time: a call while one runs makes it run once more after it, with that call's argument (the latest
 *  call's, when several came meanwhile), never two at once. Each caller's promise ends when the run it asked for has.
 *  Once `stop()` is true (the screen has gone), no further run starts. */
export function oneAtATime<A>(run: (a: A) => Promise<void>, stop: () => boolean = () => false): (a: A) => Promise<void> {
  let running: Promise<void> | null = null;
  let again: { a: A } | null = null;
  return (a: A) => {
    if (running) {
      again = { a };
      return running;
    }
    running = (async () => {
      let next: { a: A } | null = { a };
      try {
        while (next && !stop()) {
          again = null;
          await run(next.a);
          next = again;
        }
      } finally {
        running = null;
        again = null;
      }
    })();
    return running;
  };
}
