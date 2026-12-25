<script lang="ts">
  // Home's Receive (v0.2.6, the UX walk-through: it used to open empty and make a fresh address on every visit). It
  // shows this session's address at once, with a QR code and Copy; "New address" makes another. Addresses wait until
  // the wallet has its passphrase (setting one replaces the wallet's seed).
  import { onMount } from "svelte";
  import { writable } from "svelte/store";
  import QrCode from "./QrCode.svelte";
  import FaucetAsk from "./FaucetAsk.svelte";
  import AddressNote from "./AddressNote.svelte";
  import Answer from "./Answer.svelte";
  import { network } from "../lib/network";
  import { api, tauriInvoke } from "../lib/api";
  import { BASE_TICKER } from "../lib/brand";
  import { NOT_ANSWERING, nice, onNodeBack, toShow } from "../lib/errors";
  import { withUnlock } from "../lib/wallet";
  import { walletList } from "../lib/wallets";
  // The PWA (a browser on the node) keeps no list of addresses given out.
  const isPWA = api.isPWA();

  export let canShowAddresses = true;

  // The wallet chosen in the header: each keeps its own address (the walk-through's second run found Savings showing
  // the main wallet's). Its name shows above the code once there is more than one.
  $: chosen = $walletList.find((w) => w.active);
  $: key = chosen?.name ?? "";
  $: address = $sessionAddress[key] ?? "";

  let busy = false;
  // What the address reading on opening got: aside while the node is away (lib/errors.ts toShow).
  let error = "";
  // What a click here got (New address, a Copy): under New address, in the click's words (lib/errors.ts answer).
  let clickError = "";
  // The last ask for an address got no answer from the node, by a click or on opening: asked again once it is back.
  let unanswered = false;
  let copied = false;

  async function fresh(click = false) {
    busy = true;
    error = "";
    clickError = "";
    try {
      // A locked wallet with an empty key pool answers -12; withUnlock asks for the passphrase then.
      const k = key;
      const a = await withUnlock(() => api.getNewAddress(), { what: "make a new address" });
      sessionAddress.update((m) => ({ ...m, [k]: a }));
      unanswered = false;
    } catch (e) {
      const said = nice(e);
      unanswered = said === NOT_ANSWERING;
      if (click) clickError = said;
      else error = said;
    }
    busy = false;
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(address);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      clickError = "Couldn't copy it; select the address and copy it by hand.";
    }
  }

  // A members-only house's notes go only to its member addresses (v0.2.8): a new
  // address wouldn't be one, so the wallet's member addresses show too.
  let members: { house: number; name: string | null; address: string }[] = [];
  let shownMember: string | null = null;
  async function loadMembers() {
    try {
      members = (await tauriInvoke("member_addresses")) as typeof members;
    } catch {
      members = [];
    }
  }
  async function copyText(t: string) {
    try {
      await navigator.clipboard.writeText(t);
    } catch {
      clickError = "Couldn't copy it; select the address and copy it by hand.";
    }
  }

  onMount(() => {
    if (canShowAddresses && !address) fresh();
    if (canShowAddresses) loadMembers();
  });
  // The node answers again after it was away: the address it couldn't make is asked for again.
  onMount(() =>
    onNodeBack(() => {
      if (unanswered && canShowAddresses && !address) fresh();
    }),
  );
</script>

<script lang="ts" context="module">
  /** This session's receive address for each wallet (by name; "" the main one), kept while the app is open. */
  const sessionAddress = writable<Record<string, string>>({});
</script>

<div class="card" data-testid="receive">
  <h3>Receive {BASE_TICKER}</h3>
  {#if !canShowAddresses}
    <p class="hint">Your addresses show here once your wallet has a passphrase.</p>
  {:else}
    {#if $toShow(error)}<p class="soft-error">{error}</p>{/if}
    {#if address}
      {#if $walletList.length > 1 && chosen}<p class="muted small" data-testid="receive-wallet">Into {chosen.label}</p>{/if}
      <div class="qr-placeholder"><QrCode text={address} size={200} /></div>
      <div class="address-display">
        <code>{address}</code>
        <button on:click={copy}>{copied ? "Copied" : "Copy"}</button>
      </div>
      {#if !isPWA}<AddressNote {address} kind="freebank" />{/if}
    {:else if busy}
      <p class="muted small">Getting your address…</p>
    {/if}
    <button class="link-btn" on:click={() => fresh(true)} disabled={busy} data-testid="receive-new">New address</button>
    <Answer bind:message={clickError} testid="receive-click-error" />
    {#if $network.faucet && address}<FaucetAsk {address} coin="sECX" />{/if}
    {#if members.length}
      <div class="member-addresses" data-testid="member-addresses">
        <p class="small"><strong>To be paid in a members-only house's notes</strong>, give its member address:</p>
        {#each members as m (m.house)}
          <div class="member-row">
            <span class="small">Your address at {m.name || `house #${m.house}`}</span>
            <div class="address-display">
              <code>{m.address}</code>
              <button class="secondary" on:click={() => copyText(m.address)}>Copy</button>
              <button class="link-btn inline" on:click={() => (shownMember = shownMember === m.address ? null : m.address)}>
                {shownMember === m.address ? "Hide code" : "Show code"}
              </button>
            </div>
            {#if shownMember === m.address}<div class="qr-placeholder"><QrCode text={m.address} size={180} /></div>{/if}
          </div>
        {/each}
      </div>
    {/if}
  {/if}
</div>

<style>
  .member-addresses {
    margin-top: 1rem;
    border-top: 1px solid var(--border-color, rgba(127, 127, 127, 0.25));
    padding-top: 0.75rem;
  }
  .member-row {
    margin-top: 0.5rem;
  }
</style>
