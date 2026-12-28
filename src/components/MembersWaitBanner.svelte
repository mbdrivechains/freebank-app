<script lang="ts">
  // On Home (desktop only): the day's cap on what this computer pays, without a phone's approval, for hosted wallets'
  // joins (each new member's fee and fee float) and moves' fee top-ups is used, so they wait (security's phone-hold
  // verdict 3). Shown only while something waits.
  import { onDestroy, onMount } from "svelte";
  import { api } from "../lib/api";
  import { MEMBERS_WAIT_TITLE, membersWaitLine, onPhoneEvent, phone } from "../lib/phone";

  let until: number | null = null;
  let off: (() => void) | null = null;

  async function load() {
    until = (await phone.hosted().catch(() => null))?.members_wait ?? null;
  }

  onMount(async () => {
    if (api.isPWA()) return;
    await load();
    off = await onPhoneEvent((name) => {
      if (name !== "phone-send") load();
    });
  });
  onDestroy(() => off?.());
</script>

{#if until}
  <div class="wb" role="status" data-testid="members-wait">
    <strong>{MEMBERS_WAIT_TITLE}</strong>
    <span>{membersWaitLine(until)}</span>
  </div>
{/if}
