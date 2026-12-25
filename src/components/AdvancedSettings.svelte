<script lang="ts">
  import { createEventDispatcher, onMount } from "svelte";
  import { node, refillAfter, type ConnCheck, type Settings, type SettingsInput } from "../lib/node";

  export let settings: Settings;
  /** This network's own addresses, ports and data folder, for "Defaults" (setup_info, from network.rs). */
  export let defaults: SettingsInput;
  export let open = false;
  /** Why the fields can't be saved right now (e.g. the node is running); empty when they can. */
  export let lockedReason = "";
  export let saveLabel = "Save and check again";

  // saved: new settings; recheck: the saved addresses test fine, so the list above should look again; edited: typed
  // addresses differ from the saved ones (the list above shows the saved ones).
  const dispatch = createEventDispatcher<{ saved: Settings; recheck: void; edited: boolean }>();

  let rest = "";
  let enforcer = "";
  let datadir = "";
  let rpcPort = 0;
  let p2pPort = 0;
  function fill(s: SettingsInput) {
    rest = s.rest;
    enforcer = s.enforcer;
    datadir = s.datadir;
    rpcPort = s.rpc_port;
    p2pPort = s.p2p_port;
  }
  // The fields as saved: when the form opens, after each save, and when the saved settings change elsewhere while the
  // form is unedited (the app's own eCash node installed on other ports than the network's, a save in Settings); an
  // edited form is left as typed. The data folder is then the one FreeBank checks and uses (on easynet, the network's
  // own folder inside the one typed), as the form shows it when opened later; saving that again keeps it, and with
  // nothing edited the button goes unlit.
  let base: SettingsInput = settings;
  fill(settings);
  function follow(s: Settings) {
    const refill = refillAfter({ rest, enforcer, datadir, rpc_port: rpcPort, p2p_port: p2pPort }, base, s);
    if (refill === null) return;
    base = s;
    if (refill) fill(s);
  }
  $: follow(settings);
  let saving = false;
  let problem = "";

  $: dirty =
    rest !== settings.rest ||
    enforcer !== settings.enforcer ||
    datadir !== settings.datadir ||
    Number(rpcPort) !== settings.rpc_port ||
    Number(p2pPort) !== settings.p2p_port;
  // Sent once mounted, so a fresh form says it holds nothing typed (sent while it is made, the setup screen isn't listening
  // yet and would keep an earlier form's answer).
  let mounted = false;
  onMount(() => (mounted = true));
  $: if (mounted) dispatch("edited", rest !== settings.rest || enforcer !== settings.enforcer);

  async function save() {
    saving = true;
    problem = "";
    try {
      const s = await node.saveSettings({
        rest,
        enforcer,
        datadir,
        rpc_port: Number(rpcPort),
        p2p_port: Number(p2pPort),
      });
      settings = s;
      base = s;
      fill(s);
      dispatch("saved", s);
    } catch (e) {
      problem = String(e);
    }
    saving = false;
  }

  // Test the addresses as typed, saved or not.
  let testing = false;
  let checks: ConnCheck[] | null = null;
  async function test() {
    testing = true;
    checks = null;
    // The addresses as they were when the test started: a result for addresses edited since is dropped (the review
    // of v0.2.7: "These addresses work" appeared for ones never tested).
    const [r, e] = [rest, enforcer];
    let got: ConnCheck[];
    try {
      got = await node.testConnection(r, e);
    } catch (err) {
      got = [{ label: "Test", ok: false, detail: String(err) }];
    }
    testing = false;
    if (rest !== r || enforcer !== e) return;
    checks = got;
    // The saved addresses work now: the list above, from an earlier look, checks again (v0.2.7, the walk-through).
    if (allOk(got) && r === settings.rest && e === settings.enforcer) dispatch("recheck");
  }
  const allOk = (c: ConnCheck[] | null) => !!c && c.length > 0 && c.every((x) => x.ok);
  $: if (rest || enforcer) checks = null;

  // The network's own, as a new install there has them (easynet's on easynet, never beta's); saved only with the button.
  function reset() {
    fill(defaults);
  }
</script>

<details class="advanced" bind:open>
  <summary>Advanced</summary>
  <div class="adv-body">
    <label>
      eCash node REST
      <input type="text" bind:value={rest} spellcheck="false" placeholder={defaults.rest} />
    </label>
    <label>
      Enforcer
      <input type="text" bind:value={enforcer} spellcheck="false" placeholder={defaults.enforcer} />
    </label>
    <p class="hint">For an eCash node on another computer, connect over a private network or VPN only.</p>
    <div class="test-row">
      <button class="secondary" on:click={test} disabled={testing} type="button">
        {testing ? "Testing…" : "Test connection"}
      </button>
    </div>
    {#if checks}
      <div class="checklist small-list">
        {#each checks as c}
          <div class="check-item" class:ok={c.ok}>
            <span class="dot"></span>
            {c.label}
            <span class="check-state">{c.detail}</span>
          </div>
        {/each}
      </div>
      <!-- The list above the box reads the saved addresses (v0.2.6 and v0.2.7, the walk-throughs: Test connection went
           green while the checklist still said "not found", and Check again kept testing the old addresses). -->
      {#if allOk(checks) && !lockedReason}
        {#if rest !== settings.rest || enforcer !== settings.enforcer}
          <div class="use-these">
            <p class="hint ok-note">These addresses work. FreeBank still uses the saved ones until you use these.</p>
            <button on:click={save} disabled={saving} type="button">{saving ? "Saving…" : "Use these addresses"}</button>
          </div>
        {:else}
          <p class="hint ok-note">These are the addresses FreeBank uses, and they work.</p>
        {/if}
      {/if}
    {/if}
    <label>
      FreeBank data folder
      <input type="text" bind:value={datadir} spellcheck="false" />
    </label>
    <div class="adv-row">
      <label>
        RPC port
        <input type="number" bind:value={rpcPort} />
      </label>
      <label>
        Network port
        <input type="number" bind:value={p2pPort} />
      </label>
    </div>
    {#if problem}<p class="field-problem">{problem}</p>{/if}
    {#if lockedReason}<p class="hint">{lockedReason}</p>{/if}
    <div class="adv-actions">
      <button class="ghost" on:click={reset} type="button" disabled={!!lockedReason}>Defaults</button>
      <button class="secondary" on:click={save} disabled={!dirty || saving || !!lockedReason} type="button">
        {saving ? "Saving…" : saveLabel}
      </button>
    </div>
  </div>
</details>
