<script lang="ts">
  // A message in the page, instead of alert() (which does nothing on macOS). Info is announced
  // politely (role status), an error at once (role alert). The parent decides when it goes:
  //   {#if error}<Notice kind="error" message={error} on:dismiss={() => (error = "")} />{/if}
  // Richer content goes in the default slot instead of `message`.
  // An error given as `message` offers "Report this", which opens the report dialog with it (lib/report.ts).
  import { createEventDispatcher, onMount } from "svelte";
  import { api } from "../lib/api";
  import { NOT_ANSWERING, answer, onNodeBack, onNoticeGone, toShow } from "../lib/errors";
  import { noteShown, openReport } from "../lib/report";

  export let kind: "info" | "error" = "info";
  export let message = "";
  /** Show the × that dispatches `dismiss`. */
  export let dismissible = true;
  /** Offer "Report this" on an error. */
  export let reportable = true;
  /** In a dialog, which covers the stopped notice: says "isn't answering" all the same. */
  export let dialog = false;
  /** The error answers a click (lib/errors.ts answer): it never steps aside, and says FreeBank is stopped while the
   *  stopped notice is up. */
  export let click = false;

  // An error from a screen's own reading that the node isn't answering steps aside while the node is away: the stopped
  // notice says so, with its Start (lib/errors.ts toShow). One answering a click stays, in the click's words.
  $: aside = kind === "error" && !!message && !dialog && !click && !$toShow(message);
  $: text = kind === "error" && click && !dialog ? $answer(message) : message;

  const canReport = !api.isPWA();
  // An ordinary refusal ("not enough sECX", a wrong passphrase, a typo) is nothing to report (v0.2.6, the walk-through),
  // nor is a stopped node.
  const ORDINARY = /not enough|insufficient|passphrase (isn't|is not) right|isn't the wallet's passphrase|isn't an? .*address|^enter |is locked|still starting|try again after|^FreeBank is stopped/i;
  // Errors shown go into the recent activity a report can include (src-tauri/src/activity.rs).
  $: if (canReport && kind === "error" && text) noteShown(text);

  const dispatch = createEventDispatcher<{ dismiss: void }>();
  // Once the node answers again, that error is stale: it goes, as its × would (the parent clears it). A click's goes
  // with the stopped notice too: Start was pressed, or the node came back.
  const stale = () => {
    if (kind === "error" && message === NOT_ANSWERING && !dialog) dispatch("dismiss");
  };
  onMount(() => {
    const a = onNodeBack(stale);
    const b = onNoticeGone(() => {
      if (click) stale();
    });
    return () => {
      a();
      b();
    };
  });
</script>

{#if !aside}
<div class="notice notice-{kind}" role={kind === "error" ? "alert" : "status"}>
  <div class="notice-text">
    <slot>{text}</slot>
    {#if kind === "error" && text && reportable && canReport && !ORDINARY.test(text)}
      <button
        type="button"
        class="link-btn notice-report"
        on:click={() => openReport("problem", `FreeBank said: “${text}”\n\nWhat I was doing: `)}>Report this</button
      >
    {/if}
  </div>
  {#if dismissible}
    <button type="button" class="ghost notice-x" aria-label="Dismiss" on:click={() => dispatch("dismiss")}>×</button>
  {/if}
</div>
{/if}

<style>
  .notice-report {
    margin-left: 6px;
    font-size: 12.5px;
  }
  .notice {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-bottom: 14px;
    padding: 10px 12px;
    border-radius: 10px;
    font-size: 13.5px;
    line-height: 1.45;
  }
  .notice-error {
    color: #e9b3ad;
    background: rgba(229, 116, 106, 0.08);
    border: 1px solid rgba(229, 116, 106, 0.25);
  }
  .notice-info {
    color: var(--text-color);
    background: var(--accent-tint);
    border: 1px solid rgba(217, 164, 65, 0.3);
  }
  .notice-text {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .notice-x {
    padding: 0 4px;
    font-size: 16px;
    line-height: 1.2;
  }
</style>
