<script lang="ts">
  // A line answering a click, under the button that asked (lib/errors.ts answer). While the stopped notice is up, an
  // "isn't answering" says FreeBank is stopped and points at the notice's Start; otherwise it shows as it is. Bound to
  // the screen's error, it clears it once that is stale: when the notice goes (Start was pressed, or the node came back)
  // and when the node answers again.
  //   <Answer bind:message={addrError} alert />
  import { onMount } from "svelte";
  import { NOT_ANSWERING, answer, onNodeBack, onNoticeGone } from "../lib/errors";

  export let message = "";
  /** The line's class: a global one (soft-error, blocked-why, small). */
  export let cls = "soft-error";
  /** A span, for a line inside a row. */
  export let inline = false;
  /** Announced at once (role alert). */
  export let alert = false;
  export let testid: string | undefined = undefined;
  /** In a dialog, which covers the stopped notice: says "isn't answering" all the same. */
  export let dialog = false;

  $: shown = dialog ? message : $answer(message);
  const stale = () => {
    if (!dialog && message === NOT_ANSWERING) message = "";
  };
  onMount(() => {
    const a = onNodeBack(stale);
    const b = onNoticeGone(stale);
    return () => {
      a();
      b();
    };
  });
</script>

{#if shown}<svelte:element this={inline ? "span" : "p"} class={cls} role={alert ? "alert" : undefined} data-testid={testid}
    >{shown}</svelte:element
  >{/if}
