<script lang="ts">
  // Update alerts (v0.7.6, lib/alerts.ts): a node the app uses has a warning, or has stopped adding blocks. On every
  // screen while it holds, with what to do; no dismiss, since a node left behind by a fork stays behind.
  // v0.7.11 (ux's FRICTION 41-43): a FreeBank node the network's chain left behind (the update check's `needs`) gets
  // the box at once, headed so, with the Update button in it; its quiet or stalled alert then says nothing more.
  import { createEventDispatcher } from "svelte";
  import { NEW_CHAIN_NOTE_MINUTES, networkPaused, networkTip, nodeAlerts, type NodeAlert } from "../lib/alerts";
  import { appUpdate } from "../lib/appUpdate";
  import { network, stack } from "../lib/network";
  import { checkForUpdate, nodeUpdating, openUrl, quietFor, update, when } from "../lib/node";
  import { ecashDue, ecashProgress, ecashUpdating, stackStepWords } from "../lib/ecashFirst";

  /** On the setup screen, whose own card offers the eCash node's update with its button (v0.7.19). */
  export let onSetup = false;

  const dispatch = createEventDispatcher<{ open: "node" | "node-update" | "about" | "network" }>();
  const RELEASES = "https://github.com/mbdrivechains/freebank-app/releases";

  function whose(a: NodeAlert): string {
    return a.node === "freebank" ? "Your FreeBank node" : "Your eCash node";
  }
  function title(a: NodeAlert): string {
    if (a.kind === "l1-wait") return "Your FreeBank node is waiting for your eCash node";
    if (a.kind === "lonely") return `${whose(a)} has no connection to the network`;
    if (a.kind === "node-update") return "Your eCash node has an update";
    if (a.kind === "attest-stuck") return `Automatic attests have been waiting for ${stuckFor(a)} minutes`;
    if (a.kind === "quiet") return `${whose(a)} has had no new block for ${quietFor(a.hours ?? 2)}`;
    return a.kind === "stalled" ? `${whose(a)} has stopped adding blocks` : `${whose(a)} has a warning`;
  }
  /** "attest-stuck": whole minutes the round has been under way, at least 5 (its threshold). */
  function stuckFor(a: NodeAlert): number {
    return Math.max(5, Math.floor(a.minutes ?? 5));
  }
  function peers(n: number): string {
    return `${n} peer${n === 1 ? "" : "s"}`;
  }

  // v0.7.10: read the update offer again when an alert first shows, so the box never says "No update is offered yet"
  // from a stale read (the screens' own check can skip while the window is hidden).
  let shown = false;
  $: if ($nodeAlerts.length && !shown) {
    shown = true;
    checkForUpdate();
  } else if (!$nodeAlerts.length) {
    shown = false;
  }

  /** No new block anywhere: FreeBank's explorer for this test network has had none for two hours either (v0.7.13, ux's
   *  FRICTION 89), so the box doesn't send the user to check their Wi-Fi or look for an update. */
  $: paused = networkPaused($networkTip);

  /** The FreeBank node is on a release the network's chain no longer runs on (easynet's new chains). */
  $: behind = !!$update?.needs;
  /** v0.7.23 (ux's walk of v0.7.22): the eCash node the app uses has a newer release waiting too, so the Update does
   *  both, the eCash node first (lib/ecashFirst.ts). Read when the box first shows and with each alerts' check. */
  let ecashTag: string | null = null;
  $: readEcash(behind, $nodeAlerts);
  async function readEcash(b: boolean, _alerts: NodeAlert[]) {
    if (!b || !$network.stack) {
      ecashTag = null;
      return;
    }
    const own = await stack.status().catch(() => null);
    ecashTag = ecashDue(own) ? own.update : null;
  }
  $: both = behind && !!ecashTag;
  /** While the eCash node's update runs as the first of both: the step it's on, and the block count while it catches up
   *  (v0.7.24, ux's walk of v0.7.23: the set-up card that lists the steps can be below the fold). */
  $: ecashStep = $ecashUpdating ? stackStepWords($ecashProgress) : "";
  // Its own quiet or stalled alert would only repeat the left-behind words (and "no peers to hear of newer ones").
  // On the setup screen its card offers the eCash node's update itself, and with both due the box's Update does it.
  $: shownAlerts = (behind
    ? $nodeAlerts.filter((a) => !(a.node === "freebank" && (a.kind === "quiet" || a.kind === "stalled")))
    : $nodeAlerts
  ).filter((a) => !((onSetup || both) && a.kind === "node-update"));
  /** FreeBank waits for the eCash node, and nothing else is wrong: no update to point at. */
  $: waitingOnly = !behind && shownAlerts.some((a) => a.kind === "l1-wait") && shownAlerts.every((a) => a.kind === "l1-wait" || (a.node === "ecash" && a.kind !== "warning"));
  /** Only nodes with no peers (ux's FRICTION 106): the way on is this computer's connection, not an update. */
  $: lonelyOnly = !behind && shownAlerts.length > 0 && shownAlerts.every((a) => a.kind === "lonely" || a.kind === "node-update");
  /** Only automatic attests whose round hasn't finished (v0.7.30): nothing to update. */
  $: attestOnly = !behind && shownAlerts.length > 0 && shownAlerts.every((a) => a.kind === "attest-stuck");
  /** Only the eCash node's update (v0.7.19): its own button is the way on. */
  $: nodeUpdateOnly = !behind && shownAlerts.length > 0 && shownAlerts.every((a) => a.kind === "node-update");
</script>

{#if behind || shownAlerts.length}
  <div class="card node-alerts" role="alert" data-testid="node-alerts">
    {#if behind}
      <p class="alert-title"><strong>FreeBank on {$network.name} moved to a new chain</strong></p>
      <p data-testid="node-left-behind">
        The new chain needs FreeBank {$update?.needs} or newer. Your FreeBank node runs {$update?.installed}, so it stays on the old
        chain, where no new blocks come. Updating moves it to the new chain. Your wallets keep their keys and
        addresses, but coins and payments on the old chain don't carry over.
      </p>
      {#if both}
        <p data-testid="node-left-behind-ecash">
          Your eCash node needs an update too: FreeBank has a newer one, {ecashTag}. The button updates the eCash node
          first, then the FreeBank node.
        </p>
      {/if}
      {#if $update?.available}
        <p><button on:click={() => dispatch("open", "node-update")} disabled={$nodeUpdating || !!$ecashUpdating} data-testid="node-left-behind-update">{$ecashUpdating ? "Updating the eCash node…" : $nodeUpdating ? "Updating the FreeBank node…" : both ? "Update both nodes" : `Update the FreeBank node to ${$update.latest}`}</button></p>
      {/if}
      {#if ecashStep}<p class="hint" data-testid="node-left-behind-step">{ecashStep}</p>{/if}
    {/if}
    {#each shownAlerts as a}
      <p class="alert-title"><strong>{title(a)}</strong></p>
      {#if a.kind === "quiet"}
        <p data-testid="node-quiet">
          Its newest block, {(a.blocks ?? 0).toLocaleString()}, is from {a.tip_time ? when(a.tip_time) : "hours ago"}.
          {#if paused && $networkTip}
            <span data-testid="node-network-paused">{$network.name} seems to have stopped: FreeBank's explorer has had no new
            block since {when($networkTip.time)} either. There's nothing to do on your side; FreeBank carries on when it
            restarts.</span>
            {#if $network.new_chains}<span data-testid="node-new-chain-note">If {$network.name} starts a new chain, its update shows here.</span>{/if}
          {:else if !a.peers}
            It has no peers to hear of newer ones from: check that this computer is online. If it is, the network may
            have moved on to a release it isn't running.
          {:else}
            It has {peers(a.peers)}, and none has a newer block: the network may have paused.
          {/if}
        </p>
      {:else if a.kind === "l1-wait"}
        <p data-testid="node-l1-wait">
          Its next block needs an eCash block your eCash node doesn't have yet, so it stays at block
          {(a.blocks ?? 0).toLocaleString()} for now. It carries on by itself once your eCash node has caught up: there's
          nothing to restart.
        </p>
      {:else if a.kind === "lonely"}
        <p data-testid="node-lonely">
          {#if a.node === "ecash"}
            It has had no peers for {a.minutes ?? 10} minutes, so it can't hear of new eCash blocks, and your FreeBank
            node, which follows it, hears of no new FreeBank blocks either. A payment to you can show as received, but
            not as paid, until it's back. Check that this computer is online. It reconnects by itself, and your FreeBank
            node catches up by the network's next FreeBank block.
          {:else}
            It has had no peers for {a.minutes ?? 10} minutes, so it can't hear of new FreeBank blocks or payments.
            {#if paused && $networkTip}
              <!-- v0.7.33 (ux's 128 (3)): after a test network's cut its FreeBank nodes stop; the explorer says so. -->
              <span data-testid="node-network-paused">{$network.name} seems to have stopped: FreeBank's explorer has had no
              new block since {when($networkTip.time)} either. There's nothing to do on your side.</span>
            {:else}
              A payment to you shows once it's back. Check that this computer is online. It reconnects by itself and
              catches up.
            {/if}
            {#if $network.new_chains && (paused || (a.minutes ?? 0) >= NEW_CHAIN_NOTE_MINUTES)}
              <span data-testid="node-new-chain-note">If {$network.name} starts a new chain, its update shows here.</span>
            {/if}
          {/if}
        </p>
      {:else if a.kind === "node-update"}
        <p data-testid="node-ecash-update">
          FreeBank comes with a newer eCash node, {a.text}, than the one this computer runs. Until it's in place, your
          eCash node can stop following {$network.l1} when the network's rules change, and your FreeBank node with it.
        </p>
        <p><button on:click={() => dispatch("open", "network")} data-testid="node-ecash-update-open">Update it in Settings › Network</button></p>
      {:else if a.kind === "attest-stuck"}
        <p data-testid="node-attest-stuck">
          FreeBank's last round of automatic attests started {stuckFor(a)} minutes ago and hasn't finished, so your houses
          haven't attested since. A house that hasn't attested for about 12 hours can't settle or exchange notes at par,
          and a suspended one that goes about a month without attesting fails. If this stays, restart FreeBank, then use
          Attest now on Home.
        </p>
      {:else if a.kind === "stalled"}
        <p>
          It has block {(a.blocks ?? 0).toLocaleString()} and knows of blocks up to {(a.headers ?? 0).toLocaleString()},
          and it hasn't moved on for 30 minutes. A node that rejects the blocks the rest of the network accepts stops like
          this; it may need an update.
        </p>
      {:else}
        <p class="said">“{a.text}”</p>
      {/if}
    {/each}
    {#if behind && $update?.available}
      <!-- The button above is the way on. -->
    {:else if waitingOnly}
      <!-- Nothing to update: the eCash node catching up is the way on (its own alert, if any, says how it's doing). -->
    {:else if nodeUpdateOnly}
      <!-- The eCash node's own button is the way on. -->
    {:else if lonelyOnly}
      <!-- Nothing to update: a connection is the way on (and the eCash node's update has its own button). -->
    {:else if attestOnly}
      <!-- Nothing to update: the round finishing, or a restart, is the way on. -->
    {:else if $update?.available}
      <p>
        A newer FreeBank node is ready ({$update.latest}).
        <button class="link" on:click={() => dispatch("open", "node")}>Update the FreeBank node on the Node tab</button>
      </p>
    {:else if $appUpdate?.available}
      <p>
        FreeBank {$appUpdate.latest} is out, and you have {$appUpdate.current}.
        <button class="link" on:click={() => dispatch("open", "about")}>Update it in Settings › About</button>
      </p>
    {:else if !paused}
      <p class="muted">
        No update is offered yet. When one is needed, the app offers it here, or it comes as a new FreeBank app, which
        updates the nodes it installs:
        <button class="link" on:click={() => openUrl(RELEASES)}>FreeBank's releases</button>. A node you run yourself
        updates from its own releases.
      </p>
    {/if}
  </div>
{/if}

<style>
  .node-alerts {
    border-color: var(--error-color);
  }
  .node-alerts p {
    margin: 0 0 8px;
  }
  .node-alerts p:last-child {
    margin-bottom: 0;
  }
  .alert-title {
    color: var(--error-color);
  }
  .said {
    overflow-wrap: anywhere;
  }
  .link {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-color);
    text-decoration: underline;
    cursor: pointer;
    font: inherit;
  }
</style>
