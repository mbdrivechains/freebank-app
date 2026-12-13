<script lang="ts">
  // What a Back up saved, one line a file (v0.7.21): written now, or an identical copy already there (an older
  // folder's wallet that hasn't changed isn't copied again, security BK-1), and which have no passphrase.
  import PathText from "./PathText.svelte";
  import type { SavedBackup } from "../lib/walletSeed";

  export let saved: SavedBackup[] = [];
  $: plain = saved.some((s) => s.plain);
</script>

{#if saved.length}
  <div class="bs">
    {#each saved as s}
      <span class="bs-line">
        {s.copied ? "Saved to" : "Already backed up, unchanged:"} <span class="mono"><PathText path={s.path} /></span>{#if s.plain}<span class="bs-plain">&nbsp;· no passphrase</span>{/if}
      </span>
    {/each}
    {#if plain}
      <span class="bs-note">
        A file with no passphrase isn't locked: anyone who can read it can spend its coins. Keep it where only you can
        reach it.
      </span>
    {/if}
  </div>
{/if}

<style>
  .bs {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--text-secondary);
  }
  .bs-plain {
    color: var(--error-color);
  }
  .bs-note {
    margin-top: 2px;
  }
</style>
