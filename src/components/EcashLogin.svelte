<script lang="ts">
  // Settings › Node & connection: the eCash node the eCash tab uses (v0.2.6; the UX walk-through found its error naming
  // a setting no screen showed). Empty fields mean the defaults: the address Setup found, and the login looked for as
  // BitWindow does (the node's cookie or bitcoin.conf, then BitWindow's). A node on another computer needs its user and
  // password: the password is kept in a file only this user can read.
  import { createEventDispatcher, onDestroy, onMount } from "svelte";
  import { ecashLoginGet, ecashLoginSet, loginUntouched, type EcashLogin, type LoginFields } from "../lib/ecash";
  import { network } from "../lib/network";
  const dispatch = createEventDispatcher<{ saved: void }>();

  let login: EcashLogin | null = null;
  let rpc = "";
  let datadir = "";
  let user = "";
  let password = "";
  let busy = false;
  let result = "";
  let ok = false;

  // The fields as last filled: when the card opens, after a save, and when the saved login is read again while nothing
  // is typed in them.
  let filled: LoginFields = { rpc: "", datadir: "", user: "" };
  function fill(l: EcashLogin) {
    login = l;
    rpc = l.l1_rpc;
    datadir = l.l1_datadir;
    user = l.user;
    filled = { rpc, datadir, user };
  }
  // Read again every 5 s while open: the address in use moves with the app's own eCash node (its ports can move when it
  // starts), so a Save never puts back the one it left. A form with something typed keeps it.
  async function reread() {
    const l = await ecashLoginGet().catch(() => null);
    if (!l) return;
    if (loginUntouched({ rpc, datadir, user }, password, filled)) fill(l);
    else login = l;
  }
  let timer: ReturnType<typeof setInterval> | undefined;
  onMount(async () => {
    try {
      fill(await ecashLoginGet());
    } catch (e) {
      result = String(e);
    }
    timer = setInterval(reread, 5000);
  });
  onDestroy(() => clearInterval(timer));

  async function save() {
    busy = true;
    result = "";
    try {
      // An empty password field keeps the saved one for the same computer (another computer's address forgets the
      // login); clearing the user forgets it.
      const pw = !user.trim() ? "" : password ? password : null;
      const st = await ecashLoginSet(rpc, datadir, user, pw);
      password = "";
      fill(await ecashLoginGet());
      ok = !st.problem;
      result = st.problem ?? (st.state === "ready" ? "Connected; your eCash wallets are there." : "Connected.");
      if (ok) dispatch("saved");
    } catch (e) {
      ok = false;
      result = String(e).replace(/^Error: /, "");
    }
    busy = false;
  }
</script>

<div class="card" data-testid="ecash-login">
  <h3>eCash node for the eCash tab</h3>
  <p class="muted small">
    <!-- The address in brackets is the default only while no address is saved. Where FreeBank isn't open there's no
         Setup, so the text follows the node form's own hint. -->
    {#if $network.freebank_on}
      Leave these empty for the eCash node Setup found{login && !login.l1_rpc ? ` (${login.rpc})` : ""}, logged into as
      BitWindow does.
    {:else}
      Leave these empty for an eCash node on this computer{login && !login.l1_rpc ? ` (${login.rpc})` : ""}.
    {/if}
  </p>
  <p class="muted small" data-testid="ecash-login-remote">
    For an eCash node on another computer: its address, and a user and password it accepts: the <code>rpcuser=</code> and
    <code>rpcpassword=</code> lines of its config file (its <code>bitcoin.conf</code>, or the file named by its
    <code>-conf</code>). A node that uses <code>rpcauth=</code> or only a cookie needs a user and password added. That
    node must also let this computer in (<code>rpcbind=</code> and <code>rpcallowip=</code>). Leave the data folder
    empty.
  </p>
  <form class="form" on:submit|preventDefault={save}>
    <label>
      Address (host:port)
      <input type="text" bind:value={rpc} placeholder={login?.rpc ?? ""} spellcheck="false" autocomplete="off" />
    </label>
    <label>
      Its data folder, if it runs on this computer
      <input type="text" bind:value={datadir} placeholder="e.g. ~/.ecash" spellcheck="false" autocomplete="off" />
    </label>
    <label>
      User
      <input type="text" bind:value={user} placeholder="its rpcuser" spellcheck="false" autocomplete="off" />
    </label>
    <label>
      Password
      <input type="password" bind:value={password} placeholder={login?.has_password ? "saved" : ""} autocomplete="off" />
    </label>
    <button type="submit" disabled={busy}>{busy ? "Checking…" : "Save and check"}</button>
  </form>
  {#if result}<p class={ok ? "hint ok-note" : "soft-error"}>{result}</p>{/if}
</div>
