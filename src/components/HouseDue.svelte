<script lang="ts">
  // Home (v0.4.6; v0.7.18): a house this wallet runs that is suspended or stressed. Since the node's gold rules (11-01)
  // a missed attestation doesn't stress an open house, so an open one isn't shown (ux's FRICTION 109: a red box
  // threatened stress at a deadline 173 blocks gone). A suspended house fails at its deadline unless it attests before
  // then, and the deadline counts blocks, so FreeBank watches it: Attest now, or attest automatically while FreeBank is
  // open. A stressed house has a protested demand, which an attest won't lift.
  import { onDestroy, onMount } from "svelte";
  import Answer from "./Answer.svelte";
  import { api, fbCall } from "../lib/api";
  import { attestWhat, noteUnit } from "../lib/grams";
  import { autoAttestOff, autoAttestOn, housesDue, type HouseDue } from "../lib/houses";
  import { nice } from "../lib/errors";
  import { network } from "../lib/network";
  import { showReceipt } from "../lib/receipts";
  import { withUnlock } from "../lib/wallet";

  let houses: HouseDue[] = [];
  let autoWithin = 72;
  let auto = false;
  let asking = false;
  let pass = "";
  let busy = false;
  let error = "";
  let timer: ReturnType<typeof setInterval> | undefined;
  const unlisten: (() => void)[] = [];
  // An attestation sent, by house, with the deadline it was sent against: until that deadline moves (once it's in a
  // block), the card says so in place of Attest now (ux, 12-02).
  let sent: Record<number, number> = {};

  async function load() {
    try {
      const r = await housesDue();
      houses = r.houses;
      sent = Object.fromEntries(Object.entries(sent).filter(([id, d]) => houses.some((h) => h.id === Number(id) && h.deadline === d)));
      autoWithin = r.auto_within;
      auto = r.auto_here;
    } catch {
      /* the node is busy or restarting: the next minute tries again */
    }
  }

  onMount(() => {
    load();
    timer = setInterval(load, 60_000);
    import("@tauri-apps/api/event").then(async ({ listen }) => {
      unlisten.push(
        await listen<{ id: number; name: string; txid?: string; error?: string }>("house-attested", (e) => {
          const h = e.payload;
          if (h.txid) {
            showReceipt({ txid: h.txid, what: `${h.name ?? `House #${h.id}`} attested its ${attestWhat($noteUnit)} (automatically)`, quiet: true });
            const due = houses.find((x) => x.id === h.id);
            if (due) sent = { ...sent, [h.id]: due.deadline };
          }
          else error = `${h.name ?? `House #${h.id}`} couldn't attest automatically: ${h.error ?? "the FreeBank node refused it"}. Try Attest now.`;
          load();
        }),
        await listen<{ why: string }>("auto-attest-off", (e) => {
          auto = false;
          error = e.payload.why;
        }),
      );
    });
  });
  onDestroy(() => {
    if (timer) clearInterval(timer);
    unlisten.forEach((u) => u());
  });

  async function attestNow(h: HouseDue) {
    busy = true;
    error = "";
    try {
      // One op per house per block: an attestation sent while another is pooled is refused (the walk, 11-08).
      const fresh = await fbCall("listunspent", [0, 0]).catch(() => []);
      if (Array.isArray(fresh) && fresh.length > 0) {
        error = `Your wallet has a payment still waiting for a block. Attest once that's in a block (${$network.block_wait}).`;
        return;
      }
      const what = attestWhat($noteUnit);
      const txid = await withUnlock(() => api.attestHouse(h.id), { what: `attest ${h.name}'s ${what}` });
      showReceipt({ txid, what: `${h.name} attested its ${what}` });
      sent = { ...sent, [h.id]: h.deadline };
      await load();
    } catch (e) {
      error = nice(e);
    } finally {
      busy = false;
    }
  }

  async function turnOn() {
    busy = true;
    error = "";
    try {
      auto = await autoAttestOn(pass);
      asking = false;
    } catch (e) {
      error = nice(e);
    } finally {
      pass = "";
      busy = false;
    }
  }

  async function turnOff() {
    auto = await autoAttestOff();
  }
</script>

{#each houses as h (h.id)}
  <div class="hd" class:hd-warn={h.status === "stressed" || h.left <= autoWithin} data-testid="house-due">
    {#if h.status === "stressed"}
      <strong>{h.name} is stressed</strong>
      <span>A demand on its notes stands protested, so it can't issue new notes. An attest won't reopen it, and the app
        can't fix this yet: ask in FreeBank's Telegram group.</span>
    {:else if h.deadline > 0}
      <strong>{h.name} is suspended and must attest within {h.left.toLocaleString()} blocks</strong>
      <span>If it hasn't attested before block {h.deadline.toLocaleString()}, it fails there. Each attestation moves
        the deadline on.</span>
    {:else}
      <strong>{h.name} is suspended</strong>
      <span>Your FreeBank node gives no attest deadline for it. Attesting keeps a suspended house from failing.</span>
    {/if}
    {#if h.status !== "stressed" && sent[h.id] === h.deadline}
      <span class="hd-sent" data-testid="house-due-sent">Attestation sent. It counts once it's in a block ({$network.block_wait}).</span>
    {:else if h.status !== "stressed"}
      <div class="hd-actions">
        <button on:click={() => attestNow(h)} disabled={busy}>Attest now</button>
      </div>
    {/if}
  </div>
{/each}

<!-- Shown whenever automatic attests are on, so they can always be turned off (the passphrase is in memory). -->
{#if houses.some((h) => h.status === "deferred") || auto}
  <div class="hd-auto">
    {#if auto}
      <span>Automatic attests are on: FreeBank attests this wallet's suspended houses by itself, {autoWithin} blocks
        before each deadline, while it's open.</span>
      <button class="link-btn" on:click={turnOff}>Turn off</button>
    {:else if asking}
      <form on:submit|preventDefault={turnOn}>
        <label for="hd-pass">Wallet passphrase, kept in memory only while FreeBank is open</label>
        <div class="hd-row">
          <input id="hd-pass" type="password" bind:value={pass} autocomplete="current-password" />
          <button type="submit" disabled={busy || !pass}>Turn on</button>
          <button type="button" class="ghost" on:click={() => ((asking = false), (pass = ""))}>Cancel</button>
        </div>
      </form>
    {:else}
      <button class="link-btn" on:click={() => (asking = true)}>Attest automatically while FreeBank is open</button>
    {/if}
  </div>
{/if}

<Answer bind:message={error} />

<style>
  .hd {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-bottom: 10px;
    padding: 12px 14px;
    border-radius: 12px;
    border: 1px solid rgba(217, 164, 65, 0.35);
    background: var(--accent-tint);
    font-size: 13.5px;
    line-height: 1.45;
    color: var(--text-secondary);
  }
  .hd strong {
    color: var(--text-color);
    font-size: 14.5px;
  }
  .hd-warn {
    border-color: rgba(229, 116, 106, 0.4);
    background: rgba(229, 116, 106, 0.08);
  }
  .hd-actions button {
    font-size: 13.5px;
    padding: 8px 16px;
  }
  .hd-auto {
    margin: 0 0 14px;
    font-size: 13px;
    color: var(--text-secondary);
    display: flex;
    flex-wrap: wrap;
    gap: 6px 10px;
    align-items: center;
  }
  .hd-auto form {
    width: 100%;
  }
  .hd-row {
    display: flex;
    gap: 8px;
    margin-top: 4px;
  }
  .hd-row input {
    flex: 1;
    min-width: 0;
  }
</style>
