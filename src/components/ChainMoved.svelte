<script lang="ts">
  // On Home, above the balance, after the node moved to a new chain (v0.7.11, ux's FRICTION 40): the balance reads 0.00
  // and the list is empty, so say why, with what stayed behind, until OK (or two weeks). lib/moved.ts has the rules.
  import { createEventDispatcher, onDestroy, onMount } from "svelte";
  import { fmtEcx } from "../lib/amount";
  import { BASE_TICKER } from "../lib/brand";
  import { dismissMoved, movedCard, movedDay, movedDismissed, movedWords, seenBalance, type MovedCard } from "../lib/moved";
  import { network } from "../lib/network";
  import { node, update } from "../lib/node";

  const dispatch = createEventDispatcher<{ receive: void }>();
  let card: MovedCard | null = null;
  /** The wallet's balance now: once it has coins on the new chain, the card has done its job. */
  export let balance = 0;

  async function look() {
    const at = await node.moved().catch(() => null);
    const net = $network.id;
    card = movedCard(at, Math.floor(Date.now() / 1000), movedDismissed(net), seenBalance(net));
  }
  // A move happens at a node start (the update, or a launch after the network moved), so look again now and then.
  onMount(look);
  const timer = setInterval(() => {
    if (!document.hidden) look();
  }, 30_000);
  onDestroy(() => clearInterval(timer));

  function ok() {
    if (card) dismissMoved($network.id, card.at);
    card = null;
  }

  /** "0.97 sECX": rounded to two decimals (ux's 48); below 0.01, as many as it takes. */
  function amount(sats: number): string {
    if (sats < 1_000_000) return `${fmtEcx(sats).replace(/0+$/, "")} ${BASE_TICKER}`;
    const cents = Math.round(sats / 1_000_000) * 1_000_000;
    return `${fmtEcx(cents).replace(/(\.\d\d)0+$/, "$1")} ${BASE_TICKER}`;
  }
</script>

<!-- Not while the node is left on an old chain (the red box says so) or once there are coins again. -->
{#if card && !$update?.needs && !(balance > 0)}
  <div class="cm" data-testid="chain-moved">
    <strong>FreeBank on {$network.name} has a new chain</strong>
    <span>{movedWords($network.name, movedDay(card.at), card.sats ? amount(card.sats) : null, $network.faucet)}</span>
    <div class="cm-actions">
      {#if $network.faucet}
        <button on:click={() => dispatch("receive")} data-testid="chain-moved-coins">Get {$network.name} coins</button>
      {/if}
      <button class="secondary" on:click={ok} data-testid="chain-moved-ok">OK</button>
    </div>
  </div>
{/if}

<style>
  .cm {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-bottom: 14px;
    padding: 12px 14px;
    border-radius: 12px;
    border: 1px solid rgba(217, 164, 65, 0.35);
    background: var(--accent-tint);
    font-size: 13.5px;
    line-height: 1.45;
    color: var(--text-secondary);
  }
  .cm strong {
    color: var(--text-color);
    font-size: 14.5px;
  }
  .cm-actions {
    display: flex;
    gap: 8px;
  }
  .cm-actions button {
    font-size: 13.5px;
    padding: 8px 16px;
  }
</style>
