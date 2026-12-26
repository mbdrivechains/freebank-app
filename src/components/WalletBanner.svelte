<script lang="ts">
  // On Home, the one thing the wallet needs next, until it is done (desktop only):
  //   restored, and not yet fully scanned (v0.7.30) → its balance may be missing coins (never shown as current)
  //   no passphrase yet (every v0.1.1 install) → Protect my wallet
  //   FreeBank's recovery words don't cover it → Set up recovery words
  //   the words aren't written down and checked → Check my words
  //   coins still on older addresses → Move my coins
  //   no backup since the wallet got its seed → Back up now (this one can be put off)
  import { onMount } from "svelte";
  import Answer from "./Answer.svelte";
  import BackupSaved from "./BackupSaved.svelte";
  import { api } from "../lib/api";
  import { fmtEcx } from "../lib/amount";
  import { BASE_TICKER } from "../lib/brand";
  import { nice } from "../lib/errors";
  import { bannerAsksPassphrase, loadProtection, loadProtectionAfterBackup, openWalletFlow, protection, walletSeed, UNSCANNED_LINE, UNSCANNED_TITLE, type MovePlan, type SavedBackup } from "../lib/walletSeed";

  const desktop = !api.isPWA();
  let plan: MovePlan | null = null;
  let backingUp = false;
  let saved: SavedBackup[] = [];
  let backupError = "";
  let later = false;

  onMount(() => {
    if (desktop) loadProtection();
  });

  // Coins on older addresses matter once the wallet is protected; asked again whenever the state changes.
  $: if (desktop && $protection?.protected && $protection.words_confirmed) loadPlan();
  async function loadPlan() {
    plan = await walletSeed.movePlan().catch(() => null);
  }

  async function backup() {
    backingUp = true;
    backupError = "";
    try {
      saved = await walletSeed.backupNow();
      await loadProtectionAfterBackup();
    } catch (e) {
      backupError = nice(e);
    }
    backingUp = false;
  }
</script>

{#if desktop && $protection}
  {@const p = $protection}
  {#if p.unscanned}
    <div class="wb wb-warn" role="alert" data-testid="wallet-unscanned">
      <strong>{UNSCANNED_TITLE}</strong>
      <span>{UNSCANNED_LINE}</span>
      {#if !p.protected}<button on:click={() => openWalletFlow({ kind: "protect" })}>Set up recovery words</button>{/if}
    </div>
  {:else if $bannerAsksPassphrase}
    <div class="wb wb-warn" role="alert">
      <strong>Your wallet has no passphrase</strong>
      <span>Anyone who can read this computer's files can spend its coins. Choose a passphrase and get your recovery words.</span>
      <button on:click={() => openWalletFlow({ kind: "protect" })}>Protect my wallet</button>
    </div>
  {:else if p.app_seed !== "matches"}
    <div class="wb wb-warn">
      <strong>Set up your recovery words</strong>
      <span>
        {p.app_seed === "other"
          ? "FreeBank's recovery words don't cover this wallet."
          : "This wallet has no recovery words yet."} Without them, losing this computer or the wallet file loses its coins.
      </span>
      <button on:click={() => openWalletFlow({ kind: "protect" })}>Set up recovery words</button>
    </div>
  {:else if !p.words_confirmed}
    <div class="wb">
      <strong>Check your recovery words</strong>
      <span>Make sure your paper copy is right: FreeBank shows the words again and asks for three of them.</span>
      <button on:click={() => openWalletFlow({ kind: "confirm-words" })}>Check my words</button>
    </div>
  {:else if plan && plan.coins > 0}
    <div class="wb">
      <strong>Move your coins to your recovery words</strong>
      <span>{fmtEcx(plan.total_sats)} {BASE_TICKER} sits on addresses from before your recovery words, which don't cover it.</span>
      <button on:click={() => openWalletFlow({ kind: "move" })}>Move my coins…</button>
    </div>
  {:else if p.backup_due && !later}
    <div class="wb wb-quiet">
      <strong>Keep a backup file too</strong>
      {#if p.backup_old_lock}
        <span>Your last backup is from before FreeBank locked your wallet with your recovery words: anyone who gets a copy of it can open it by guessing your passphrase. Back up again: a new backup opens only with your recovery words, anywhere but this computer.</span>
      {:else}
        <span>Your recovery words bring back your coins. A backup file also keeps your notes, labels and history, and there's none since your wallet got its words.</span>
      {/if}
      <BackupSaved {saved} />
      <Answer bind:message={backupError} inline />
      <div class="wb-actions">
        <button class="secondary" on:click={backup} disabled={backingUp}>{backingUp ? "Backing up…" : "Back up now"}</button>
        <button class="ghost" on:click={() => (later = true)} disabled={backingUp}>Later</button>
      </div>
    </div>
  {:else if saved.length}
    <!-- The box above goes once the backup counts; what it saved stays until OK (ux, v0.7.20). -->
    <div class="wb wb-quiet">
      <strong>Backed up</strong>
      <BackupSaved {saved} />
      <div class="wb-actions">
        <button class="ghost" on:click={() => (saved = [])}>OK</button>
      </div>
    </div>
  {/if}
{/if}

<style>
  .wb {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-bottom: 14px;
    padding: 12px 14px;
    border-radius: 12px;
    border: 1px solid rgba(217, 164, 65, 0.35);
    background: var(--accent-tint);
    font-size: 13.5px;
    line-height: 1.45;
    color: var(--text-secondary);
  }
  .wb strong {
    color: var(--text-color);
    font-size: 14.5px;
  }
  .wb-warn {
    border-color: rgba(229, 116, 106, 0.4);
    background: rgba(229, 116, 106, 0.08);
  }
  .wb-quiet {
    border-color: var(--border-color);
    background: var(--bg-secondary);
  }
  .wb button {
    align-self: flex-start;
    font-size: 13.5px;
    padding: 8px 16px;
  }
  .wb-actions {
    display: flex;
    gap: 8px;
  }
</style>
