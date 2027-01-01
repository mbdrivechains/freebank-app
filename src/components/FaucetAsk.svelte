<script lang="ts">
  // "Get easynet coins" (v0.6.1): on a network with a faucet, Receive asks it to pay this address. Home's Receive gets sECX on FreeBank, the eCash tab's ECX on easynet itself. Rust asks
  // (faucet.rs); only the address goes.
  import { onDestroy } from "svelte";
  import { tauriInvoke } from "../lib/api";
  import { network } from "../lib/network";
  import { openUrl } from "../lib/node";

  export let address: string;
  /** What this address gets: "sECX" (a FreeBank address) or "ECX" (an easynet one). */
  export let coin: "sECX" | "ECX";

  interface Paid {
    txid: string;
    amount: string;
    coin: string;
  }

  let busy = false;
  let error = "";
  let paid: Paid | null = null;

  // v0.7.33 (ux's walk of v0.7.32, FRICTION 128 (4)): the answer goes after a few minutes. An hour on, "it should have
  // some in about an hour" still stood on an open Receive, as if just said, until the button was pressed again.
  const ANSWER_MS = 5 * 60_000;
  let clear: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => clear && clearTimeout(clear));

  async function ask() {
    busy = true;
    error = "";
    paid = null;
    if (clear) clearTimeout(clear);
    try {
      paid = (await tauriInvoke("faucet_ask", { address })) as Paid;
    } catch (e) {
      error = String(e);
    }
    busy = false;
    clear = setTimeout(() => {
      error = "";
      paid = null;
      clear = null;
    }, ANSWER_MS);
  }

  // FreeBank's explorer shows sECX payments; easynet's own coin shows in the eCash tab's list.
  $: link = paid && paid.coin === "sECX" && $network.explorer ? `${$network.explorer}/tx/${paid.txid}` : null;
</script>

<div class="play-money" data-testid="faucet">
  <p class="small">
    <strong>Test coins:</strong> the {$network.name} faucet sends a little {coin} to this address, once a day. They have
    no value.
  </p>
  <button class="secondary" on:click={ask} disabled={busy || !address}>{busy ? "Asking…" : `Get ${$network.name} coins`}</button>
  {#if paid}
    <p class="small" data-testid="faucet-paid">
      Sent {paid.amount} {paid.coin}. It arrives with the next block or two.
      {#if link}<button class="link-btn inline" on:click={() => link && openUrl(link)}>See it ↗</button>{/if}
    </p>
  {/if}
  {#if error}<p class="soft-error" data-testid="faucet-error">{error}</p>{/if}
  <p class="small muted">This sends the address, nothing else, to the faucet.</p>
</div>

<style>
  .play-money {
    margin-top: 0.75rem;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 0.5rem;
  }
</style>
