<script lang="ts">
  // What the start screen says of the eCash node's waiting update (v0.6.7): in the set-up card, and on the start screen
  // while that update holds FreeBank's node up (ux's walk of v0.7.22).
  import { gigabytes, network, type StackStatus } from "../lib/network";

  export let own: StackStatus;
  // The old node may still run (left running from before the app's update): then it isn't "the stopped one".
  $: old = own.node_up ? "the old one" : "the stopped one";
</script>

{#if own.update_new_chain}
  {$network.l1} has started again from its first block, and FreeBank has its new node, {own.update}.
  Updating puts it in place of {old} and starts it on the new chain. Your wallets stay; their
  payments on the old chain are gone. The old chain's blocks stay where they are{#if own.used != null}{" "}({gigabytes(own.used)}){/if}.
{:else}
  FreeBank has a newer eCash node, {own.update}. Updating puts it in place of {old} and starts
  it. The blocks it has stay{#if own.used != null}{" "}({gigabytes(own.used)}){/if}.
{/if}
