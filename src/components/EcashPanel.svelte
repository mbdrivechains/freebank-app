<script lang="ts">
  // The eCash tab (v0.2.6). Two wallets of the
  // app's own in the eCash node (BitWindow's, or one run by hand), both from the recovery words:
  // - the main eCash wallet, locked with the wallet passphrase: Receive, Send, and Move into the bidding wallet, each
  //   payment confirmed with the passphrase (and "Approve sends on my phone" when it's on: PhoneAlerts shows the wait);
  // - the bidding wallet, with no passphrase, so bids can go out unattended: only what is moved in, and Move back.
  import { createEventDispatcher, onDestroy, onMount } from "svelte";
  import QrCode from "./QrCode.svelte";
  import FaucetAsk from "./FaucetAsk.svelte";
  import AddressNote from "./AddressNote.svelte";
  import PathText from "./PathText.svelte";
  import EcashElsewhere from "./EcashElsewhere.svelte";
  import EcashBringIn from "./EcashBringIn.svelte";
  import type { CsvSaved } from "../lib/send";
  import { network } from "../lib/network";
  import { L1_TICKER } from "../lib/brand";
  import { ecxInput, fmtEcx, parseEcx } from "../lib/amount";
  import { node } from "../lib/node";
  import { depositLine } from "../lib/moved";
  import {
    bmmKeyWarningRead,
    bmmSet,
    bmmStatus,
    type BmmStatus,
    ecashBidsWithdrawPrepare,
    ecashBidsWithdrawConfirm,
    ecashConfirm,
    ecashHistory,
    ecashHistoryCsv,
    ecashPrepare,
    ecashReceive,
    ecashSetup,
    ecashStatus,
    type EcashQuote,
    type EcashStatus,
    type EcashTx,
  } from "../lib/ecash";

  const dispatch = createEventDispatcher<{ settings: string }>();

  // Wallet | Bidding (v0.2.6, the UX walk-through).
  let seg: "wallet" | "bidding" = "wallet";
  let loginMore = false;

  let st: EcashStatus | null = null;
  let loading = false;
  let error = "";
  let history: EcashTx[] = [];
  let historyRead = false;

  let setupPass = "";
  let settingUp = false;

  let address = "";
  /** What Copy last put on the clipboard, for its "Copied". */
  let copied = "";
  /** The payment opened in the list: its txid, address and fee. */
  let openTx = "";

  // One payment form at a time: to an address, or into the bidding wallet.
  let mode: "" | "send" | "bids" = "";
  let to = "";
  let amount = "";
  let everything = false;
  let quote: EcashQuote | null = null;
  let pass = "";
  let busy = false;
  let payError = "";
  let sent = "";

  let backBusy = false;
  let backDone = "";
  /** Move back, prepared: what arrives and the fee, before it goes. */
  let backQuote: EcashQuote | null = null;

  // Bidding for FreeBank blocks.
  let bmm: BmmStatus | null = null;
  let bidText = "";
  let capText = "";
  let bmmEdited = false;
  let bmmBusy = false;
  let bmmError = "";
  const OUTCOME: Record<string, string> = {
    live: "waiting for the next eCash block",
    won: "won",
    lost: "went to another bidder",
    replaced: "went to another bidder; its coin went into the next bid",
    rejected: "won, but the FreeBank node refused the block",
    failed: "couldn't be settled",
  };

  const say = (e: unknown) => String(e).replace(/^Error: /, "");
  const coins = (sats: number) => `${fmtEcx(sats)} ${L1_TICKER}`;

  let movedAt: number | null = null;

  async function load() {
    loading = true;
    error = "";
    try {
      st = await ecashStatus();
      // When the FreeBank node last moved to a new chain: deposits from before it went into the old one (v0.7.33). Read
      // before the list, so its first showing has it.
      movedAt = $network.freebank_on ? await node.moved().catch(() => movedAt) : null;
      // "None yet" only from a history that was read: a failed reading leaves it as it was, often empty.
      history =
        st.state === "ready"
          ? await ecashHistory().catch((e) => {
              historyRead = false;
              throw e;
            })
          : [];
      historyRead = true;
      // Bids buy FreeBank blocks: none where FreeBank isn't open (v0.7.5, eCash's mainnet for now).
      if (st.state === "ready" && $network.freebank_on) {
        bmm = await bmmStatus();
        if (!bmmEdited) {
          bidText = ecxInput(bmm.bid);
          capText = ecxInput(bmm.daily_cap);
        }
      }
    } catch (e) {
      error = say(e);
    }
    loading = false;
  }

  let timer: ReturnType<typeof setInterval> | undefined;
  onMount(() => {
    load();
    timer = setInterval(() => !busy && !settingUp && load(), 30_000);
  });
  onDestroy(() => clearInterval(timer));

  async function setup() {
    settingUp = true;
    error = "";
    try {
      st = await ecashSetup(setupPass);
      setupPass = "";
      await load();
    } catch (e) {
      error = say(e);
    }
    settingUp = false;
  }

  async function receive() {
    error = "";
    close();
    sent = "";
    try {
      address = await ecashReceive();
    } catch (e) {
      error = say(e);
    }
  }

  // Payments as a CSV file (v0.6.8), as Home's history exports FreeBank's.
  let exporting = false;
  let csvSaved: CsvSaved | null = null;
  let csvError = "";
  async function exportCsv() {
    exporting = true;
    csvError = "";
    csvSaved = null;
    try {
      csvSaved = await ecashHistoryCsv();
    } catch (e) {
      csvError = say(e);
    }
    exporting = false;
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      copied = text;
      setTimeout(() => (copied = copied === text ? "" : copied), 1500);
    } catch {
      error = "Couldn't copy it; select it and copy it by hand.";
    }
  }

  function open(m: "send" | "bids") {
    mode = m;
    address = "";
    to = "";
    amount = "";
    everything = false;
    quote = null;
    pass = "";
    payError = "";
    sent = "";
  }

  function close() {
    mode = "";
    quote = null;
    pass = "";
  }

  async function prepare() {
    payError = "";
    if (!everything && parseEcx(amount) === null) {
      payError = "Enter an amount in ECX above zero, with at most 8 decimal places.";
      return;
    }
    if (mode === "send" && !to.trim()) {
      payError = "Enter the eCash address to send to.";
      return;
    }
    busy = true;
    try {
      quote = await ecashPrepare(to, everything ? null : amount.trim(), mode === "bids");
    } catch (e) {
      payError = say(e);
    }
    busy = false;
  }

  async function confirm() {
    if (!quote) return;
    busy = true;
    payError = "";
    try {
      sent = await ecashConfirm(quote.id, pass);
      pass = "";
      quote = null;
      mode = "";
      await load();
    } catch (e) {
      payError = say(e);
      // A prepared payment is used once: a failed confirm needs a new one.
      if (!/passphrase/i.test(payError)) quote = null;
    }
    busy = false;
  }

  async function moveBack() {
    backBusy = true;
    backDone = "";
    error = "";
    try {
      backQuote = await ecashBidsWithdrawPrepare(null);
    } catch (e) {
      error = say(e);
    }
    backBusy = false;
  }

  async function moveBackConfirm() {
    if (!backQuote) return;
    backBusy = true;
    error = "";
    try {
      backDone = await ecashBidsWithdrawConfirm(backQuote.id);
      // With nothing left to bid from, bidding goes off rather than waiting on a coin.
      if (bmm?.on) bmm = await bmmSet(false, ecxInput(bmm.bid), ecxInput(bmm.daily_cap));
      await load();
    } catch (e) {
      error = say(e);
    }
    backQuote = null;
    backBusy = false;
  }

  async function keyWarningRead() {
    bmmBusy = true;
    bmmError = "";
    try {
      bmm = await bmmKeyWarningRead();
    } catch (e) {
      bmmError = say(e);
    }
    bmmBusy = false;
  }

  async function saveBmm(on: boolean) {
    bmmBusy = true;
    bmmError = "";
    try {
      bmm = await bmmSet(on, bidText, capText);
      bmmEdited = false;
      bidText = ecxInput(bmm.bid);
      capText = ecxInput(bmm.daily_cap);
    } catch (e) {
      bmmError = say(e);
    }
    bmmBusy = false;
  }

  // A move between the two wallets is one payment, not a send here and a receive there; so is a payment to one of
  // this wallet's own addresses (v0.7.6): the node lists it as a send and a receive of the same amount to the same
  // address.
  type Line = EcashTx & { moved?: "in" | "back" | "self" };
  function merged(list: EcashTx[]): Line[] {
    const out: Line[] = [];
    const other = (w: string) => (w === "main" ? "bids" : "main");
    for (const t of list) {
      const pair = (x: EcashTx) => x.txid === t.txid && x.wallet === other(t.wallet);
      const own = (x: EcashTx, y: EcashTx) =>
        x.txid === y.txid && x.wallet === y.wallet && x.address === y.address && x.sats === -y.sats;
      if (t.category === "receive" && list.some((x) => pair(x) && x.category === "send")) continue;
      if (t.category === "receive" && list.some((x) => x.category === "send" && own(x, t))) continue;
      const moved = t.category === "send" && list.some((x) => pair(x) && x.category === "receive");
      const self = t.category === "send" && list.some((x) => x.category === "receive" && own(x, t));
      out.push(moved ? { ...t, moved: t.wallet === "main" ? "in" : "back" } : self ? { ...t, moved: "self" } : t);
    }
    return out;
  }

  const rowKey = (t: Line) => t.wallet + t.txid + t.category + t.sats;

  /** `moved`: movedAt, passed in so a row's words follow it (Svelte re-reads only what the markup names). */
  function txLine(t: Line, moved: number | null): string {
    const fee = t.fee ? `, fee ${fmtEcx(t.fee)}` : "";
    if (t.moved === "in") return `Moved ${coins(-t.sats)} into the bidding wallet${fee}`;
    if (t.moved === "back") return `Moved ${coins(-t.sats)} back to the main wallet${fee}`;
    if (t.moved === "self") return `Sent ${coins(-t.sats)} to yourself${fee}`;
    // A bid: nothing sent anywhere, the whole bid its fee.
    if (t.wallet === "bids" && t.category === "send" && t.sats === 0) return `Bid for a FreeBank block, ${coins(t.fee)}`;
    if (t.category === "deposit") return depositLine(coins(-t.sats), fee, t.time, moved);
    if (t.category === "deposit_failed") return `Deposit of ${coins(-t.sats)} not sent: another deposit used FreeBank's treasury first, or a coin was spent`;
    if (t.category === "send") return `Sent ${coins(-t.sats)}${fee}`;
    if (t.category === "immature") return `Mined ${coins(t.sats)}, not yet spendable`;
    if (t.category === "generate") return `Mined ${coins(t.sats)}`;
    return `Received ${coins(t.sats)}`;
  }
</script>

<div class="ecash">
  <div class:card={st?.state !== "ready"} class="ec-intro">
    <div class="ec-head">
      <h2>eCash</h2>
      <button class="link-btn" on:click={load} disabled={loading}>{loading ? "Checking…" : "Refresh"}</button>
    </div>
    <p class="muted small">
      Your ECX, kept in your eCash node (BitWindow's, or your own) in wallets of FreeBank's own. Your recovery words
      bring them back too.
    </p>
    {#if error}<p class="soft-error" data-testid="ecash-error">{error}</p>{/if}
    {#if st?.problem}
      <p class="soft-error" data-testid="ecash-problem">
        {st.problem}
        {#if /login|answering|data folder/i.test(st.problem)}
          <button class="link-btn inline" on:click={() => dispatch("settings", "node")}>Open the eCash login</button>
        {/if}
      </p>
    {/if}
    {#if st?.default_login}
      <p class="muted small" data-testid="ecash-default-login">
        Your eCash node uses BitWindow's default login.
        {#if loginMore}
          Any program on this computer can see your eCash wallets' balances and payments with it, but not spend them:
          FreeBank signs every payment itself, and the eCash node holds no keys.
        {:else}
          <button class="link-btn inline" on:click={() => (loginMore = true)}>More</button>
        {/if}
      </p>
    {/if}
  </div>

  {#if st && !st.problem && st.state !== "ready"}
    <div class="card">
      {#if st}
        <h3>{st.state === "missing" ? "Your eCash node doesn't have FreeBank's eCash wallets" : "Set up your eCash wallet"}</h3>
        {#if !st.has_words}
          <p class="muted small">
            FreeBank needs your recovery words saved first:
            <button class="link-btn inline" on:click={() => dispatch("settings", "wallet")}>Settings › Wallet</button>.
          </p>
        {:else}
          <p class="muted small">
            {st.state === "mismatch"
              ? "Your eCash wallet's record doesn't match your recovery words, so FreeBank won't give out its addresses. Set it up again in the eCash tab."
              : st.state === "missing"
              ? "If you changed eCash nodes, set them up again here: they come back from your recovery words, with what they hold."
              : $network.freebank_on
                ? "FreeBank makes two wallets from your recovery words: your eCash wallet, whose payments need your wallet passphrase, and a small bidding wallet for bidding on FreeBank blocks, which pays bids with nobody there. Your eCash node only watches them; FreeBank signs every payment itself."
                : "FreeBank makes your eCash wallet from your recovery words. Your eCash node only watches it; FreeBank signs every payment itself, with your wallet passphrase."}
          </p>
          {#if st.earlier}
            <p class="muted small">
              Wallets FreeBank made for other recovery words stay in your eCash node, watch-only: those words bring them
              back (BIP85 XPRV, index 0, then BIP84).
            </p>
          {/if}
          <form class="field" on:submit|preventDefault={setup}>
            <label class="field-label" for="ec-setup-pass">Wallet passphrase</label>
            <input id="ec-setup-pass" type="password" bind:value={setupPass} autocomplete="current-password" />
            <div class="row-actions">
              <button type="submit" disabled={settingUp || !setupPass} data-testid="ecash-setup">
                {settingUp ? "Setting up… (this can take a minute)" : "Set up"}
              </button>
            </div>
          </form>
        {/if}
      {/if}
    </div>
  {/if}

  {#if st?.state === "ready" && st.main && st.bids}
    <!-- Where FreeBank isn't open there's only the wallet: no segments (a lone "Wallet" tab read as a button). -->
    {#if $network.freebank_on}
      <nav class="segments" aria-label="eCash">
        <button class:active={seg === "wallet"} on:click={() => (seg = "wallet")}>Wallet</button>
        <button class:active={seg === "bidding"} on:click={() => (seg = "bidding")}>Bidding</button>
      </nav>
    {/if}
    {#if seg === "wallet"}
    <div class="card" data-testid="ecash-main">
      <h3>eCash wallet</h3>
      <p class="ec-balance">{coins(st.main.trusted)}</p>
      {#if st.main.pending}<p class="muted small">{coins(st.main.pending)} on its way</p>{/if}
      {#if st.main.trusted + st.main.pending === 0 && st.bids.trusted === 0}
        <p class="small" data-testid="ecash-start">
          {#if $network.faucet}
            Start by receiving ECX: Receive gives your address and has Get {$network.name} coins.
          {:else}
            Start by receiving ECX: Receive gives your address, and BitWindow or any eCash wallet can send to it.
          {/if}
        </p>
      {/if}
      {#if sent}
        <p class="small" data-testid="ecash-sent">Sent. Transaction ID:</p>
        <p class="mono small ec-txid">{sent}</p>
        <button class="link-btn" on:click={() => copy(sent)}>{copied === sent ? "Copied" : "Copy"}</button>
      {/if}
      <div class="home-actions">
        <button on:click={receive}>Receive</button>
        <button class:active={mode === "send"} on:click={() => open("send")}>Send</button>
        {#if $network.freebank_on}<button class:active={mode === "bids"} on:click={() => open("bids")} title="Move ECX into the bidding wallet">To bidding</button>{/if}
      </div>

      {#if $network.freebank_on}
      <p class="muted small">
        ECX and sECX are worth the same: a deposit turns ECX into sECX one for one, from this wallet (Home › Deposit),
        and a withdrawal turns it back (Home › Withdraw).
      </p>
      {/if}
      {#if address}
        <div class="ec-receive">
          <QrCode text={address} size={180} />
          <p class="mono small ec-addr">{address}</p>
          <button class="link-btn" on:click={() => copy(address)}>{copied === address ? "Copied" : "Copy"}</button>
        </div>
        <AddressNote {address} kind="ecash" />
        {#if $network.faucet}<FaucetAsk {address} coin="ECX" />{/if}
      {/if}

      {#if mode}
        <div class="ec-pay" data-testid="ecash-pay">
          <h4>{mode === "send" ? "Send ECX" : "Move into the bidding wallet"}</h4>
          {#if !quote}
            {#if mode === "send"}
              <div class="field">
                <label class="field-label" for="ec-to">To (eCash address)</label>
                <input id="ec-to" type="text" bind:value={to} spellcheck="false" autocomplete="off" />
              </div>
            {/if}
            <div class="field">
              <label class="field-label" for="ec-amount">Amount (ECX)</label>
              <input id="ec-amount" type="text" bind:value={amount} disabled={everything} inputmode="decimal" />
              <label class="small"><input type="checkbox" bind:checked={everything} /> All of it, less the fee</label>
            </div>
            {#if payError}<p class="soft-error">{payError}</p>{/if}
            <div class="row-actions">
              <button class="secondary" on:click={close}>Cancel</button>
              <button on:click={prepare} disabled={busy}>{busy ? "Working out the fee…" : "Next"}</button>
            </div>
          {:else}
            <p class="small">
              {quote.to_bids ? "Into the bidding wallet" : "To"} <span class="mono">{quote.address}</span>
            </p>
            <p class="small">{coins(quote.sats)} arrives; fee {fmtEcx(quote.fee)}; {coins(quote.total)} leaves this wallet.</p>
            {#if quote.to_bids}
              <p class="muted small">The bidding wallet's key is kept on this computer so bids can go out with nobody there: someone who gets into your account here could spend it.</p>
            {/if}
            <form class="field" on:submit|preventDefault={confirm}>
              <label class="field-label" for="ec-pass">Wallet passphrase</label>
              <input id="ec-pass" type="password" bind:value={pass} autocomplete="current-password" />
              {#if payError}<p class="soft-error">{payError}</p>{/if}
              <div class="row-actions">
                <button type="button" class="secondary" on:click={close}>Cancel</button>
                <button type="submit" disabled={busy || !pass} data-testid="ecash-confirm">
                  {busy ? "Sending…" : quote.to_bids ? "Move it" : "Send"}
                </button>
              </div>
            </form>
          {/if}
        </div>
      {/if}
    </div>

    <div class="card">
      <div class="ec-pay-head">
        <h3>Payments</h3>
        {#if history.length}
          <button type="button" class="link-btn" on:click={exportCsv} disabled={exporting} data-testid="ecash-export">{exporting ? "Exporting…" : "Export CSV"}</button>
        {/if}
      </div>
      {#if csvSaved}
        <p class="hint ec-saved" data-testid="ecash-export-saved">
          Saved {csvSaved.rows.toLocaleString()} payment{csvSaved.rows === 1 ? "" : "s"} to <span class="mono"><PathText path={csvSaved.path} /></span>
        </p>
      {/if}
      {#if csvError}<p class="soft-error">{csvError}</p>{/if}
      {#if history.length === 0}
        {#if historyRead}<p class="muted small">None yet.</p>{/if}
      {:else}
        <ul class="ec-history">
          {#each merged(history).slice(0, 50) as t (rowKey(t))}
            <li>
              <span class="ec-tag">{t.moved && t.moved !== "self" ? "Move" : t.category.startsWith("deposit") ? "Deposit" : t.wallet === "bids" ? "Bidding" : "eCash"}</span>
              <span>{txLine(t, movedAt)}</span>
              <span class="muted small">
                {t.confirmations > 0 ? `${t.confirmations} confirmation${t.confirmations === 1 ? "" : "s"}` : t.confirmations < 0 ? "won't confirm" : "unconfirmed"}
              </span>
              <button class="link-btn small" on:click={() => (openTx = openTx === rowKey(t) ? "" : rowKey(t))} data-testid="ecash-tx-details">
                {openTx === rowKey(t) ? "Hide" : "Details"}
              </button>
              {#if openTx === rowKey(t)}
                <dl class="ec-tx">
                  <div>
                    <dt>Transaction ID</dt>
                    <dd><span class="mono ec-txid">{t.txid}</span> <button class="link-btn" on:click={() => copy(t.txid)}>{copied === t.txid ? "Copied" : "Copy"}</button></dd>
                  </div>
                  {#if t.address}
                    <div>
                      <dt>Address</dt>
                      <dd><span class="mono ec-txid">{t.address}</span> <button class="link-btn" on:click={() => copy(t.address ?? "")}>{copied === t.address ? "Copied" : "Copy"}</button></dd>
                    </div>
                  {/if}
                  {#if t.time}<div><dt>Time</dt><dd>{new Date(t.time * 1000).toLocaleString()}</dd></div>{/if}
                </dl>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </div>
    <EcashElsewhere />
    <EcashBringIn on:moved={load} />
    {:else}
    <div class="card" data-testid="ecash-bids">
      <h3>Bidding wallet</h3>
      <p class="ec-balance">{coins(st.bids.trusted)}</p>
      {#if st.bids.pending}<p class="muted small">{coins(st.bids.pending)} on its way</p>{/if}
      <p class="muted small">
        Bids for FreeBank blocks are paid from here, with nobody there to type a passphrase. Keep in it only what you
        mean to bid.
      </p>
      {#if backDone}
        <p class="small">Moved back. Transaction ID:</p>
        <p class="mono small ec-txid">{backDone}</p>
        <button class="link-btn" on:click={() => copy(backDone)}>{copied === backDone ? "Copied" : "Copy"}</button>
      {/if}
      {#if backQuote}
        <p class="small" data-testid="ecash-back-quote">
          {coins(backQuote.sats)} goes back to your main wallet; fee {fmtEcx(backQuote.fee)}.{bmm?.on ? " Bidding turns off too." : ""}
        </p>
        <div class="row-actions">
          <button on:click={moveBackConfirm} disabled={backBusy}>{backBusy ? "Moving…" : "Move back"}</button>
          <button class="secondary" on:click={() => (backQuote = null)} disabled={backBusy}>Cancel</button>
        </div>
      {:else}
        <div class="row-actions">
          <button class="secondary" on:click={moveBack} disabled={backBusy || st.bids.trusted === 0}>
            {backBusy ? "Working it out…" : "Move it all back"}
          </button>
        </div>
      {/if}

      {#if bmm}
        <div class="ec-bmm" data-testid="ecash-bmm">
          <h4>Bid for FreeBank blocks</h4>
          <p class="muted small">
            On each new eCash block, FreeBank bids for the next FreeBank block from this wallet. A winning bid goes to
            the eCash miner, and the FreeBank block it wins pays your FreeBank wallet that block's fees, if any. A losing bid costs nothing.
          </p>
          {#if bmm.key_warning}
            <div class="ec-key-warning" data-testid="ecash-bmm-key-warning">
              <p class="soft-error">{bmm.key_warning}</p>
              <button class="secondary" on:click={keyWarningRead} disabled={bmmBusy}>I've read this</button>
            </div>
          {/if}
          <div class="ec-bmm-fields">
            <div class="field">
              <label class="field-label" for="ec-bid">Bid per block (ECX)</label>
              <input id="ec-bid" type="text" bind:value={bidText} on:input={() => (bmmEdited = true)} inputmode="decimal" />
            </div>
            <div class="field">
              <label class="field-label" for="ec-cap">At most per day (ECX)</label>
              <input id="ec-cap" type="text" bind:value={capText} on:input={() => (bmmEdited = true)} inputmode="decimal" />
            </div>
          </div>
          {#if st.bids.trusted === 0 && !bmm.on}
            <p class="small">First move some ECX into this wallet: Wallet › To bidding.</p>
          {/if}
          <p class="small" data-testid="ecash-bmm-state">
            {#if bmm.on}
              On. {fmtEcx(bmm.spent_today)} of {fmtEcx(bmm.daily_cap)} ECX bid today; {bmm.won_today}
              {bmm.won_today === 1 ? "block" : "blocks"} won.
            {:else}
              Off.
            {/if}
          </p>
          {#if bmm.on && bmm.last}<p class="muted small">{bmm.last[1]}</p>{/if}
          {#if bmmError}<p class="soft-error">{bmmError}</p>{/if}
          <div class="row-actions">
            {#if bmm.on}
              <button class="secondary" on:click={() => saveBmm(false)} disabled={bmmBusy}>Turn off</button>
              <button on:click={() => saveBmm(true)} disabled={bmmBusy || !bmmEdited}>Save</button>
            {:else}
              <button class:secondary={st.bids.trusted === 0} on:click={() => saveBmm(true)} disabled={bmmBusy} data-testid="ecash-bmm-on">Turn on</button>
            {/if}
          </div>
          {#if bmm.rounds.length}
            <ul class="ec-history">
              {#each bmm.rounds.slice(0, 10) as r (r.txid)}
                <li>
                  <span>Block {r.height}</span>
                  <span>{OUTCOME[r.outcome] ?? r.outcome}</span>
                  <span class="muted small">{fmtEcx(r.fee)} ECX</span>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </div>

    {/if}
  {/if}
</div>

<style>
  .ec-saved {
    margin-bottom: 10px;
  }
  .ec-pay-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
  }
  .ecash {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .ec-intro:not(.card) {
    padding: 0 4px;
  }
  .ec-intro:not(.card) h2 {
    font-size: 17px;
    margin: 0;
  }
  .ec-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }
  .ec-balance {
    font-size: 24px;
    font-weight: 600;
    margin: 4px 0;
  }
  .ec-receive {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    margin-top: 12px;
  }
  .ec-addr {
    word-break: break-all;
  }
  .ec-pay {
    margin-top: 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .ec-bmm {
    margin-top: 16px;
    padding-top: 12px;
    border-top: 1px solid var(--border-color, #333);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .ec-key-warning {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
  }
  .ec-bmm-fields {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .ec-history {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .ec-history li {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
    align-items: baseline;
  }
  /* Bid rounds: block, outcome, fee in even columns. */
  .ec-bmm .ec-history li {
    display: grid;
    grid-template-columns: 5.5em 1fr auto;
    gap: 10px;
  }
  .ec-txid {
    word-break: break-all;
  }
  .ec-tx {
    flex-basis: 100%;
    margin: 4px 0 0;
    font-size: 13px;
  }
  .ec-tx div {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
  }
  .ec-tx dt {
    min-width: 7.5em;
    color: var(--muted, #8b93a1);
  }
  .ec-tx dd {
    margin: 0;
    flex: 1;
    min-width: 0;
  }
  .ec-tag {
    font-size: 12px;
    font-weight: 600;
    padding: 1px 6px;
    border-radius: 4px;
    border: 1px solid var(--border-color, #ccc);
  }
</style>
