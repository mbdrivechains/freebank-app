<script lang="ts">
  import type { Transaction } from "../lib/api";
  import { BASE_TICKER } from "../lib/brand";
  import { coinKind, isConfirmed } from "../lib/receipts";
  import { maturity, spendableLine } from "../lib/deposit";

  export let tx: Transaction;
  /** A faster send replaced it (Speed up). */
  export let replaced = false;

  // A coinbase output: a block this wallet won by bidding (it pays the block's fees, often nothing on beta), or, since
  // FreeBank credits them in the coinbase, a deposit from eCash or a cancelled withdrawal's refund (v0.3.0), told
  // apart by the address's label (coinKind, which the receipt in History's details goes by too).
  $: k = coinKind(tx.category, tx.amount, tx.label);
  $: deposit = k === "deposit";
  $: refund = k === "refund";
  $: won = k === "won";
  $: isReceive = k === "received" || k === "deposit" || k === "refund" || (won && tx.amount > 0);
  $: wonLabel =
    tx.category === "orphan" ? "Won block, not kept" : `Won FreeBank block${tx.blockheight ? ` ${tx.blockheight}` : ""}`;
  $: kind = deposit ? "Deposit from eCash" : refund ? "Withdrawal cancelled: refund" : won ? wonLabel : isReceive ? "Received" : "Sent";
  $: formattedAmount = won && tx.amount === 0 ? "no fees" : (isReceive ? "+" : "") + tx.amount.toFixed(8);
  $: feeText = tx.category === "send" && tx.fee ? `fee ${(tx.fee / 1e8).toFixed(8)}` : "";
  $: formattedDate = new Date(tx.time * 1000).toLocaleDateString();
  // Coins a block pays keep their count until they can be spent, beside "Spendable after N more blocks".
  $: confirmed = isConfirmed(tx.confirmations, tx.category === "immature" && tx.amount > 0);
</script>

<div class="tx-item" class:receive={isReceive && !won} class:send={!isReceive && !won} class:won>
  <div class="tx-icon">
    {won ? "★" : isReceive ? "↓" : "↑"}
  </div>
  <div class="tx-details">
    <div class="tx-type">{kind}</div>
    {#if tx.category === "immature" && tx.amount > 0}<div class="tx-date">{spendableLine(tx.confirmations, $maturity)}</div>{/if}
    {#if feeText}<div class="tx-date">{feeText}</div>{/if}
    <div class="tx-date">{formattedDate}</div>
    {#if tx.address}
      <div class="tx-address">{tx.address.slice(0, 12)}...</div>
    {/if}
  </div>
  <div class="tx-amount" class:positive={isReceive} class:negative={!isReceive && !won}>
    {formattedAmount}{won && tx.amount === 0 ? "" : ` ${BASE_TICKER}`}
  </div>
  <!-- Confirmed at 3, as on the receipts, and once spendable (isConfirmed) -->
  <div class="tx-confirmations" class:unconfirmed={!replaced && !confirmed}>
    {replaced ? "Replaced" : confirmed ? "Confirmed" : `${tx.confirmations} conf`}
  </div>
</div>

<style>
  .tx-item {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px;
    border-bottom: 1px solid var(--border-color, #333);
  }

  .tx-icon {
    width: 36px;
    height: 36px;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 18px;
  }

  .tx-item.receive .tx-icon {
    background: rgba(76, 175, 80, 0.2);
    color: #4caf50;
  }

  .tx-item.send .tx-icon {
    background: rgba(244, 67, 54, 0.2);
    color: #f44336;
  }

  .tx-item.won .tx-icon {
    background: rgba(255, 193, 7, 0.18);
    color: #c79100;
  }

  .tx-item.won .tx-amount {
    color: var(--text-secondary);
  }

  .tx-details {
    flex: 1;
    min-width: 0;
  }

  .tx-type {
    font-weight: 500;
  }

  .tx-date {
    font-size: 12px;
    opacity: 0.6;
  }

  .tx-address {
    font-size: 11px;
    font-family: monospace;
    opacity: 0.5;
  }

  .tx-amount {
    font-family: monospace;
    font-weight: 500;
    text-align: right;
  }

  .tx-amount.positive {
    color: #4caf50;
  }

  .tx-amount.negative {
    color: #f44336;
  }

  .tx-confirmations {
    font-size: 11px;
    opacity: 0.6;
    min-width: 60px;
    text-align: right;
  }

  .tx-confirmations.unconfirmed {
    color: #ff9800;
  }
</style>
