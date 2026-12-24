<script lang="ts">
  // What a Back up saved (v0.7.21): written now, or an identical copy already there (a wallet that hasn't changed isn't
  // copied again, security BK-1), and which have no passphrase. v0.7.22 (ux 114): a line for the new files and one for
  // the unchanged ones, the files themselves behind "Show the files", so a house's dozen shop wallets don't make a
  // dozen paths.
  import PathText from "./PathText.svelte";
  import type { SavedBackup } from "../lib/walletSeed";

  export let saved: SavedBackup[] = [];
  let open = false;

  $: fresh = saved.filter((s) => s.copied);
  $: kept = saved.filter((s) => !s.copied);
  $: plain = saved.filter((s) => s.plain).length;
  // Several new files share a folder of their own (Back up makes one for them).
  $: folder = fresh.length > 1 ? sharedFolder(fresh.map((s) => s.path)) : "";
  $: listed = fresh.length > 1 || kept.length > 1;

  function parent(p: string): string {
    const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
    return i > 0 ? p.slice(0, i + 1) : "";
  }
  function sharedFolder(paths: string[]): string {
    const d = parent(paths[0]);
    return d && paths.every((p) => parent(p) === d) ? d : "";
  }
</script>

{#if saved.length}
  <div class="bs">
    {#if fresh.length === 1}
      <span class="bs-line">
        Saved to <span class="mono"><PathText path={fresh[0].path} /></span>{#if fresh[0].plain}<span class="bs-plain">&nbsp;· no passphrase</span>{/if}
      </span>
    {:else if fresh.length > 1}
      <span class="bs-line">
        Saved {fresh.length} files{#if folder}&nbsp;in <span class="mono"><PathText path={folder} /></span>{/if}
      </span>
    {/if}
    {#if kept.length === 1}
      <span class="bs-line">
        {fresh.length ? "Already backed up, unchanged:" : "Nothing changed since your last backup:"}
        <span class="mono"><PathText path={kept[0].path} /></span>{#if kept[0].plain}<span class="bs-plain">&nbsp;· no passphrase</span>{/if}
      </span>
    {:else if kept.length > 1}
      <span class="bs-line">
        {fresh.length
          ? `${kept.length} other wallets haven't changed since an earlier backup: their earlier files still count as backups, so keep them.`
          : `Nothing changed since your last backup, so nothing new was saved. Your ${kept.length} earlier backup files still count: keep them.`}
      </span>
    {/if}
    {#if plain && listed}
      <span class="bs-note">
        {plain === 1 ? "One of the files has" : `${plain} of the files have`} no passphrase (marked under Show the files):
        anyone who can read {plain === 1 ? "it" : "them"} can spend {plain === 1 ? "its" : "their"} coins. Keep
        {plain === 1 ? "it" : "them"} where only you can reach {plain === 1 ? "it" : "them"}.
      </span>
    {:else if plain}
      <span class="bs-note">
        A file with no passphrase isn't locked: anyone who can read it can spend its coins. Keep it where only you can
        reach it.
      </span>
    {/if}
    {#if listed}
      <button class="link-btn bs-more" type="button" aria-expanded={open} on:click={() => (open = !open)}>
        {open ? "Hide the files" : "Show the files"}
      </button>
      {#if open}
        <ul class="bs-files">
          {#each saved as s}
            <li>
              <span class="mono"><PathText path={s.path} /></span>{#if !s.copied}<span>&nbsp;· unchanged</span>{/if}{#if s.plain}<span class="bs-plain">&nbsp;· no passphrase</span>{/if}
            </li>
          {/each}
        </ul>
      {/if}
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
  .bs-more {
    align-self: flex-start;
    font-size: 12.5px;
    padding-left: 0;
  }
  .bs-files {
    margin: 0;
    padding-left: 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
</style>
