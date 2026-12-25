<script lang="ts">
  // The eCash node's install or update, step by step: the set-up card's list, and the eCash node screen's while its
  // update runs. Once it has ended, every step shows as done.
  import { blockOf } from "../lib/ecashFirst";
  import { megabytes } from "../lib/node";
  import { gigabytes, stackStages, type StackProgress } from "../lib/network";

  export let prog: StackProgress;
  export let testid: string | undefined = undefined;
  /** Only these steps (a start: its last two), numbered from 1. */
  export let only: string[] | null = null;

  $: stages = stackStages(prog.snapshot).filter(([id]) => !only || only.includes(id));
  $: now = prog.done ? stages.length : stages.findIndex(([id]) => id === prog.stage);
</script>

<ol class="stack-stages" data-testid={testid}>
  {#each stages as [id, label], i}
    <li class:done={i < now} class:now={i === now}>
      {label}{#if i === now && id === "download-snapshot"}: {gigabytes(prog.bytes)} of {gigabytes(prog.total)}{#if prog.headers}; headers {prog.headers.toLocaleString()}{/if}{:else if i === now && id.startsWith("download")}: {megabytes(prog.bytes, prog.total)}{:else if i === now && id === "sync" && prog.headers}: {blockOf(prog.blocks, prog.headers)}{/if}
    </li>
  {/each}
</ol>

<style>
  .stack-stages {
    margin: 0.25rem 0 0;
    padding-left: 1.2rem;
    color: var(--muted, #8b93a1);
  }
  .stack-stages li.done {
    color: inherit;
    opacity: 0.7;
  }
  .stack-stages li.now {
    color: var(--text, inherit);
    font-weight: 600;
  }
</style>
