// The eCash node FreeBank runs for itself, when a newer release of it waits (ux's walk of v0.7.22, with FreeBank's
// node due an update too): the app doesn't start the old one (stack.rs start_inner), and FreeBank's node, which needs
// it, can't start either. So its update comes first, and FreeBank's node starts once it's in place.
//
// The decisions are here, apart from the screens, so `npm run check:ecash` can pin them.
import { writable } from "svelte/store";
import { megabytes } from "./node";
import { NEWER_NODE_START, stack, stackStages, type StackProgress, type StackStatus } from "./network";

/** While the eCash node's update runs as the first of both (the red box's or the Node tab's Update): its new tag. */
export const ecashUpdating = writable<string | null>(null);
/** Its progress while it runs (v0.7.24, ux's walk of v0.7.23): the red box says the step it's on, since the set-up card
 *  that lists them can be below the fold. Null when no such update runs. */
export const ecashProgress = writable<StackProgress | null>(null);

/** A newer eCash node waits in place of the installed one the app uses: until it's updated, nothing starts. */
export function ecashDue(own: StackStatus | null | undefined): own is StackStatus & { update: string } {
  return !!own?.installed && !!own.update && !!own.in_use;
}

/** A start, or the start that ends the FreeBank node's update, refused because that newer eCash node waits. */
export function ecashRefused(...errors: (string | null | undefined)[]): boolean {
  return errors.some((e) => !!e && e.startsWith(NEWER_NODE_START + "eCash node"));
}

/** What the start screen shows while FreeBank's node isn't running yet. "boxed": the network's chain left the FreeBank
 *  node behind and the red box's Update is the way on (it updates the eCash node first when that waits too). "ecash":
 *  only the eCash node holds the start up, and its own Update is offered there. "starting": the node is on its way, or
 *  another error stands. Never the waiting words ("Warming up", "This can take a few minutes") while a start is
 *  refused. */
export type StartView = "boxed" | "ecash" | "starting";

export function startView(o: {
  /** The update check's `needs`: the red box shows. */
  needs: boolean;
  /** The start was refused for the new chain (network.rs too_old). */
  newChain: boolean;
  startError: string;
  /** The red box's update's error. */
  updateError: string;
}): StartView {
  const refused = ecashRefused(o.startError, o.updateError);
  if (o.needs && (o.newChain || refused || !o.startError)) return "boxed";
  return refused ? "ecash" : "starting";
}

/** An error to show as it is: not the eCash refusal, which says to go to Settings while the screen offers its Update. */
export function shownError(e: string): string {
  return ecashRefused(e) ? "" : e;
}

/** A refused start can go ahead: the newer eCash node is in place and its update has ended. */
export function ecashInPlace(own: StackStatus | null | undefined, prog: StackProgress | null | undefined): boolean {
  return !!own?.installed && !own.update && !prog?.running;
}

/** The line an install stopped by hand ends with (stack.rs `stop`), where Continue is the way on (a snapshot still to
 *  load). */
export const STOPPED_CONTINUE = "Stopped. Continue carries on from where it was.";
/** The same stop on the set-up card whose way on is Start it (stopped as it caught up: its node in place). */
export const STOPPED_START_IT = "Stopped. Start it carries on from where it was.";
/** An install's last line on the set-up card: a stop's names the button that card shows. */
export function stopLine(error: string, startIt: boolean): string {
  return startIt && error === STOPPED_CONTINUE ? STOPPED_START_IT : error;
}

/** Start it on the set-up card: shown as the install shows its last two steps (Start them, then Catch up with the
 *  chain, with its block), from the node's status, in place of the stopped card and its stop line. */
export const START_STEPS = ["start", "sync"];
export function startSteps(own: StackStatus): StackProgress {
  return {
    running: true,
    done: false,
    stage: own.node_up && own.enforcer_up ? "sync" : "start",
    bytes: 0,
    total: null,
    blocks: own.blocks,
    headers: own.headers,
    error: null,
    snapshot: null,
  };
}

/** Settings' "Start them" (and Home's): not while a newer node waits, or a snapshot, since the start is refused then. */
export function canStartThem(own: StackStatus): boolean {
  return !(own.node_up && own.enforcer_up) && !own.snapshot_pending && !own.update;
}

/** An eCash node's block count while it catches up, with the tip it heads for only once it knows of more blocks than it
 *  has (as Settings › Network says it). A node just started has heard of no newer blocks yet, and "block 6,430 of
 *  6,430" read as caught up. */
export function blockOf(blocks: number | null | undefined, headers: number | null | undefined): string {
  const b = blocks ?? 0;
  return headers != null && headers > b ? `block ${b.toLocaleString()} of ${headers.toLocaleString()}` : `block ${b.toLocaleString()}`;
}

/** The eCash install's stage in words, as Settings shows it: "Download the eCash node: 12 of 50 MB", "Unpack…". */
export function stackStepWords(p: StackProgress | null | undefined): string {
  if (!p?.running) return "";
  const label = stackStages(p.snapshot).find(([id]) => id === p.stage)?.[1];
  if (!label) return "";
  if (p.stage.startsWith("download")) return `${label}: ${megabytes(p.bytes, p.total)}`;
  // Catching up, as the set-up card counts it (v0.7.24).
  if (p.stage === "sync" && p.headers) return `${label}: ${blockOf(p.blocks, p.headers)}`;
  return `${label}…`;
}

/** The eCash node's update, to its end (an update already under way, from Settings, is followed instead). Leaves a user
 *  on another computer's node there, as Settings' Update does. Rejects with the install's own error. */
export async function updateEcash(
  seen: (p: StackProgress) => void,
  api: Pick<typeof stack, "install" | "progress"> = stack,
  waitMs = 700,
): Promise<void> {
  const now = await api.progress().catch(() => null);
  if (!now?.running) await api.install();
  try {
    for (;;) {
      await new Promise((r) => setTimeout(r, waitMs));
      const p = await api.progress().catch(() => null);
      if (!p) continue;
      ecashProgress.set(p);
      seen(p);
      if (p.running) continue;
      if (p.done) return;
      throw p.error || "The eCash node's update didn't finish.";
    }
  } finally {
    ecashProgress.set(null);
  }
}
