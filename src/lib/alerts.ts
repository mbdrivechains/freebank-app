import { writable } from "svelte/store";
import { tauriInvoke } from "./api";

// Update alerts (v0.7.6, alerts.rs): a node the app uses says it may need an update (its own `warnings`), has stopped
// adding blocks it knows of, or has heard of no new block for two hours. Shown on every screen while it holds; no
// dismiss.
export interface NodeAlert {
  /** Whose node: FreeBank's, or the eCash node the app uses. */
  node: "freebank" | "ecash";
  /** "warning": the node's own text. "stalled": 30 minutes with headers ahead of blocks, out of initial sync.
   *  "quiet": no new block for two hours (`hours`), with nothing left to download. "l1-wait" (FreeBank's node, v1.2.10
   *  on): its next block waits for an eCash block the eCash node doesn't have yet; it carries on by itself. "lonely"
   *  (v0.7.17, ux's FRICTION 106): no peer for 10 minutes (`minutes`), so it can't hear of new blocks; in place of
   *  "quiet". "node-update" (v0.7.19): the app comes with a newer eCash node (`text`, its tag) than the one it installed
   *  here, which keeps running until Settings › Network updates it. "attest-stuck" (FreeBank's, v0.7.30): automatic
   *  house attests are on and their round has been under way for 5 minutes or more (`minutes`). */
  kind: "warning" | "stalled" | "quiet" | "l1-wait" | "lonely" | "node-update" | "attest-stuck";
  text: string;
  blocks: number | null;
  headers: number | null;
  /** For "quiet": the newest block's time (unix seconds), whole hours since, and peers that finished the handshake. */
  tip_time: number | null;
  hours: number | null;
  peers: number | null;
  /** For "lonely": whole minutes since the app first saw it with no peers. For "attest-stuck": whole minutes the round
   *  has been under way. */
  minutes?: number | null;
}

export const nodeAlerts = writable<NodeAlert[]>([]);

/** The newest block FreeBank's explorer has on a test network (v0.7.13, ux's FRICTION 89), read while a node hears no
 *  new block: null when nothing is asked (eCash mainnet) or nothing answers. */
export interface NetworkTip {
  height: number;
  /** unix seconds */
  time: number;
}
export const networkTip = writable<NetworkTip | null>(null);

/** The network itself seems to have paused: its explorer has had no new block for as long as a quiet alert waits
 *  (two hours), so there is nothing to fix on this computer. */
export function networkPaused(tip: NetworkTip | null, now = Date.now() / 1000): boolean {
  return !!tip && now - tip.time >= 2 * 60 * 60;
}

/** An alert that asks the test network's explorer whether the network itself has paused (`network_tip`). */
export function asksTip(a: NodeAlert): boolean {
  return a.kind === "quiet" || (a.kind === "lonely" && a.node === "freebank");
}

/** How long a FreeBank node has had no peers before the box says a new chain's update would show in it (networks whose
 *  chain moves to new ones, `new_chains`): past a restart's or a Wi-Fi drop's reconnecting. */
export const NEW_CHAIN_NOTE_MINUTES = 60;

export async function checkNodeAlerts(): Promise<void> {
  try {
    const alerts = (await tauriInvoke("node_alerts")) as NodeAlert[];
    nodeAlerts.set(alerts);
    // v0.7.33 (ux's walk of v0.7.32, FRICTION 128 (3)): also for a FreeBank node with no peers. After a test network's
    // cut its FreeBank nodes stop, so a node left on the old chain has no peers rather than a quiet tip, and the box
    // only said to check this computer's connection, for the ten hours until a new release came.
    networkTip.set(alerts.some(asksTip) ? ((await tauriInvoke("network_tip")) as NetworkTip | null) : null);
  } catch {
    // Not now: the screens already say when a node is down.
  }
}

let timer: ReturnType<typeof setInterval> | null = null;
export function startNodeAlertChecks(): void {
  if (timer) return;
  setTimeout(() => checkNodeAlerts(), 20_000);
  timer = setInterval(() => checkNodeAlerts(), 60_000);
}
