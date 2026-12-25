<script lang="ts">
  // The app's own FreeBank node has stopped while the app is open (v0.7.25): every tab but Node, which says so itself,
  // shows it at the top in the Node tab's words, with its Start. App reads the node's status when a refresh fails.
  import Notice from "./Notice.svelte";
  import { node, type NodeStatus } from "../lib/node";

  export let st: NodeStatus;
  /** The refresh after a start, which decides whether the node is still down (and takes this notice away if not). */
  export let afterStart: () => Promise<void>;

  let acting = false;
  let actError = "";
  // Held until that refresh has run: a start returns at once, and the button mustn't come back while it is unknown.
  async function start() {
    acting = true;
    actError = "";
    try {
      await node.start();
      await afterStart();
    } catch (e) {
      actError = String(e);
    }
    acting = false;
  }
</script>

<div data-testid="node-stopped">
  <Notice kind="error" dismissible={false} reportable={false}>
    {#if st.installed}
      FreeBank is stopped. Your wallet and data are kept{st.unverified ? "." : "; start it when you're ready."}
    {:else}
      No FreeBank node is running on this computer.
    {/if}
    {#if st.exited}<span class="exited">{st.exited}</span>{/if}
    {#if st.installed && !st.unverified}
      <span class="row-actions">
        <button on:click={start} disabled={acting} data-testid="node-stopped-start">{acting ? "Starting…" : "Start FreeBank"}</button>
      </span>
    {/if}
    {#if actError}<span class="soft-error">{actError}</span>{/if}
  </Notice>
</div>

<style>
  .exited {
    display: block;
    margin-top: 4px;
    font-family: var(--mono, monospace);
    font-size: 0.85em;
    opacity: 0.8;
  }
  .row-actions {
    display: block;
    margin-top: 8px;
  }
</style>
