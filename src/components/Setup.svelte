<script lang="ts">
  // First run: find the eCash beta stack, then connect to a running FreeBank node, or install
  // and start one. Dispatches "ready" once the wallet can talk to the node. ("manual", for a node
  // elsewhere, is not offered for now.) Each step after the first can go back one: the
  // install screen to the eCash node, a download can be cancelled, and a node this screen started
  // can be stopped. The header's gear opens Settings here too (`settingsOpen`), so someone stuck in
  // setup can still delete chain data, remove FreeBank or obliterate. Its index is Settings' own, cut to what setup
  // has: Connection, About (the app's update and About and legal, which the first-run notice points to), Start over.
  import { createEventDispatcher, onDestroy, onMount } from "svelte";
  import AdvancedSettings from "./AdvancedSettings.svelte";
  import AppUpdate from "./AppUpdate.svelte";
  import EcashUpdateText from "./EcashUpdateText.svelte";
  import HelpSettings from "./HelpSettings.svelte";
  import NodeSettings from "./NodeSettings.svelte";
  import PathText from "./PathText.svelte";
  import StackStages from "./StackStages.svelte";
  import { addSample, sayLeft, secondsLeft, type SyncSample } from "../lib/syncEta";
  import { blockOf, canStartThem, ecashDue, ecashInPlace, ecashRefused, ecashUpdating, shownError, stackStepWords, startSteps, startView, stopLine, updateEcash, START_STEPS } from "../lib/ecashFirst";
  import { checkNodeAlerts } from "../lib/alerts";
  import {
    friendlyLog,
    installStages,
    megabytes,
    node,
    nodeUpdating,
    openUrl,
    randomTag,
    tagProblem,
    versions,
    oneAtATime,
    BITWINDOW_URL,
    INSTALL_STAGES,
    checkForUpdate,
    update,
    type DatadirCheck,
    type InstallProgress,
    type NodeProgress,
    type SetupInfo,
    type StackCheck,
  } from "../lib/node";
  import {
    aOrAn,
    gigabytes,
    network,
    snapshotWords,
    stack as ownStack,
    switchNetwork,
    SNAPSHOT_PENDING_START,
    NEWER_NODE_START,
    NEW_CHAIN_NODE,
    type Remote,
    type StackProgress,
    type StackStatus,
  } from "../lib/network";

  const dispatch = createEventDispatcher<{ ready: void; manual: void }>();

  /** Settings shown instead of the setup screens (the header's gear). */
  export let settingsOpen = false;
  const SETTINGS_PARTS = [["connection", "Connection"], ["about", "About"], ["startover", "Start over"]] as const;
  /** Which part; the app's update alert opens About. */
  export let settingsPart: (typeof SETTINGS_PARTS)[number][0] = "connection";

  // "stack": the eCash node and enforcer, found or not.
  type Screen = "checking" | "unsupported" | "stack" | "locked" | "install" | "installing" | "syncing";
  let screen: Screen = "checking";
  let info: SetupInfo | null = null;
  let stack: StackCheck | null = null;
  /** Advanced holds typed addresses that differ from the saved ones, which the checklist shows. */
  let advEdited = false;
  /** Advanced on the eCash node screen opens when the eCash node is found (on first show, or once it turns up), and is
   *  otherwise left as the user has it: each look (check) replaces `stack`, and a save under Advanced looks again, so
   *  following every replace shut it after each save. */
  let advOpen = false;
  $: stackFound = !!stack?.found;
  $: if (stackFound) advOpen = true;
  let datadir: DatadirCheck | null = null;
  let lockedMessage = "";
  let checking = false;

  let tag = "";
  let moveAside = false;
  // An earlier install's folder: "use" it (its blocks, wallet and name) or start "fresh" (moved aside).
  let earlier: "use" | "fresh" | null = null;
  $: problem = tagProblem(tag);
  // Someone who has never installed FreeBank's node: easynet leads (v0.6.2, in place of beta's demo), as it takes
  // minutes, not a full node's hours, and its faucet gives test coins.
  $: newcomer = !info?.installed;
  // Said right by the Install button whenever it is disabled.
  $: installBlocked =
    datadir?.kind === "node"
      ? datadir.message
      : problem
        ? "Fix the name above to continue."
        : datadir?.kind === "other" && !moveAside
          ? "Tick the box above so the folder can be moved aside first."
          : datadir?.kind === "earlier" && !earlier
            ? "Choose Use it or Start fresh above."
            : "";

  function chooseEarlier(c: "use" | "fresh") {
    earlier = c;
    // The name goes with the choice, unless it was changed by hand.
    if (c === "fresh" && datadir?.tag && tag === datadir.tag) tag = info?.suggested_tag ?? tag;
    if (c === "use" && datadir?.tag && tag === info?.suggested_tag) tag = datadir.tag;
  }

  // "It holds blocks up to 403, a wallet and the name “Kestrel” on its blocks."
  function earlierFacts(d: DatadirCheck): string {
    const parts = [
      ...(d.height != null ? [`blocks up to ${d.height.toLocaleString()}`] : []),
      ...(d.has_wallet ? ["a wallet"] : []),
      ...(d.tag ? [`the name “${d.tag}” on its blocks`] : []),
    ];
    if (parts.length === 0) return "";
    const last = parts.pop();
    return `It holds ${parts.length ? `${parts.join(", ")} and ${last}` : last}.`;
  }

  let install: InstallProgress | null = null;
  let prog: NodeProgress | null = null;
  let startError = "";
  // Set when this screen started the node, so going back may stop it. A node that was already
  // starting when the app opened is left alone.
  let startedHere = false;
  let stopping = false;
  let backError = "";
  let cancelling = false;
  let cancelError = "";
  // Said on the install screen after "Cancel".
  let cancelledNote = "";
  let timer: ReturnType<typeof setTimeout> | null = null;
  let pollGen = 0;

  // The install's steps (lib/node.ts), the folder's move among them only when this install moves it.
  $: stages = installStages(install);
  $: stageIndex = install ? stages.findIndex(([id]) => id === install!.stage) : -1;
  // The stages the backend lets "Cancel" stop (install::cancellable): nothing is written yet.
  const CANCELLABLE = ["release", "signature", "download", "verify"];
  $: canCancel = !install || (install.running && CANCELLABLE.includes(install.stage));
  // While Cancel shows, the download's bar keeps its place (empty before, full after), so Cancel
  // never moves under the pointer.
  const DOWNLOAD = INSTALL_STAGES.findIndex(([id]) => id === "download");
  $: downloadPct =
    stageIndex > DOWNLOAD ? 100 : stageIndex === DOWNLOAD && install?.total ? (install.bytes / install.total) * 100 : 0;

  // A double-click's second click lands on whatever replaced the button: Install and Cancel can
  // share a spot. Only the first click counts (a key press has detail 0).
  function firstClick(fn: () => void) {
    return (e: MouseEvent) => {
      if (e.detail <= 1) fn();
    };
  }

  // One request at a time: the next poll is scheduled only after this one returns, so a busy
  // node (the RPC stalls while it verifies blocks) never gets a pile of queued calls.
  function poll(fn: () => Promise<void>, ms: number) {
    stopPolling();
    const gen = ++pollGen;
    const tick = async () => {
      await fn();
      if (gen === pollGen) timer = setTimeout(tick, ms);
    };
    tick();
  }
  function stopPolling() {
    pollGen++;
    if (timer) clearTimeout(timer);
    timer = null;
  }
  onDestroy(stopPolling);

  // auto: once the eCash node and enforcer are found, go straight on to installing or starting
  // FreeBank. Off when the user came back to look at them.
  // One look at a time: two at once each acted on what it had read (an install stopped in Settings, then Back, while
  // the look after the install still waited on its start), and the later one's screen stood on a state the earlier one
  // then changed. A call while one runs makes it look once more after it; none starts once setup has gone.
  let gone = false;
  onDestroy(() => (gone = true));
  const lookOnce = oneAtATime(look, () => gone);
  function check(auto = true): Promise<void> {
    return lookOnce(auto);
  }
  async function look(auto: boolean) {
    checking = true;
    stopPolling();
    startError = "";
    backError = "";
    // Going on straight after the eCash node's update (its finished steps in sight, ownFinishing): what this reads is
    // kept back until FreeBank's node has started and the screen has moved on, so the steps lead straight to "Starting
    // FreeBank", with no moment of the found screen between.
    let held: { stack: StackCheck; own?: StackStatus | null } | null = null;
    try {
      info = await node.setupInfo();
      versions.update((v) => v ?? { app: info!.app_version, node: null, commit: null });
      if (!tag) tag = info.current_tag || info.suggested_tag;
      if (info.platform_error) {
        screen = "unsupported";
        return;
      }
      const probe = await node.probe();
      if (probe.state === "up") return finish();
      if (probe.state === "warming") {
        startedHere = false;
        return watchNode();
      }
      if (probe.state === "locked") {
        lockedMessage = probe.message;
        screen = "locked";
        return;
      }
      let next = await node.stackCheck();
      // The app's own eCash node and enforcer (v0.5.0), stopped: start them, then look again. Not while they are being
      // installed (this screen was left and opened again): the install starts them itself.
      const ownStack_ = info.settings.stack;
      const ownInstalling = !next.found && $network.stack ? await ownStack.progress().catch(() => null) : null;
      // Stopped by hand (Stop them, an install stopped there included): a choice, so it waits for Start it or the
      // install's Continue, as an install's card waits for Install.
      if (
        !next.found &&
        ownStack_ &&
        !ownInstalling?.running &&
        info.settings.rest === `127.0.0.1:${ownStack_.ports.rpc}` &&
        !(await ownStack.status().catch(() => null))?.held
      ) {
        try {
          await ownStack.start();
          next = await node.stackCheck();
        } catch (e) {
          // A snapshot waiting to load: its card offers Continue (v0.5.1). A newer node pinned: its card offers Update
          // (v0.6.7; before, this said to update in Settings, at the foot of the screen).
          if (![SNAPSHOT_PENDING_START, NEWER_NODE_START].some((m) => String(e).startsWith(m))) startError = String(e);
        }
      }
      if (ownFinishing && screen === "stack" && next.found && auto) held = { stack: next };
      else setStack(next);
      if (!next.found && $network.stack) {
        own = await ownStack.status(true).catch(() => null);
        // An install under way (this screen was left and opened again): its progress again.
        const p = ownInstalling;
        // This look stopped any watchOwn: steps it last read as running give way to this reading, so they don't keep
        // the list hidden (an install stopped in Settings, then Back to setup).
        if (!p?.running && ownProg?.running) ownProg = p;
        if (p?.running) {
          ownProg = p;
          watchOwn();
        } else if (own?.installed && !own.snapshot_pending && own.node_up) {
          // Installed and catching up (a full sync takes days): look again every few seconds, and go on once it's there.
          watchSyncingOwn();
        }
      } else if (next.found && $network.stack) {
        // Found running, it may still be the app's own older node (left running from before the app's update), whose
        // newer release waits: FreeBank's start is refused until that is in place, so this screen offers its Update in
        // place of Continue (v0.7.24, a walk of v0.7.23).
        const o = await ownStack.status().catch(() => null);
        if (held) held.own = o;
        else own = o;
        // That update may be under way already (Back pressed on the start screen just after its Update, while the old
        // pair still stops): its step again, followed to its end, as when nothing is found.
        const p = await ownStack.progress().catch(() => null);
        if (p?.running) {
          ownProg = p;
          watchOwn();
        } else if (ownProg?.running) ownProg = p;
      }
      if (!next.found || !auto) {
        screen = "stack";
      } else {
        await proceed();
      }
    } catch (e) {
      startError = String(e);
      screen = "stack";
    } finally {
      if (held) {
        setStack(held.stack);
        if (held.own !== undefined) own = held.own;
      }
      checking = false;
    }
  }

  async function proceed() {
    if (info?.installed) {
      await startNode();
    } else {
      await showInstall();
    }
  }

  // The eCash node and enforcer, installed by the app itself (v0.5.0; easynet): the status before (its ports, and
  // which other programs hold the defaults) and the install's progress.
  let own: StackStatus | null = null;
  let ownProg: StackProgress | null = null;
  /** The eCash node's install or update has just ended and setup looks again (check): its steps stay in sight, all done,
   *  until setup moves on, in place of the card from before it ran, with its greyed Update. */
  let ownFinishing = false;
  $: ownStepsShow = !!ownProg && (ownProg.running || (ownFinishing && ownProg.done));
  /** The list's check is from before the eCash node's install or update now running, or just ended: it stays hidden,
   *  behind the steps, until checked again (setStack), so a state from before is never shown as current. */
  let listOld = false;
  function setStack(c: StackCheck) {
    stack = c;
    listOld = false;
  }
  /** The eCash node found running is the app's own, and a newer release of it waits (v0.7.24): its Update, not Continue. */
  $: foundDue = !!stack?.found && ecashDue(own);
  /** The app's own eCash node has a newer release waiting, whether its old node still runs or not: the enforcer won't
   *  start until it's in place, so the set-up card says an update is needed and offers it, never that setup goes on by
   *  itself. (A snapshot still to load is offered its Continue first.) */
  $: ownUpdateWaits = !!own?.installed && !!own.update && !own.snapshot_pending;
  /** The app's own eCash node is in place, with no update or snapshot waiting (v0.7.25): the set-up card is about it as
   *  it is, running or stopped, no longer about what setting it up does. */
  $: ownSetUp = !!own?.installed && !own.update && !own.snapshot_pending;
  /** The set-up card offers Start it (the app's own eCash node in place and stopped), so a stop's line names it. */
  $: ownStartIt =
    !(ownStepsShow && ownProg) && !ownStarting && !own?.snapshot_pending && !(ownUpdateWaits && own) && !!(own?.installed && canStartThem(own));
  /** What the app's own eCash node and enforcer are doing while setup doesn't find them, for the screen's first words
   *  (v0.7.25). Null when its node isn't running: then "This computer doesn't have them running yet". "node" when its
   *  node runs and its enforcer doesn't (refused while a newer release waits, or not started). "both" when both run and
   *  the stack check has the enforcer answering and the node answering with fewer blocks than the chain's check block
   *  (not merely off it, as a node on another chain is). "up" when both run without that proof (easynet's check block
   *  is its first, and a check can be from before they started): the screen then claims neither. While an install or
   *  update runs or has just ended, it says none of these: it stops the old ones first, the status read before it no
   *  longer holds, and its steps say where it is. */
  $: ownRunning = !(own?.in_use && own.node_up)
    ? null
    : !own.enforcer_up
      ? "node"
      : stack?.enforcer_ok && stack.l1_behind
        ? "both"
        : "up";
  // On beta, easynet is offered (beta has closed, v0.6.8; before, as the way that needs no BitWindow). Easynet's own
  // offer of beta went with it.
  $: easynetOffered = $network.id === "beta" && $network.all.some(([id, , offered]) => id === "easynet" && offered);
  // Beta's (v0.5.1): the whole chain (about 890 GB), from a snapshot when one answers (looked for first),
  // its blocks on a disk of their own if the person likes.
  $: bigChain = (own?.full_gb ?? 0) >= 100;
  $: available = (own?.offers ?? []).filter((o) => o.available);
  // The first snapshot that answers, until the person picks one (v0.6.3: not fixed at the first look, which comes before
  // the snapshots are asked when the old node is still installed, as after Stop and delete).
  let startFrom: string | null = null;
  let startPicked = false;
  $: if (own && !startPicked) startFrom = available[0]?.id ?? "full";
  let blocksElsewhere = false;
  let blocksDir = "";
  let blocksFree: number | null = null;
  // An install refused before it starts (a blocks folder that won't do, one already running): said in the card, by its
  // button, not at the foot of the page.
  let ownError = "";
  let blocksMissing = false;
  async function checkBlocksDir() {
    ownError = "";
    const d = blocksDir.trim();
    blocksFree = d ? await ownStack.free(blocksDir).catch(() => null) : null;
    blocksMissing = !!d && blocksFree == null;
  }
  $: diskFree = blocksElsewhere ? (blocksDir.trim() ? blocksFree : null) : (own?.blocks_free ?? null);
  $: diskShort = bigChain && diskFree != null && diskFree < (own?.full_gb ?? 0) * 1e9;

  async function installOwn(resume = false) {
    // A start refused because this update waits stays said while the update runs, so the refused screen keeps its step
    // line and its Back. check() clears it once the update is done and starts FreeBank's node.
    if (!ecashRefused(startError)) startError = "";
    ownError = "";
    try {
      await ownStack.install(
        bigChain && !resume
          ? { snapshot: startFrom, blocks: blocksElsewhere ? blocksDir.trim() || null : null, take: true }
          : { take: true },
      );
    } catch (e) {
      ownError = String(e);
      return;
    }
    watchOwn();
  }
  function watchOwn() {
    let step = "";
    listOld = true;
    poll(async () => {
      ownProg = await ownStack.progress().catch(() => ownProg);
      // Its ports are saved as "Choose its ports" ends, before the next step begins, and may not be the network's (a
      // port held by another program): the list and Advanced read the saved settings again at each new step, so they
      // never name a port it isn't on.
      if (ownProg && ownProg.stage !== step) {
        step = ownProg.stage;
        info = await node.setupInfo().catch(() => info);
      }
      if (ownProg && !ownProg.running) {
        stopPolling();
        if (ownProg.done) {
          // The alerts read before the install still hold "Your eCash node has an update": read them again now, or the
          // box shows it once setup is past, until the next minute's check.
          checkNodeAlerts();
          ownFinishing = true;
          check().finally(() => (ownFinishing = false));
        } else {
          own = await ownStack.status(true).catch(() => own);
          // Stopped or failed: the list comes back checked now (its node may run, or have stopped).
          const c = await node.stackCheck().catch(() => null);
          if (c) setStack(c);
        }
      }
    }, 700);
  }
  function watchSyncingOwn() {
    poll(async () => {
      own = await ownStack.status(true).catch(() => own);
      const c = await node.stackCheck().catch(() => null);
      if (c?.found) {
        stopPolling();
        check();
      } else if (c) {
        // The screen's first words follow it (ownRunning): the check from before it started says nothing ran.
        setStack(c);
      }
    }, 10000);
  }

  // Stop and delete (v0.5.1): the install, the snapshot or the sync stops at once, and what it wrote goes.
  let removing = false;
  async function removeOwn() {
    removing = true;
    startError = "";
    try {
      await ownStack.remove();
      ownProg = null;
    } catch (e) {
      startError = String(e);
    }
    removing = false;
    stopPolling();
    await check(false);
  }

  /** Start it pressed: until setup has looked again, the card shows the start's steps from the node's status, read
   *  every 2 s, not the stopped card with its stop line (the start waits up to 2 minutes for it to catch up). */
  let ownStarting = false;
  async function startOwn() {
    ownStarting = true;
    if (ownProg && !ownProg.running) ownProg = null;
    const follow = setInterval(async () => (own = await ownStack.status().catch(() => own)), 2000);
    try {
      await goOn(async () => {
        await ownStack.start();
      });
      await check();
    } finally {
      clearInterval(follow);
      ownStarting = false;
    }
  }

  // Another computer's eCash node and enforcer (v0.5.1): found by its IP or Tailscale name, used as they are.
  let remoteHost = "";
  let remote: Remote | null = null;
  let finding = false;
  async function findRemote() {
    if (!remoteHost.trim()) return;
    finding = true;
    remote = null;
    try {
      remote = await ownStack.findRemote(remoteHost);
    } catch (e) {
      startError = String(e);
    }
    finding = false;
  }
  async function useRemote() {
    const r = remote;
    if (!r?.rest || !r.enforcer) return;
    await goOn(async () => {
      await ownStack.useRemote(r.rest!, r.enforcer!);
    });
    remote = null;
    await check();
  }

  async function showInstall(go = true) {
    datadir = await node.datadirCheck();
    moveAside = false;
    earlier = null;
    cancelledNote = "";
    screen = "install";
    // v0.7.11 (ux's FRICTION 4): nothing to decide, so carry straight on with the made-up name; the Node tab offers
    // Change. The screen stays for an old folder to use or move aside, and after a Cancel. It stays too, waiting for
    // Install, after "Remove FreeBank" (its card says FreeBank can be installed again whenever you like) and after a save
    // under Advanced with another folder or before any install (v0.7.27, ux's walk of v0.7.26): the app keeps that in
    // its settings (install_waits), until an install puts a node in place, so a restart waits too.
    if (go && !info?.settings.install_waits && !problem && (datadir?.kind === "new" || datadir?.kind === "ours")) {
      await startInstall();
    }
  }

  // "Continue" on the eCash node screen, and "Back" after a failed install.
  async function goOn(step: () => Promise<void>) {
    checking = true;
    startError = "";
    try {
      await step();
    } catch (e) {
      startError = String(e);
    } finally {
      checking = false;
    }
  }

  let finishing = false;
  async function finish() {
    finishing = true;
    stopPolling();
    await node.connectLocal();
    dispatch("ready");
  }

  // The sync screen keeps showing the last "Catching up" while the node is only busy connecting blocks (it answers
  // late), instead of flicking back to "Starting FreeBank" (v0.2.5). A node that stops or rebuilds starts over.
  let lastUp: NodeProgress | null = null;
  $: if (prog?.rpc.state === "up") lastUp = prog;
  $: if (prog && (prog.rpc.state === "down" || prog.reindexing || prog.exited)) lastUp = null;
  $: view = prog?.rpc.state === "warming" && prog.rpc.busy && lastUp ? { ...lastUp, log_line: prog.log_line } : prog;

  // What the node's start says while it waits before starting (v0.6.8: after an unclean stop, for the eCash node).
  let startWords = "";
  // The node is older than its network's chain needs (v0.7.0: easynet's new chain on v1.1.0): the update is the way on,
  // offered here; it starts the new node itself, which moves the old chain's data aside and syncs the new one.
  $: newChain = startError.includes(NEW_CHAIN_NODE);
  // v0.7.12 (ux's FRICTION 47): when the red box above already offers the update, this screen says "Update needed"
  // and drops its own copy of the notice and button, so the way on shows once. Also before the node refuses: on the
  // first open it still catches up the old chain ("Catching up 59 / 428, 0 peers"), which only stalls (ux's walk of
  // v0.7.12). Another start error stays in sight.
  // v0.7.23 (ux's walk of v0.7.22): a start refused because a newer eCash node waits says "Update needed" too, with that
  // node's Update (or, when the red box shows, its Update does both), and never the waiting words (lib/ecashFirst.ts).
  $: startShows = startView({ needs: !!$update?.needs, newChain, startError, updateError: chainUpdError });
  $: boxed = startShows === "boxed";
  $: ecashWaits = startShows === "ecash";
  $: if (newChain && !$update?.latest) checkForUpdate(true);
  let chainUpd: InstallProgress | null = null;
  let chainUpdError = "";
  // From the press until the update ends, so a second press (here or in the red box) does nothing.
  let chainBusy = false;
  $: nodeUpdating.set(chainBusy);
  onDestroy(() => nodeUpdating.set(false));
  /** Also the red box's Update while this screen shows (App.svelte; ux's candidate walk, A). */
  export async function updateForNewChain() {
    if (chainBusy) return;
    chainBusy = true;
    chainUpdError = "";
    // The sync screen's own polling stops meanwhile: the update stops the node, which it would report as an exit.
    stopPolling();
    // v0.7.23 (ux's walk of v0.7.22): when the eCash node's update waits too, it goes first, since FreeBank's node can't
    // start on the old one. Its stages show in the set-up card, or on the start screen.
    own = await ownStack.status().catch(() => own);
    if (ecashDue(own)) {
      ecashUpdating.set(own.update);
      try {
        await updateEcash((p) => {
          if (p.running) ownProg = p;
        });
      } catch (e) {
        chainUpdError = String(e);
        chainBusy = false;
        ownProg = null;
        watchNode();
        return;
      } finally {
        ecashUpdating.set(null);
      }
      own = await ownStack.status().catch(() => own);
      ownProg = null;
      // The alerts still hold "Your eCash node has an update" from before: read them again, or the box shows it on
      // Home once setup is past, until the next minute's check.
      checkNodeAlerts();
    }
    try {
      await node.updateStart();
    } catch (e) {
      chainUpdError = String(e);
      chainBusy = false;
      watchNode();
      return;
    }
    const tick = async () => {
      try {
        chainUpd = await node.updateProgress();
      } catch {
        setTimeout(tick, 1500);
        return;
      }
      if (chainUpd.running) setTimeout(tick, 700);
      else if (chainUpd.error) {
        chainUpdError = chainUpd.error;
        chainBusy = false;
        watchNode();
      } else {
        chainUpd = null;
        startError = "";
        // The box keeps "Updating the FreeBank node…" until the update check has read the new release: until then it
        // still says the old one runs, and would offer the update just done (v0.7.24, a walk of v0.7.23). This read
        // takes the latest release as last fetched, so it answers at once, as the Node tab's does after its update.
        await checkForUpdate();
        chainBusy = false;
        // The footer's "… available" goes once the new node runs (v0.7.11, ux's FRICTION 44).
        checkForUpdate(true);
        // The update starts the new node itself when the old one ran or its chain refused it. Otherwise this screen
        // does: it's here to start it (v0.7.23; it only watched, ux's walk of v0.7.22). A running node is left as it is.
        startNode();
      }
    };
    setTimeout(tick, 700);
  }

  async function startNode() {
    startError = "";
    // The eCash node's refusal, from the red box's update, no longer stands once a start is tried again.
    if (ecashRefused(chainUpdError)) chainUpdError = "";
    startedHere = true;
    const said = setInterval(async () => {
      startWords = (await node.status().catch(() => null))?.activity ?? "";
    }, 2000);
    try {
      await node.start();
    } catch (e) {
      startError = String(e);
      // A start that fails has started nothing (it fails before the node's process is made, or making it fails), so
      // going back has nothing to stop: the link says "← Back", not "← Stop FreeBank and go back" (v0.7.24).
      startedHere = false;
    } finally {
      clearInterval(said);
      startWords = "";
    }
    watchNode();
  }

  function watchNode() {
    screen = "syncing";
    poll(async () => {
      try {
        prog = await node.progress();
      } catch (e) {
        startError = String(e);
        return;
      }
      if (prog.exited) {
        startError = prog.exited;
        stopPolling();
      } else if (prog.rpc.state === "up" && synced(prog) && !settingsOpen) {
        // Not while Settings is open: someone there may be about to obliterate.
        await finish();
      } else if (prog.rpc.state === "down" && !chainBusy && ecashRefused(startError, chainUpdError)) {
        // v0.7.23 (ux's walk of v0.7.22): the start waits for the eCash node's update, pressed here or in Settings ›
        // Network. Once that node is in place, FreeBank's starts.
        const p = await ownStack.progress().catch(() => null);
        ownProg = p?.running ? p : null;
        own = await ownStack.status().catch(() => own);
        if (ecashInPlace(own, p)) startNode();
      }
    }, 2000);
  }

  function synced(p: NodeProgress): boolean {
    const b = p.rpc.blocks ?? 0;
    return (p.peers ?? 0) > 0 && p.explorer_tip != null && b >= p.explorer_tip - 1;
  }

  async function startInstall() {
    if (problem) return;
    startError = "";
    cancelledNote = "";
    try {
      // The name the card showed ("Move to"), picked when it came up: the move goes there while it is free.
      await node.installStart(tag, datadir?.kind === "earlier" ? earlier === "fresh" : moveAside, datadir?.away ?? null);
    } catch (e) {
      startError = String(e);
      return;
    }
    install = null;
    cancelError = "";
    startedHere = true;
    screen = "installing";
    poll(async () => {
      install = await node.installProgress();
      if (install.error) {
        // A refused cancel promised it would be ready in a moment; the error says otherwise.
        cancelError = "";
        stopPolling();
      } else if (install.done) {
        watchNode();
      }
    }, 500);
  }

  async function cancelInstall() {
    cancelling = true;
    cancelError = "";
    try {
      await node.installCancel();
    } catch (e) {
      // Too late: it is past the download and finishes by itself.
      cancelError = String(e);
      return;
    } finally {
      cancelling = false;
    }
    stopPolling();
    install = null;
    await goOn(() => showInstall(false));
    cancelledNote = "Install cancelled. Nothing was installed.";
  }

  // Back from "Starting FreeBank": stop the node this screen started, then show the eCash node.
  async function stopAndGoBack() {
    stopping = true;
    backError = "";
    stopPolling();
    try {
      await node.stop();
    } catch (e) {
      backError = String(e);
      stopping = false;
      watchNode();
      return;
    }
    stopping = false;
    startedHere = false;
    await check(false);
  }

  function fmt(n: number | null | undefined): string {
    return n == null ? "…" : n.toLocaleString();
  }

  // Time left while catching up (lib/syncEta.ts).
  let syncSamples: SyncSample[] = [];
  $: if (view?.rpc.state === "up" && view.rpc.blocks != null) {
    syncSamples = addSample(syncSamples, { at: Date.now(), blocks: view.rpc.blocks });
  } else if (syncSamples.length) {
    syncSamples = [];
  }
  $: syncLeft = view?.rpc.state === "up" ? sayLeft(secondsLeft(syncSamples, view.explorer_tip)) : "";

  $: syncPct =
    view && view.rpc.blocks != null && view.explorer_tip
      ? Math.min(100, (view.rpc.blocks / view.explorer_tip) * 100)
      : 0;

  // Back from Settings: its changes (the data folder, the ports) may change what setup finds. A
  // download or a starting node carries on by itself.
  let wasOpen = false;
  $: settingsToggled(settingsOpen);
  function settingsToggled(open: boolean) {
    // When the eCash node's update was due (v0.7.23, ux's walk of v0.7.22), Settings › Network may have put it in place:
    // then setup carries on and starts FreeBank's node, as after the card's own Update. Still due, it stays here anyway.
    if (wasOpen && !open && !["installing", "syncing", "checking"].includes(screen)) check(ecashDue(own));
    wasOpen = open;
  }
  // The eCash node's update, or a snapshot's Continue, done in Settings › Network while Settings is open over the eCash
  // node screen: setup carries on at once, as after that screen's own Update, and FreeBank's node starts (v0.7.24, ux's
  // walk of v0.7.23, who waited 2 minutes for "Back to setup"). Only an installed FreeBank: an install waits for setup.
  // A refused start's screen starts it by itself (watchNode). Setup still waits for Back before it goes on to Home.
  function ecashUpdatedInSettings() {
    if (screen === "stack" && info?.installed) check();
  }
  // Stop them or Start them there: setup looks again at once (one look at a time), as Back would, without going on by
  // itself, so the list behind Settings says what runs now, and a FreeBank start that Stop them stopped doesn't wait on.
  function ecashChangedInSettings() {
    if (screen === "stack" || screen === "syncing") check(false);
  }

  onMount(() => {
    settingsOpen = false;
    check();
  });
</script>

<div class="setup">
  {#if settingsOpen}
    <button class="link-btn back-link" on:click={() => (settingsOpen = false)}>← Back to setup</button>
    <nav class="segments settings-index three" aria-label="Settings">
      {#each SETTINGS_PARTS as [p, label]}
        <button class:active={settingsPart === p} class:danger-text={p === "startover"} on:click={() => (settingsPart = p)}>{label}</button>
      {/each}
    </nav>
    {#if settingsPart === "about"}
      <AppUpdate /><HelpSettings />
    {:else}
      <NodeSettings
        part={settingsPart}
        onSetup
        on:removed
        on:obliterated
        on:stackRemoved={() => {
          settingsOpen = false;
          check();
        }}
        on:stackUpdated={ecashUpdatedInSettings}
        on:changed={ecashChangedInSettings}
      />
    {/if}

  {:else if screen === "checking"}
    <div class="hero">
      <div class="spinner big" aria-hidden="true"></div>
      {#if startWords}
        <h2>Starting FreeBank</h2>
        <p class="lede" data-testid="setup-start-words">{startWords}</p>
      {:else}
        <h2>Looking for {$network.l1}</h2>
        <p class="lede">Checking this computer for an eCash node and enforcer.</p>
      {/if}
    </div>

  {:else if screen === "unsupported"}
    <div class="hero">
      <h2>Not available on this computer yet</h2>
      <p class="lede">{info?.platform_error}</p>
    </div>

  {:else if screen === "stack"}
    {#if foundDue && own}
      <div class="hero left">
        <h2>Update needed</h2>
        <p class="lede" data-testid="found-stack-update"><EcashUpdateText {own} /></p>
      </div>
    {:else if stack?.found}
      <div class="hero left">
        <h2>eCash node</h2>
        <p class="lede">
          FreeBank will use this eCash node and its enforcer. To use different ones, change them under
          Advanced below.
        </p>
      </div>
    {:else}
      <div class="hero">
        <div class="mark" aria-hidden="true">☉</div>
        {#if $network.closed}
          <h2>FreeBank's {$network.name.toLowerCase()} has closed</h2>
          <p class="lede" data-testid="setup-network-closed">
            It closed on {$network.closed}: its seed node, houses and block makers are off, so it gets no new FreeBank
            blocks. Your {$network.name.toLowerCase()} wallet stays on this computer, with its words. FreeBank's test
            network is now <strong>easynet</strong>.
          </p>
        {:else if newcomer && $network.faucet}
          <h2>Welcome to FreeBank</h2>
          <p class="lede" data-testid="welcome-easynet">
            Try it on <strong>{$network.name}</strong>, a small public test network on eCash's rules. FreeBank sets it all
            up itself in a few minutes, and the {$network.name} faucet gives you test coins. They have no value.
          </p>
        {:else if newcomer}
          <h2>Welcome to FreeBank</h2>
          <p class="lede">
            {#if easynetOffered}Try it in a few minutes on <strong>easynet</strong>, a small test network FreeBank sets up
              for you, with free test coins, or run it{:else}Run it{/if} alongside your own <strong>{$network.l1} full
            node</strong> and its <strong>enforcer</strong>.
          </p>
        {:else}
          <h2>FreeBank needs {$network.l1}</h2>
          <p class="lede">
            FreeBank runs alongside {aOrAn($network.l1)} <strong>{$network.l1} full node</strong> and its <strong>enforcer</strong>.
            {#if ownStepsShow || ownRunning === "up"}
              <!-- Its steps, in the card below, say where it is; or both run, and nothing proves where the node is. -->
            {:else if ownRunning === "node"}
              Your eCash node is running on this computer, but its enforcer isn't.
            {:else if ownRunning === "both"}
              Both are running on this computer, but the eCash node hasn't caught up yet.
            {:else}
              This computer doesn't have them running yet.
            {/if}
          </p>
        {/if}
      </div>

      <div class="setup-cards">
      {#if $network.stack && !$network.closed}
        <div class="card steps" data-testid="own-stack">
          <h3>{ownUpdateWaits ? "Update needed" : ownSetUp ? "Your eCash node" : bigChain ? `Let FreeBank run an eCash node` : "Let FreeBank set it up"}</h3>
          {#if ownUpdateWaits}
            <!-- The update's own words below say what it does. -->
          {:else if ownSetUp}
            <!-- Its own paragraph below says how it is. -->
          {:else if bigChain}
            <p>
              FreeBank downloads an eCash node and its enforcer (about 105 MB), checks them against the hashes it
              knows, and runs them for you. The whole chain comes to about {own?.full_gb} GB.
            </p>
          {:else}
            <p>
              FreeBank downloads an eCash node and its enforcer (about 105 MB), checks them against the hashes it
              knows, and runs them for you. The chain is small: it syncs in a few minutes.
            </p>
          {/if}
          {#if own?.clashes?.length}
            <p class="hint">
              {#each own.clashes as c}Port {c.port} is in use by {c.name}. {/each}Your eCash node will use free ports
              instead, and leaves those programs alone.
            </p>
          {/if}
          {#if ownStepsShow && ownProg}
            <StackStages prog={ownProg} />
            {#if bigChain && ownProg.running}
              <div class="row-actions">
                <button class="secondary danger-text" on:click={removeOwn} disabled={removing} data-testid="own-stack-remove">
                  {removing ? "Stopping…" : "Stop and delete"}
                </button>
              </div>
              <p class="hint">Stop and delete stops it at once and deletes what it has written so far.</p>
            {/if}
          {:else if ownStarting && own}
            <StackStages prog={startSteps(own)} only={START_STEPS} testid="own-stack-starting" />
          {:else if own?.snapshot_pending}
            <p>
              Your eCash node hasn't loaded its snapshot yet. Continue carries on: a download goes on from
              where it stopped.
            </p>
            <div class="row-actions">
              <button on:click={() => installOwn(true)} disabled={checking} data-testid="own-stack-continue">Continue</button>
              <button class="secondary danger-text" on:click={removeOwn} disabled={removing || checking}>{removing ? "Stopping…" : "Stop and delete"}</button>
            </div>
          {:else if ownUpdateWaits && own}
            <!-- A newer release pinned (v0.6.7): this one doesn't start, so Update is the way on. Its old node still
                 running (left from before) doesn't change that: its enforcer is refused until the update. -->
            <p data-testid="own-stack-update"><EcashUpdateText {own} /></p>
            <div class="row-actions">
              <button on:click={() => installOwn(true)} disabled={checking} data-testid="own-stack-update-go">Update to {own.update}</button>
              <button class="secondary danger-text" on:click={removeOwn} disabled={removing || checking}>{removing ? "Stopping…" : "Stop and delete"}</button>
            </div>
          {:else if own?.installed}
            {#if own.stopped_low}<p class="soft-error">{own.stopped_low}</p>{/if}
            <p data-testid="own-stack-syncing">
              {#if own.node_up && !own.enforcer_up}
                <!-- Nothing promises its enforcer back: the watch starts it again once an hour at most, and only one the
                     app started. Start it does. -->
                Your eCash node is catching up: {blockOf(own.blocks, own.headers)}. Its enforcer isn't running.
              {:else if own.node_up}
                Your eCash node is catching up: {blockOf(own.blocks, own.headers)}.
                FreeBank goes on by itself once it is far enough.
              {:else}
                Your eCash node is stopped.
              {/if}
              {#if own.used != null}It takes {gigabytes(own.used)}{own.blocks_free != null ? `, with ${gigabytes(own.blocks_free)} free there` : ""}.{/if}
            </p>
            <div class="row-actions">
              {#if canStartThem(own)}<button on:click={startOwn} disabled={checking}>Start it</button>{/if}
              <button class="secondary danger-text" on:click={removeOwn} disabled={removing || checking}>{removing ? "Stopping…" : "Stop and delete"}</button>
            </div>
          {:else}
            {#if bigChain}
              <fieldset class="start-from" data-testid="own-start-from">
                <legend>Start from</legend>
                {#each available as o (o.id)}
                  <label><input type="radio" bind:group={startFrom} value={o.id} on:change={() => (startPicked = true)} /> <span>{snapshotWords(o)}</span></label>
                {/each}
                <label><input type="radio" bind:group={startFrom} value="full" on:change={() => (startPicked = true)} /> <span>A full sync from the start: days, with nothing to download first.</span></label>
              </fieldset>
              {#if !available.length}
                <p class="hint">No snapshot answered just now, so the eCash node syncs from the start. Check again later for a faster start.</p>
              {/if}
              <p class="hint">
                A snapshot gets the eCash node to the chain's tip in hours, not days: most of it is the download (about 9.5 GB). It
                then checks the older blocks behind it, so the disk fills either way: a snapshot saves time, not space.
              </p>
              <p class="disk" data-testid="own-disk">
                Its blocks go in <code>{blocksElsewhere ? blocksDir.trim() || "the folder below" : own?.blocks_at}</code>{diskFree != null ? `: ${gigabytes(diskFree)} free there` : ""}.
              </p>
              <label class="check">
                <input type="checkbox" bind:checked={blocksElsewhere} />
                Put the blocks on a disk of their own (a bigger one). FreeBank makes its own folder in the one you give,
                and Stop and delete removes only that. The rest, about 15 GB, stays with FreeBank.
              </label>
              {#if blocksElsewhere}
                <input
                  type="text"
                  bind:value={blocksDir}
                  on:change={checkBlocksDir}
                  on:blur={checkBlocksDir}
                  placeholder="/media/you/big-disk"
                  spellcheck="false"
                  data-testid="own-blocks-dir"
                />
                {#if blocksMissing}
                  <p class="soft-error">That folder isn't there. Give one that exists, as a full path: FreeBank makes its own folder inside it.</p>
                {/if}
              {/if}
              {#if diskShort}
                <p class="hint warn" data-testid="own-disk-short">
                  That disk has {gigabytes(diskFree)} free; the whole chain needs about {own?.full_gb} GB. FreeBank stops the
                  node when under 20 GB is left, and you can stop and delete it at any point.
                </p>
              {:else}
                <p class="hint">You can stop and delete it at any point, and FreeBank stops the eCash node itself if under 20 GB is left.</p>
              {/if}
            {/if}
            <div class="row-actions">
              <button on:click={() => installOwn()} disabled={checking || (blocksElsewhere && !blocksDir.trim())} data-testid="own-stack-install">Install the eCash node</button>
            </div>
          {/if}
          {#if ownProg?.error}<p class="soft-error">{stopLine(ownProg.error, ownStartIt)}</p>{/if}
          {#if ownError}<p class="soft-error" data-testid="own-error">{ownError}</p>{/if}
        </div>
      {/if}
      <!-- Last, after the other networks' card (v0.6.2): few newcomers have one. -->
      {#if !$network.closed}
      <div class="card steps" data-testid="remote-stack" style:order={1}>
        <h3>Or use another computer's</h3>
        <p>
          If a computer near you runs an eCash node and enforcer for {$network.name} ({$network.id === "beta" ? "in BitWindow, or set up by hand" : "set up by hand"}),
          FreeBank can use them. Nothing is downloaded here, and FreeBank deletes nothing on that computer.
        </p>
        <div class="row-inline">
          <input
            type="text"
            bind:value={remoteHost}
            placeholder="IP address or Tailscale name"
            spellcheck="false"
            data-testid="remote-host"
            on:keydown={(e) => e.key === "Enter" && findRemote()}
          />
          <button class="secondary" on:click={findRemote} disabled={finding || !remoteHost.trim()} data-testid="remote-find">{finding ? "Looking…" : "Find it"}</button>
        </div>
        {#if remote}
          {#if remote.rest && remote.enforcer && remote.on_network}
            <p class="hint" data-testid="remote-found">
              Found its eCash node at <code>{remote.rest}</code>{remote.l1_blocks != null ? ` (block ${remote.l1_blocks.toLocaleString()})` : ""}
              and its enforcer at <code>{remote.enforcer}</code>.
            </p>
            {#if remote.tailscale}
              <p class="hint">Over Tailscale: the link is encrypted.</p>
            {:else}
              <p class="hint warn">
                This computer doesn't reach {remote.address} over Tailscale, so what FreeBank and that computer say to
                each other crosses your network unencrypted, including the eCash login if you give FreeBank one.
              </p>
            {/if}
            <div class="row-actions">
              <button on:click={useRemote} disabled={checking || !!ownProg?.running} data-testid="remote-use">Use them</button>
            </div>
            {#if ownProg?.running}
              <p class="hint">FreeBank is installing its own eCash node above: stop and delete it, or let it finish, first.</p>
            {/if}
          {:else}
            <p class="soft-error" data-testid="remote-missing">{remote.detail}</p>
            {#if remote.address && !(remote.rest && remote.enforcer)}
              <p class="hint">
                For FreeBank to reach them, that computer's eCash node needs <code>rest=1</code>, <code>rpcbind=</code> its
                own address and <code>rpcallowip=</code> this computer's; its enforcer needs <code>--serve-grpc-addr=</code>
                its address and port {remote.enforcer_port}. FreeBank tried {remote.tried.join(", ")}.
              </p>
            {/if}
          {/if}
        {/if}
        <p class="hint">
          FreeBank's eCash wallet logs in to that node with a login you type under Settings, eCash. It then adds two
          watch-only wallets of its own there (the eCash node looks through {$network.l1}'s blocks once to fill them) and sends your
          payments through it. It never opens that node's other wallets.
        </p>
      </div>
      {/if}
      {#if easynetOffered}
        <!-- A newcomer's first card (v0.6.2: it took the demo's place). -->
        <div class="card steps" data-testid="try-easynet" style:order={newcomer ? -1 : 0}>
          <h3>{$network.closed ? "Use easynet" : newcomer ? "Just trying it? Use easynet" : "Or try easynet"}</h3>
          <p>
            easynet is a small test network on eCash's rules, with no value. FreeBank installs its eCash node and enforcer
            itself, and it syncs in a few minutes, with no BitWindow. Its faucet gives you test coins.
          </p>
          <div class="row-actions">
            <button class:secondary={!newcomer && !$network.closed} on:click={() => switchNetwork("easynet").catch((e) => (startError = String(e)))} disabled={checking}>
              Switch to easynet
            </button>
          </div>
          <p class="hint">FreeBank restarts on easynet. Your beta wallet stays on this computer.</p>
        </div>
      {/if}
      {#if $network.id === "beta" && !$network.closed}
      <div class="card steps">
        <h3>{newcomer ? "With your own eCash node" : "The easiest way"}</h3>
        <ol>
          <li>Install <strong>BitWindow</strong>.</li>
          <li>Choose full-node mode on <strong>eCash beta</strong> and let it sync.</li>
          <li>Come back here and press <em>Check again</em>.</li>
        </ol>
        <div class="row-actions">
          <button class:secondary={newcomer} on:click={() => openUrl(BITWINDOW_URL)}>Get BitWindow</button>
          <button class="secondary" on:click={() => check()} disabled={checking}>
            {checking ? "Checking…" : "Check again"}
          </button>
        </div>
      </div>
      {/if}
      </div>
    {/if}

    {#if foundDue && own && ownStepsShow && ownProg}
      <!-- The eCash node's update, step by step, in place of the checklist, whose dots would stay green while it
           stops the old node and enforcer (v0.7.25). -->
      <StackStages prog={ownProg} testid="found-stack-stages" />
    {:else if stack && !listOld && (stack.found || (!ownStepsShow && !ownStarting))}
      <!-- Not while the eCash node's steps show in the set-up card (shown while it isn't found), an install's or Start
           it's: they say where it is, and this list's "not found" from before would be false once it runs. -->
      {#if advEdited}
        <p class="hint">This list checks the saved addresses. To use the ones typed under Advanced, test them there, then
          press <em>Use these addresses</em>.</p>
      {/if}
      <div class="checklist">
        <div class="check-item" class:ok={stack.rest_ok && stack.on_beta}>
          <span class="dot"></span>
          eCash node at <code>{info?.settings.rest}</code>
          <span class="check-state">{stack.rest_ok ? (stack.on_beta ? `on ${$network.l1}` : `not on ${$network.l1}`) : "not found"}</span>
        </div>
        <div class="check-item" class:ok={stack.enforcer_ok}>
          <span class="dot"></span>
          Enforcer at <code>{info?.settings.enforcer}</code>
          <span class="check-state">{stack.enforcer_ok ? "found" : "not found"}</span>
        </div>
      </div>
    {/if}
    {#if foundDue && own}
      <!-- Continue would only be refused: the Update is the way on, then setup carries on (watchOwn). -->
      {#if !ownStepsShow}
        <div class="row-actions">
          <button on:click={() => installOwn(true)} disabled={checking} data-testid="found-stack-update-go">Update to {own.update}</button>
        </div>
      {/if}
      {#if ownProg?.error}<p class="soft-error">{ownProg.error}</p>{/if}
      {#if ownError}<p class="soft-error">{ownError}</p>{/if}
    {:else if stack?.found}
      <div class="row-actions">
        <button on:click={() => goOn(proceed)} disabled={checking}>
          {checking ? "One moment…" : "Continue"}
        </button>
      </div>
    {/if}
    {#if startError}<p class="soft-error">{startError}</p>{/if}

    {#if info}
      <AdvancedSettings
        settings={info.settings}
        defaults={info.defaults}
        bind:open={advOpen}
        on:saved={() => check()}
        on:recheck={() => check(false)}
        on:edited={(e) => (advEdited = e.detail)}
      />
    {/if}

  {:else if screen === "locked"}
    <div class="hero">
      <h2>A FreeBank node is already running</h2>
      <p class="lede">{lockedMessage}</p>
      <p class="lede">Point FreeBank at that node's data folder under Advanced, or stop that node and check again.</p>
    </div>
    <div class="row-actions">
      <button class="secondary" on:click={() => check()} disabled={checking}>Check again</button>
    </div>
    {#if info}
      <AdvancedSettings settings={info.settings} defaults={info.defaults} open on:saved={() => check()} />
    {/if}

  {:else if screen === "install"}
    <button class="link-btn back-link" on:click={() => (screen = "stack")}>← Back</button>
    <div class="hero left">
      <h2>Set up FreeBank</h2>
      <p class="lede">FreeBank found an eCash node and its enforcer. It can now install the FreeBank node alongside them.</p>
    </div>

    <div class="checklist">
      <div class="check-item ok">
        <span class="dot"></span>
        eCash node <code>{info?.settings.rest}</code>
        <span class="check-state">block {fmt(stack?.l1_blocks)}</span>
      </div>
      <div class="check-item ok">
        <span class="dot"></span>
        Enforcer <code>{info?.settings.enforcer}</code>
        <span class="check-state">found</span>
      </div>
    </div>

    <div class="card">
      {#if info?.unverified}
        <p class="hint unchecked-note">
          FreeBank {info.unverified} is on this computer, but an earlier version of the app installed it without checking its
          signature, so it won't be started. Installing downloads the newest release and checks it. Your data folder and
          wallet stay as they are.
        </p>
      {/if}
      {#if datadir && datadir.kind === "earlier"}
        <div class="aside-box" role="radiogroup" aria-label="An earlier FreeBank folder">
          <div>
            {datadir.message} {earlierFacts(datadir)}
            <span class="path"><PathText path={info?.settings.datadir ?? ""} /></span>
            <label class="earlier-choice">
              <input type="radio" name="earlier" checked={earlier === "use"} on:change={() => chooseEarlier("use")} />
              <span><strong>Use it</strong>: carry on from where it was{datadir.has_wallet ? ", with its wallet" : ""}.</span>
            </label>
            <label class="earlier-choice">
              <input type="radio" name="earlier" checked={earlier === "fresh"} on:change={() => chooseEarlier("fresh")} />
              <span>
                <strong>Start fresh</strong>: move it aside and sync from the start. Nothing is deleted.
                <span class="path">Move to <PathText path={datadir.away ?? ""} /></span>
              </span>
            </label>
          </div>
        </div>
      {/if}
      <label class="field">
        <span class="field-label">Name on your blocks</span>
        <div class="input-with-btn">
          <input type="text" bind:value={tag} maxlength="64" spellcheck="false" autocomplete="off" />
          <button class="ghost" type="button" title="Suggest another name" on:click={() => (tag = randomTag())}>↻</button>
        </div>
      </label>
      {#if problem}
        <p class="field-problem">{problem}</p>
      {:else}
        <p class="hint">When your FreeBank node wins a block (it can bid for them later, eCash › Bidding), the explorer shows this name on it. Any name you like, up to 64 characters.</p>
      {/if}

      {#if datadir && datadir.kind === "other"}
        <label class="aside-box">
          <input type="checkbox" bind:checked={moveAside} />
          <span>
            {datadir.message}{datadir.has_wallet ? " (It includes a wallet.dat.)" : ""}
            <span class="path">Move to <PathText path={datadir.away ?? ""} /></span>
          </span>
        </label>
      {:else if datadir && datadir.message && datadir.kind !== "earlier" && datadir.kind !== "node"}
        <!-- Another node's chain data: its words are said by the disabled button instead (installBlocked). -->
        <p class="hint">{datadir.message}</p>
      {/if}

      <button class="wide" on:click={firstClick(startInstall)} disabled={!!installBlocked}>
        Install FreeBank
      </button>
      {#if installBlocked}<p class="blocked-why">{installBlocked}</p>{/if}
      {#if cancelledNote}<p class="cancelled-note">{cancelledNote}</p>{/if}
      <p class="fine">
        Downloads the newest FreeBank release from GitHub and checks it was signed with the FreeBank release key and
        matches its checksums.
      </p>
    </div>
    {#if startError}<p class="soft-error">{startError}</p>{/if}

    {#if info}
      <AdvancedSettings settings={info.settings} defaults={info.defaults} on:saved={() => check()} />
    {/if}

  {:else if screen === "installing"}
    <div class="hero left">
      <h2>Installing FreeBank{install?.tag ? ` ${install.tag}` : ""}</h2>
      <p class="lede">Name on your blocks: <strong>{tag}</strong>. You can change it on the Node tab.</p>
    </div>
    <div class="card">
      <ul class="stages">
        {#each stages as [id, label], i}
          {@const state = install?.error && i === stageIndex ? "failed" : i < stageIndex || install?.done ? "done" : i === stageIndex ? "active" : "todo"}
          <li class="stage {state}">
            <span class="stage-icon">
              {#if state === "done"}✓{:else if state === "failed"}!{:else if state === "active"}<span class="spinner"></span>{/if}
            </span>
            <span class="stage-text">
              {#if id === "download" && canCancel}
                <span class="stage-line">
                  {label}
                  {#if state === "active" && install}
                    <span class="stage-note">{megabytes(install.bytes, install.total)}</span>
                  {/if}
                </span>
                <span class="bar">
                  <!-- A new bar once the size is known, so it doesn't slide back from full (v0.2.6). -->
                  {#key !!install?.total}
                    <span class="bar-fill" class:indeterminate={state === "active" && !install?.total} style="width:{state === 'active' && !install?.total ? 100 : downloadPct}%"></span>
                  {/key}
                </span>
              {:else}
                {label}
              {/if}
              {#if (state === "active" || state === "done") && install?.note && i === stageIndex && id !== "download"}
                <span class="stage-note">{install.note}</span>
              {/if}
              {#if id === "aside" && state === "done" && install?.moved_to}
                <!-- Where it really went: the card's "Move to" name, or a fresh one if that was taken by then. -->
                <span class="stage-note">Moved to <PathText path={install.moved_to} /></span>
              {/if}
            </span>
          </li>
        {/each}
      </ul>
    </div>
    {#if install?.error}
      <p class="soft-error">{install.error}</p>
      <div class="row-actions">
        <button on:click={startInstall}>Try again</button>
        <button class="secondary" on:click={() => goOn(() => showInstall(false))}>Back</button>
      </div>
    {:else if canCancel}
      <div class="row-actions">
        <button class="secondary" on:click={firstClick(cancelInstall)} disabled={cancelling}>
          {cancelling ? "Cancelling…" : "Cancel"}
        </button>
      </div>
    {/if}
    {#if cancelError}<p class="soft-error">{cancelError}</p>{/if}

  {:else if screen === "syncing"}
    {#if startedHere || startError}
      <button class="link-btn back-link" on:click={stopAndGoBack} disabled={stopping}>
        {stopping ? "Stopping FreeBank…" : view?.exited || !startedHere ? "← Back" : "← Stop FreeBank and go back"}
      </button>
    {/if}
    {#if backError}<p class="soft-error">{backError}</p>{/if}
    <div class="hero left">
      <h2>{boxed || ecashWaits ? "Update needed" : view?.rpc.state === "up" ? "Catching up" : "Starting FreeBank"}</h2>
      <p class="lede" data-testid={ecashWaits ? "start-ecash-update" : undefined}>
        {#if boxed}
          Your FreeBank node can't follow {$network.name}'s new chain. Update it with the button in the red box above.
        {:else if ecashWaits}
          {#if own?.update}<EcashUpdateText {own} />{/if}
        {:else if view?.rpc.state === "up"}
          Your FreeBank node is fetching FreeBank blocks from its peers.
        {:else}
          FreeBank checks the eCash chain before it starts. This can take a few minutes.
        {/if}
      </p>
    </div>

    {#if ecashWaits}
      {#if ownProg?.running}
        <p class="hint" data-testid="start-ecash-progress">{stackStepWords(ownProg)}</p>
      {:else if own?.update}
        <div class="row-actions">
          <button on:click={() => installOwn(true)} disabled={checking} data-testid="own-stack-update-go">Update to {own.update}</button>
        </div>
      {/if}
      {#if ownError}<p class="soft-error">{ownError}</p>{/if}
    {:else if !boxed}
    <div class="card">
      <div class="big-stat">
        <div>
          <div class="stat-cap">FreeBank block</div>
          <div class="stat-num">{view?.rpc.state === "up" ? fmt(view.rpc.blocks) : "—"}</div>
        </div>
        <div class="stat-right">
          <div class="stat-cap">{$network.explorer ? "Explorer tip" : "Network tip"}</div>
          <div class="stat-num dim">{fmt(view?.explorer_tip)}</div>
        </div>
      </div>
      <span class="bar"><span class="bar-fill" class:indeterminate={view?.rpc.state !== "up"} style="width:{view?.rpc.state === 'up' ? syncPct : 100}%"></span></span>
      <div class="sync-meta">
        <span>{view?.rpc.state === "up" ? `${view.peers ?? 0} peer${view.peers === 1 ? "" : "s"}` : prog?.waiting ? "Waiting for the eCash node" : "Warming up"}</span>
        {#if syncLeft}<span data-testid="sync-left">{syncLeft}</span>{/if}
        {#if view?.rpc.state === "warming" && view.rpc.message}<span>{view.rpc.message}</span>{/if}
      </div>
      {#if prog?.waiting && view?.rpc.state !== "up"}<p class="hint" data-testid="start-waiting">{prog.waiting}</p>{/if}
      {#if view?.reindexing}
        <p class="hint">Your FreeBank node is rebuilding its data from the blocks it already has. That takes a few minutes; your wallet stays as it is.</p>
      {/if}
      {#if view?.log_line && view.rpc.state !== "up" && view.log_line !== view.rpc.message && friendlyLog(view.log_line)}
        <p class="log-line">{friendlyLog(view.log_line)}</p>
      {/if}
      {#if view?.rpc.state === "up"}
        <button class="wide secondary" on:click={finish} disabled={finishing}>{finishing ? "Opening FreeBank…" : "Continue while it syncs"}</button>
      {/if}
    </div>
    {/if}
    <!-- The red box's Update, pressed while the node was still running on the old chain: its progress shows here. -->
    {#if (!newChain || boxed) && (chainBusy || shownError(chainUpdError))}
      <p class={shownError(chainUpdError) ? "soft-error" : "hint"} data-testid="box-update-progress">
        {shownError(chainUpdError) || ($ecashUpdating ? `Updating the eCash node to ${$ecashUpdating}…` : `Updating the FreeBank node${$update?.latest ? ` to ${$update.latest}` : ""}…`)}
      </p>
      <!-- The eCash node's step shows in the red box above (v0.7.24), on this screen and the eCash node screen alike. -->
    {/if}

    {#if startError && startShows === "starting"}
      <p class="soft-error">{startError}</p>
      {#if newChain}
        <div class="row-actions">
          <button on:click={updateForNewChain} disabled={chainBusy} data-testid="new-chain-update">
            {chainBusy ? ($ecashUpdating ? "Updating the eCash node…" : "Updating the FreeBank node…") : `Update the FreeBank node to ${$update?.latest ?? "the new release"}`}
          </button>
        </div>
        <p class="fine">
          Downloads it from GitHub, checks it was signed with the FreeBank release key and matches its checksums, then
          starts it.
        </p>
        {#if shownError(chainUpdError)}<p class="soft-error">{shownError(chainUpdError)}</p>{/if}
      {:else}
        <div class="row-actions">
          <button on:click={startNode}>Start again</button>
        </div>
      {/if}
      {#if info}
        <AdvancedSettings settings={info.settings} defaults={info.defaults} on:saved={() => check()} />
      {/if}
    {/if}
  {/if}
</div>

<style>
  /* Setup's Settings: three parts, one row. */
  nav.settings-index.three {
    grid-template-columns: repeat(3, 1fr);
  }

  /* v0.5.1: beta's own node and another computer's. */
  .start-from {
    border: 0;
    margin: 0.5rem 0 0;
    padding: 0;
  }
  .start-from legend {
    font-weight: 600;
    margin-bottom: 0.25rem;
  }
  .start-from label,
  label.check {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    margin-top: 8px;
    cursor: pointer;
    font-size: 14px;
    color: var(--text-secondary);
  }
  .start-from legend,
  p.disk {
    font-size: 14px;
  }
  p.disk {
    color: var(--text-secondary);
  }
  .start-from label:has(input:checked) {
    color: var(--text-color);
  }
  .start-from input,
  label.check input {
    margin-top: 3px;
    accent-color: var(--accent-color);
    flex: none;
  }
  p.disk {
    margin: 0.75rem 0 0;
    overflow-wrap: anywhere;
  }
  .row-inline {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .row-inline input {
    flex: 1 1 12rem;
    min-width: 0;
  }
  .hint.warn {
    color: var(--warn-color, #b7791f);
  }
  .earlier-choice {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    margin-top: 10px;
    color: var(--text-color);
    cursor: pointer;
  }
  .earlier-choice input {
    margin-top: 3px;
    accent-color: var(--accent-color);
  }
  .unchecked-note {
    margin-bottom: 16px;
  }
  .setup-cards {
    display: flex;
    flex-direction: column;
    gap: 14px; /* as .setup's own */
  }
</style>
