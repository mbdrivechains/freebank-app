<script lang="ts">
  import { onDestroy } from "svelte";
  import { BASE_TICKER } from "../lib/brand";
  import { network } from "../lib/network";
  import { fmtEcx } from "../lib/amount";
  import { api, type Transaction } from "../lib/api";
  import { arrivingLine, depositsOnWay, getPending, maturity, onWayLine, pendingKey, pendingMoved, type Pending } from "../lib/deposit";
  import { depositList, depositRecords } from "../lib/inout";

  export let balance: number;
  /** Reads the balance and the list again; quietly: a failure says nothing (App.svelte refresh). */
  export let onRefresh: (quiet?: boolean) => Promise<void>;
  /** Home's newest transactions (App.svelte's list): they tell whether the coins arriving are all deposits or refunds. */
  export let transactions: Transaction[] = [];

  let refreshing = false;

  // Big: whole coins and two decimals; the other six small, without trailing zeros (the walk-through: eight decimals
  // read as noise). The exact amount is in the title.
  $: full = fmtEcx(Math.round(balance * 1e8));
  $: [main, rest] = [full.slice(0, -6), full.slice(-6).replace(/0+$/, "")];

  async function handleRefresh() {
    refreshing = true;
    await onRefresh();
    refreshing = false;
    loadPending();
  }

  // The pending line (v0.2.0): getbalance counts spendable coins only, so a payment on its way in, or a
  // deposit in its first FreeBank block, shows here (getwalletinfo). Read with each balance, and every 15 s.
  let pending: Pending = { unconfirmed: 0, immature: 0 };
  // When the amounts on their way change (a payment, or a block's coins, arriving or done), the list is read again
  // straight away, quietly (v0.7.25, pendingMoved). Before, Home could say a deposit was arriving while its list still
  // said "No transactions yet", with the hint to get coins first.
  let lastPending: string | null = null;
  async function loadPending() {
    try {
      pending = await getPending();
      if (pendingMoved(lastPending, pending)) void onRefresh(true);
      lastPending = pendingKey(pending);
    } catch {
      // A busy or restarting node: keep the last answer.
    }
    // The deposits made in this app (desktop only): one FreeBank hasn't credited yet shows from the moment it is made.
    if (!api.isPWA()) {
      try {
        depositRecords.set(await depositList());
      } catch {
        // as above
      }
    }
  }
  $: onWay = depositsOnWay($depositRecords);
  // All deposits or refunds: a countdown to the last; anything else arriving keeps the line's own words.
  $: knownArriving = arrivingLine(transactions, pending.immature, $maturity, $network.block_minutes);
  // Read again with each new balance or list too, so the card follows a list that moved first (the deposit's row in
  // the list while the card still said it was on its way).
  $: balance, transactions, loadPending();
  const timer = setInterval(loadPending, 15000);
  onDestroy(() => clearInterval(timer));
</script>

<div class="balance-card">
  <button class="refresh-btn" on:click={handleRefresh} disabled={refreshing} title="Refresh" aria-label="Refresh">
    {refreshing ? "…" : "↻"}
  </button>
  <div class="balance-label">Balance</div>
  <div class="balance-amount" title="{full} {BASE_TICKER}">
    <span class="value">{main}<span class="rest">{rest}</span></span><span class="unit">{BASE_TICKER}</span>
  </div>
  {#if onWay.length || pending.unconfirmed > 0 || pending.immature > 0}
    <div class="pending">
      {#each onWay as d (d.txid)}
        <div data-testid="deposit-on-way"><span class="mono">+{fmtEcx(d.sats)} {BASE_TICKER}</span> {onWayLine(d, $network.block_wait)}</div>
      {/each}
      {#if pending.unconfirmed > 0}
        <div><span class="mono">+{fmtEcx(pending.unconfirmed)} {BASE_TICKER}</span> on its way: waiting for a FreeBank block ({$network.block_wait})</div>
      {/if}
      {#if pending.immature > 0}
        <div data-testid="arriving"><span class="mono">+{fmtEcx(pending.immature)} {BASE_TICKER}</span> {knownArriving ?? `arriving: a deposit or new coins, ${$maturity === 1
          ? "spendable after the next block"
          : $maturity
            ? `spendable within ${$maturity} FreeBank blocks${$maturity === 6 ? ` (${$network.six_blocks_wait})` : ""}`
            : "not spendable yet"}`}</div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .balance-card {
    background: radial-gradient(130% 150% at 0% 0%, #3b2e12 0%, #1b1e24 62%);
    border: 1px solid #3f3318;
    border-radius: 16px;
    padding: 24px;
    color: white;
    text-align: center;
    margin-bottom: 16px;
    position: relative;
  }

  .balance-label {
    font-size: 14px;
    opacity: 0.8;
    margin-bottom: 8px;
  }

  .balance-amount {
    font-size: 32px;
    font-weight: bold;
    margin-bottom: 16px;
  }

  .balance-amount .value {
    font-family: monospace;
  }

  .balance-amount .unit {
    font-size: 18px;
    opacity: 0.8;
    margin-left: 8px;
  }


  .pending {
    margin: -6px 0 16px;
    font-size: 12.5px;
    line-height: 1.5;
    opacity: 0.85;
  }

  .pending .mono {
    color: #f3d38b;
  }

  .balance-amount .rest {
    font-size: 0.5em;
    opacity: 0.7;
  }

  /* Above the card's lines: the label's opacity paints it as a layer of its own, after the button, and its box reaches
     over the button's lower left, centre included, so a click there missed (v0.7.26). Under every dialog (40 up). */
  .refresh-btn {
    position: absolute;
    z-index: 1;
    top: 10px;
    right: 10px;
    background: rgba(255, 255, 255, 0.12);
    border: 1px solid rgba(255, 255, 255, 0.25);
    color: white;
    width: 32px;
    height: 32px;
    padding: 0;
    border-radius: 50%;
    font-size: 16px;
    line-height: 1;
    cursor: pointer;
  }

  .refresh-btn:hover {
    background: rgba(255, 255, 255, 0.3);
  }

  .refresh-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
</style>
