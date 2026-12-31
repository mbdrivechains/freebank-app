<script lang="ts">
  // Credit (v0.2.6, the UX walk-through's structure): Notes | Houses | Pools | Bills, one tab with four segments, what a
  // holder needs first and the issuer's forms folded under "House tools". Moved here from App.svelte as it was, then
  // reorganised.
  import { R1_HOUSE, R4_POOL, R5_BILL } from "../lib/notice";
  import { onMount } from "svelte";
  import { get } from "svelte/store";
  import {
    api,
    fbCall,
    houseType,
    type Bill,
    type FailedClaim,
    type House,
    type HouseMember,
    type HouseType,
    type LpHolding,
    type NoteHolding,
    type NettingAnswer,
    type Pool,
  } from "../lib/api";
  import { nettingStep, roundHexFrom, type NettingRound } from "../lib/netting";
  import { BASE_TICKER } from "../lib/brand";
  import { network } from "../lib/network";
  import { canClaimBond } from "../lib/bills";
  import { goTo, waysOpen } from "../lib/ways";
  import { ECX_PROBLEM, fmtEcx, parseEcx } from "../lib/amount";
  import {
    billArg,
    billUnits,
    detectNoteUnit,
    disclosure,
    getHouseCapital,
    houseCard,
    noteAmounts,
    noteUnit,
    notePoolsOpen,
    overdueWords,
    payoutWords,
    pct1,
    rateWords,
    ATTEST_SECX_LINE,
    attestWhat,
    redeemFromWords,
    statusWords,
    type HouseCard,
  } from "../lib/grams";
  import { NOT_ANSWERING, nice, nodeAway, onNodeBack, toShow } from "../lib/errors";
  import { isTillCap, plainSplit, tillCapWhy } from "../lib/tillcap";
  import { walletLocked, withUnlock } from "../lib/wallet";
  import { showReceipt } from "../lib/receipts";
  import Notice from "./Notice.svelte";
  import Answer from "./Answer.svelte";
  import NoteChanger from "./NoteChanger.svelte";
  import { lockHexFrom, parseKeysetFile, saveFloat, savedFloat, type MintKeyset } from "../lib/tokenhouse";

  /** The wallet's spendable sECX, sats (for "you need coins first"). */
  export let balance = 0;
  /** The node's block height (bills' maturity in days). */
  export let height = 0;
  /** The node is still catching up: "no houses yet" would mislead (v0.2.6, the walk-through). */
  export let syncing = false;

  // FreeBank blocks follow eCash's, about 144 a day.
  function days(blocks: number): string {
    const d = blocks / 144;
    if (d < 1) {
      const h = Math.max(1, Math.round(d * 24));
      return `${h} hour${h === 1 ? "" : "s"}`;
    }
    const n = d < 10 ? d.toFixed(1).replace(/\.0$/, "") : String(Math.round(d));
    return `${n} day${n === "1" ? "" : "s"}`;
  }
  /** A house by its name in receipts, prompts and buttons, as the rate's receipt has it (ux, v0.7.18: the mint's said
   *  "House #1" where the rate's said "uxpaid"); its number when the list hasn't loaded. */
  function houseWord(id: number | string): string {
    const n = Number(id);
    return houses.find((h) => h.id === n)?.classid ?? `House #${n}`;
  }
  // A house by name, as the Houses segment lists it.
  function nameOf(list: House[], id: number): string {
    const h = list.find((x) => x.id === id);
    return h ? `${h.classid} · #${id}` : `House #${id}`;
  }

  // Older nodes (before v0.2.19) list notes, pool shares and bills only with the wallet unlocked: one unlock reads
  // all three (the walk-through found a card and an unlock per segment).
  async function unlockAll() {
    const r = await unlockToRead(
      async () => [await api.listMyNotes(), await api.listMyLp(), await api.listMyBills()] as const,
      "see your notes, pool shares and bills",
    );
    if (r) {
      [notes, myLp, bills] = r;
      locked = { notes: false, lp: false, bills: false };
    }
  }

  type Seg = "notes" | "houses" | "pools" | "bills";
  const SEGS: [Seg, string][] = [["notes", "Notes"], ["houses", "Houses"], ["pools", "Pools"], ["bills", "Bills"]];
  let seg: Seg = "notes";
  // What a click on this tab got: under the row that asked, in the click's words (lib/errors.ts answer).
  let error = "";
  // What a reading of a segment's lists got: at the top, and aside while the node is away (lib/errors.ts toShow).
  let readError = "";
  // A segment's Refresh is a click: its reading's failure answers it under its row, as any click's does. A reading the
  // tab made by itself (opening a segment, the node back) keeps to readError.
  function reading(click: boolean) {
    readError = "";
    if (click) error = "";
  }
  function readFailed(e: unknown, click: boolean) {
    if (click) error = nice(e);
    else readError = nice(e);
  }
  // A reading that failed leaves its list as it was, often empty, and "none yet" would then say what nobody could ask.
  // A list says it has none only once a reading of it has worked, and never while the node is away (lib/errors.ts).
  let unread = { notes: false, houses: false, pools: false, bills: false, members: false };
  const failed = (k: keyof typeof unread) => (e: unknown): never => {
    unread[k] = true;
    throw e;
  };
  $: said = (k: keyof typeof unread) => !unread[k] && !$nodeAway;
  // A refusal shows under the button that asked for it, not in the notice at the top of the tab, which can be three
  // screens up (ux's FRICTION 110). Each click on a button of this tab notes the button's row. An error set within
  // NEAR_MS of it goes after that row; any other error goes at the top, as before.
  const NEAR_MS = 10 * 60_000;
  let firstMark: HTMLElement;
  let lastMark: HTMLElement;
  let nearRow: Element | null = null;
  let nearAt = 0;
  function noteRow(e: Event) {
    const b = (e.target as Element | null)?.closest?.("button");
    if (!b || !firstMark || !lastMark || b.closest('[role="dialog"], .notice, nav.segments')) return;
    const mine =
      firstMark.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING &&
      lastMark.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_PRECEDING;
    if (!mine || !b.parentElement) return;
    nearRow = b.parentElement;
    nearAt = Date.now();
  }
  function placeNear(node: HTMLElement) {
    const row = nearRow;
    if (!row || !row.isConnected || Date.now() - nearAt > NEAR_MS) return;
    row.insertAdjacentElement("afterend", node);
    node.style.marginTop = "10px";
    node.scrollIntoView?.({ block: "nearest" });
  }
  $: NEED_COINS = $network.faucet
    ? `You need FreeBank coins first: Home › Receive › Get ${$network.name} coins brings some.`
    : "You need FreeBank coins first: Home › Deposit brings them in from eCash.";

  // "Ways to use FreeBank" asked for a segment (App has switched to Credit): open it, then clear the request. A
  // request made from another tab is taken when this mounts, which would otherwise open Notes over it.
  let mounted = false;
  function takeRequest(): Seg | null {
    const t = get(goTo);
    if (!t || t.view !== "credit" || !t.seg) return null;
    goTo.set(null);
    return t.seg;
  }
  $: if (mounted && $goTo) {
    const s = takeRequest();
    if (s) open(s);
  }

  function open(s: Seg) {
    seg = s;
    error = "";
    readError = "";
    detectNoteUnit();
    if (s === "notes") { loadNotes(); loadHouses(); checkNodeVersion(); }
    else if (s === "houses") loadHouses();
    else if (s === "pools") { loadHouses().then(() => { if ($noteUnit === "sat" || $notePoolsOpen) loadPools(); }); }
    else { loadBills(); loadNotes(); loadHouses(); checkNodeVersion(); }
  }
  onMount(() => {
    mounted = true;
    open(takeRequest() ?? "notes");
  });
  // The node answers again after it was away: this segment reads again, unless another error is up.
  const stale = (m: string) => !m || m === NOT_ANSWERING;
  onMount(() =>
    onNodeBack(() => {
      if (stale(error) && stale(readError)) open(seg);
    }),
  );

  // Notes (M1)
  let notes: NoteHolding[] = [];
  let notesLoading = false;
  let mintHouseId = "";
  let mintUnits = "";
  let mintTo = "";
  let action: { type: "send" | "redeem" | "demand"; houseId: number } | null = null;
  let actionUnits = "";
  let actionAddress = "";
  let actionBusy = false;
  // v0.7.5: a demand the house leaves unpaid for its window can be protested, which starts its cure (7 days to pay or
  // suspend payment, else it fails; once in any 180 days). The window is the node's nDemandWindow: 1008 blocks, about a
  // week, on easynet and mainnet (not reported by the node, so kept here).
  const DEMAND_WINDOW = 1008;
  /** How long a failed house's notes can be claimed: the node's nInsolventClaimWindow, 105,120 blocks (about 2 years). */
  const CLAIM_WINDOW = 105_120;
  const demandDue = (n: NoteHolding) => (n.oldest_demand_height ? n.oldest_demand_height + DEMAND_WINDOW : null);
  const unprotested = (n: NoteHolding) => Math.max(0, (n.preauth_units ?? 0) - (n.protested_units ?? 0));
  $: protestable = (n: NoteHolding) => {
    const due = demandDue(n);
    return (n.house_status === "o" || n.house_status === "s") && unprotested(n) > 0 && due !== null && height > due;
  };
  let protestBusy: number | null = null;

  async function doProtest(houseId: number) {
    protestBusy = houseId;
    error = "";
    try {
      const txid = await withUnlock(() => api.protestNote(houseId), { what: `protest the unpaid demand on ${nameOf(houses, houseId)}` });
      // Legal (11-09): no days promised here: a protest can join a running cure, or fail the house at once.
      showReceipt({ txid, what: `Protested the unpaid demand on ${nameOf(houses, houseId)} notes. Once this is in a block, the note card shows the house's deadline to pay or suspend payment, or that it has failed.` });
      await loadNotes();
    } catch (e) {
      error = nice(e);
    }
    protestBusy = null;
  }

  // Node v1.2.8 (TG-2): a failed house pays out once its loan book is empty. The app claims with clearbills off, so a
  // ready bill is never collected behind the claim's back: the node names it, and Collect is a step of its own (its
  // own fee, and its own "Approve sends on my phone" check). `collectFirst` is that bill, by house.
  let collectFirst: Record<number, number> = {};
  // The family rules (node v1.2.12): a claim on a failed house only burns the notes and registers them; a collect,
  // which anyone may send, pays registered claims from the escrow at amounts fixed once for every claim. The payout
  // waits on the loan book, so under these rules the bill above stops the collect, not the claim. `familyFrom` is the
  // first height they apply at (null: never on this network).
  let familyFrom: number | null = null;
  $: twoStep = familyFrom !== null && height + 1 >= familyFrom;
  // This wallet's unpaid registered claims, by failed house: getfailedclaims' unpaid ones whose payout address is one
  // of this wallet's (a claim made here pays a new address of this wallet), so they come back after a reinstall too.
  let myClaims: Record<number, FailedClaim[]> = {};
  const mine = new Map<string, boolean>();
  let claimsRead = 0;
  // Claims whose collect this screen sent, by key: the height then. They read as being paid, without Collect, until a
  // block shows them paid; still unpaid 3 blocks on (the collect never made a block), Collect comes back.
  let collecting: Record<string, number> = {};
  const collectingAt = (c: FailedClaim, sent: Record<string, number>, h: number) => sent[c.claim] !== undefined && h < sent[c.claim] + 3;
  const isCollecting = (c: FailedClaim) => collectingAt(c, collecting, height);
  // While claims are listed, or for 3 blocks after this screen registered one, each new block reads them again: a
  // registered claim shows, and a paid one leaves, without a Refresh.
  let claimsAt = 0;
  let claimSentAt: number | null = null;
  $: if (height !== claimsAt && (Object.keys(myClaims).length > 0 || (claimSentAt !== null && height < claimSentAt + 3))) {
    claimsAt = height;
    loadClaims();
  }
  async function loadClaims() {
    const run = ++claimsRead;
    // Read here, not from twoStep: a reactive value catches up only after this call (checkNodeVersion sets familyFrom
    // just before it).
    if (familyFrom === null || height + 1 < familyFrom) {
      myClaims = {};
      return;
    }
    const out: Record<number, FailedClaim[]> = {};
    for (const h of houses.filter((x) => x.effective_status === "insolvent")) {
      try {
        // The first 1,000 in key order: a collect takes at most 100 at a time.
        const r = await api.getFailedClaims(h.id);
        const ours: FailedClaim[] = [];
        for (const c of r.list.filter((c) => c.collectheight === 0)) {
          let m = mine.get(c.payout);
          if (m === undefined) {
            m = await api.isMine(c.payout);
            mine.set(c.payout, m);
          }
          if (m) ours.push(c);
        }
        if (ours.length) out[h.id] = ours;
      } catch {
        // A read that failed leaves the house out until the next refresh.
      }
    }
    if (run !== claimsRead) return;
    myClaims = out;
    const unpaid = new Set(Object.values(out).flat().map((c) => c.claim));
    collecting = Object.fromEntries(Object.entries(collecting).filter(([k]) => unpaid.has(k)));
  }
  function claimsWords(cs: FailedClaim[]): string {
    const units = cs.filter((c) => c.kind === "note").reduce((t, c) => t + c.amount, 0);
    return `${cs.length === 1 ? "1 claim" : `${cs.length} claims`}${units > 0 ? ` for ${A.fmt(units)} of notes` : ""}`;
  }
  // What the claims pay, once the house's amounts are fixed: each entitlement less its relayer's share (none for a claim
  // made here).
  function claimsPay(cs: FailedClaim[]): number | null {
    if (cs.some((c) => c.entitlement === undefined)) return null;
    return cs.reduce((t, c) => t + (c.entitlement ?? 0) - Math.floor(((c.entitlement ?? 0) * c.feebps) / 10_000), 0);
  }

  async function doClaim(houseId: number, units: number) {
    protestBusy = houseId;
    error = "";
    try {
      const { txid } = await withUnlock(() => api.claimNote(houseId, units, 0.001, nodeAtLeast(1, 2, 8) ? false : undefined), {
        what: `claim on ${nameOf(houses, houseId)}`,
      });
      if (twoStep) {
        claimSentAt = height;
        showReceipt({ txid, what: `Your ${A.fmt(units)} of ${nameOf(houses, houseId)} notes were burned and your claim registered. Once this is in a block, Collect under "Your claims on failed houses" pays it from the house's escrow` });
      } else {
        showReceipt({ txid, what: `Your ${A.fmt(units)} of ${nameOf(houses, houseId)} notes were burned for their share of what the chain seized from the house` });
        const { [houseId]: _, ...rest } = collectFirst;
        collectFirst = rest;
      }
      await loadNotes();
    } catch (e) {
      const ready = /Bill (\d+) is ready to clear from the failed house's loan book/.exec(String(e));
      if (ready) collectFirst = { ...collectFirst, [houseId]: Number(ready[1]) };
      error = nice(e);
      if (/sum exactly/.test(error))
        error =
          "A claim takes whole note coins adding up to exactly that amount, held at one of your addresses. Gather them " +
          "first (Send, with the address left empty), then claim once that's in a block.";
    }
    protestBusy = null;
  }

  async function doCollectFirst(houseId: number) {
    const id = collectFirst[houseId];
    if (!id) return;
    protestBusy = houseId;
    error = "";
    try {
      const txid = await withUnlock(() => api.claimBillEscrow(id), { what: `collect Bill #${id} into the failed house's escrow` });
      showReceipt({ txid, what: `Collected Bill #${id} into ${nameOf(houses, houseId)}'s escrow. ${twoStep ? "Collect your claims" : "Claim your notes"} once this is in a block` });
      const { [houseId]: _, ...rest } = collectFirst;
      collectFirst = rest;
    } catch (e) {
      error = nice(e);
    }
    protestBusy = null;
  }

  // The family rules: pay this wallet's registered claims at a failed house (up to 100 a time, the oldest first).
  async function doCollect(houseId: number) {
    const keys = (myClaims[houseId] ?? []).filter((c) => !isCollecting(c)).slice(0, 100).map((c) => c.claim);
    if (!keys.length) return;
    protestBusy = houseId;
    error = "";
    try {
      const r = await withUnlock(() => api.collectClaims(houseId, keys), { what: `collect your claims on ${nameOf(houses, houseId)}` });
      const n = r.collected === 1 ? "your claim" : `${r.collected} of your claims`;
      showReceipt({ txid: r.txid, what: `Collected ${n} on ${nameOf(houses, houseId)}: ${fmtEcx(Math.round(r.paid * 100_000_000))} ${BASE_TICKER} from its escrow to this wallet` });
      collecting = { ...collecting, ...Object.fromEntries(keys.map((k) => [k, height])) };
      const { [houseId]: _, ...rest } = collectFirst;
      collectFirst = rest;
      await loadNotes();
    } catch (e) {
      const ready = /Bill (\d+) is ready to clear from the failed house's loan book/.exec(String(e));
      if (ready) collectFirst = { ...collectFirst, [houseId]: Number(ready[1]) };
      error = nice(e);
    }
    protestBusy = null;
  }
  const STATUS_LABEL: Record<string, string> = {
    o: "Open", s: "Stressed", d: "Suspended", i: "Failed", w: "Wound down",
  };
  // A house's full status name as a badge word (legal: a failed house is never shown as "insolvent").
  const STATUS_WORD: Record<string, string> = {
    open: "open", stressed: "stressed", deferred: "suspended", insolvent: "failed", wounddown: "wound down",
  };

  // A house's type (node v0.2.19): open, members only or redeem only. It takes the list, so it re-renders when the
  // houses arrive after the notes.
  function typeOf(list: House[], id: number | string): HouseType {
    return houseType(list.find((h) => h.id === Number(id)));
  }
  const TYPE_LABEL: Record<HouseType, string> = { open: "", members: "Members only", redeem: "Redeem only" };

  // An address in a receipt's headline; the full one goes in its "To" row.
  function short(a: string): string {
    return a.length > 20 ? `${a.slice(0, 10)}…${a.slice(-6)}` : a;
  }

  // Everything is shown and entered in sECX (no grams until gold is switched
  // on). Note units are base-native, 1 unit = 1 sat of sECX, so a note amount is an sECX amount, and
  // this shows "= 50,000,000 units" under an sECX field once it holds a valid amount.
  function unitsEcho(v: string | number): string {
    const u = A.parse(v);
    return u === null ? "" : A.unit === "mg" ? `= ${u.toLocaleString()} mg` : `= ${u.toLocaleString()} units`;
  }

  // Lists that need the wallet unlocked (listmynotes, listmylp, listmybills): with it locked, the screen says so and
  // offers Unlock (the usual passphrase prompt) instead of the node's "Please enter the wallet passphrase" (found on
  // Xvfb, 2026-10-01).
  let locked = { notes: false, lp: false, bills: false };
  async function unlockToRead<T>(read: () => Promise<T>, what: string): Promise<T | null> {
    try {
      return await withUnlock(read, { what, upfront: true });
    } catch (e) {
      error = nice(e);
      return null;
    }
  }

  async function loadNotes(click = false) {
    notesLoading = true;
    reading(click);
    try {
      notes = await api.listMyNotes().catch(failed("notes"));
      unread.notes = false;
      locked.notes = false;
    } catch (e) {
      if (walletLocked(e)) locked.notes = true;
      else readFailed(e, click);
    }
    notesLoading = false;
    // The cards' figures move with the notes (the walk, 11-08: a mint confirmed but the card kept its old escrow ratio).
    if ($noteUnit === "mg" && houses.length) loadGold();
    loadClaims();
  }

  async function unlockNotes() {
    const n = await unlockToRead(() => api.listMyNotes(), "see your notes");
    if (n) {
      notes = n;
      unread.notes = false;
      locked.notes = false;
    }
  }

  async function doMint() {
    if (!mintHouseId || !mintUnits) return;
    const units = A.parse(mintUnits);
    if (units === null) { error = A.problem; return; }
    const houseId = parseInt(mintHouseId);
    const amount = A.fmt(units);
    const to = mintTo.trim();
    // A redeem-only house reaches a member only by minting to them (node v0.2.19).
    if (!to && typeOf(houses, houseId) === "redeem") { error = "A redeem-only house mints only to a member: enter their address."; return; }
    actionBusy = true;
    error = "";
    try {
      const txid = await withUnlock(() => api.mintNote(houseId, units, to), { what: `mint ${amount} of ${houseWord(houseId)}'s notes` });
      showReceipt({
        txid,
        what: to ? `Minted ${amount} of ${houseWord(houseId)}'s notes to ${short(to)}` : `Minted ${amount} of notes from ${houseWord(houseId)}`,
        rows: to ? [{ label: "To", value: to, mono: true }] : undefined,
      });
      mintUnits = "";
      mintTo = "";
      await loadNotes();
    } catch (e) {
      error = nice(e);
      // Over the till cap: say what this wallet could prove, and whether sECX is only waiting for a block (ux's 107).
      if (isTillCap(String(e))) {
        try {
          const { inBlock, waiting, other } = plainSplit(await fbCall("listunspent", [0]));
          error = tillCapWhy(inBlock, waiting, get(network).block_wait, other);
        } catch {
          // the node's own words stand
        }
      }
    }
    actionBusy = false;
  }

  function startAction(type: "send" | "redeem" | "demand", houseId: number) {
    action = { type, houseId };
    actionAddress = "";
    // A redeem or a demand takes one holder's coins summing exactly to the amount, so start from what can go:
    // everything redeemable now (while suspended, only the demanded notes), or everything not yet demanded.
    const n = notes.find((x) => x.house_id === houseId);
    const units = !n ? 0 : type === "redeem" ? n.redeemable_units ?? n.units : type === "demand" ? n.units - n.demanded_units : 0;
    actionUnits = units > 0 ? A.input(units) : "";
  }

  // The yearly rate on demands queued at a suspended house (node v0.2.18, defer_interest_bps: 1000 = 10%). It takes
  // the list, so the line re-renders when the houses arrive after the notes.
  function queueRate(list: House[], houseId: number): string {
    const bps = list.find((h) => h.id === houseId)?.defer_interest_bps;
    return typeof bps === "number" && bps > 0 ? `${bps / 100}% a year` : "interest";
  }

  async function submitAction() {
    if (!action || !actionUnits) return;
    const units = A.parse(actionUnits);
    if (units === null) { error = A.problem; return; }
    const { type, houseId } = action;
    const amount = A.fmt(units);
    actionBusy = true;
    error = "";
    try {
      if (type === "send") {
        // No address: to one of this wallet's own keys (gathers notes spread over several addresses into one; for a
        // members-only house the node keeps them on a key that is a member).
        const to = typeOf(houses, houseId) === "redeem" ? "" : actionAddress.trim();
        const txid = await withUnlock(() => api.transferNote(houseId, units, to), { what: `send ${amount} of notes` });
        showReceipt(
          to
            ? { txid, what: `Sent ${amount} of ${nameOf(houses, houseId)} notes to ${short(to)}`, rows: [{ label: "To", value: to, mono: true }] }
            : { txid, what: `Moved ${amount} of ${nameOf(houses, houseId)} notes to one of your own addresses` },
        );
      } else if (type === "redeem") {
        const txid = await withUnlock(() => api.redeemNote(houseId, units), { what: `redeem ${amount} of notes` });
        showReceipt({ txid, what: `Redeemed ${amount} of ${nameOf(houses, houseId)} notes` });
      } else {
        const txid = await withUnlock(() => api.demandNote(houseId, units), { what: `lodge a demand on ${amount} of notes` });
        showReceipt({ txid, what: `Lodged a demand on ${amount} of ${nameOf(houses, houseId)} notes` });
      }
      action = null;
      await loadNotes();
    } catch (e) {
      error = nice(e);
      // A redeem or a demand takes one holder's coins summing exactly to the amount (the node: "... sum exactly ...").
      // The walk (11-08): with one 50 g coin a 20 g demand can't work, so "gather them first" didn't fit; say what does.
      if (type !== "send" && /sum exactly/.test(error))
        error =
          "A redeem or a demand takes whole note coins adding up to exactly that amount, and your notes of this house " +
          "don't. Use the full amount you hold, or first move that amount to yourself (Send, with the address left " +
          "empty) to make a coin of that size, then try again once that's in a block." +
          // Node v1.2.6: a redeem spends only notes already in a block (S1X-24), though the list shows ones still waiting.
          (type === "redeem" ? " Notes that reached you in the last few minutes can be redeemed once their block is in." : "");
    }
    actionBusy = false;
  }

  // Houses (M2)
  let houses: House[] = [];
  /** The spread a payout of this house's notes bears now (listhouses' brassagebps, v1.1.0): 0 while it is open; at a
   *  stressed or suspended house with a thin till, redeemed and demanded notes alike (the node's REDEEM). */
  $: spreadOf = (id: number) => houses.find((h) => h.id === id)?.brassagebps ?? 0;
  let housesLoading = false;
  let regName = "";
  let regTier = "0";
  let regEscrow = "";
  /** The node's least pledge per owner (house.h HOUSE_MIN_PLEDGE): 0.1 sECX. */
  const MIN_PLEDGE = 0.1;
  $: regEscrowLow = regEscrow !== "" && regEscrow !== null && Number(regEscrow) < MIN_PLEDGE;
  let regType: HouseType = "open";
  let regBusy = false;
  let attestId = "";
  // A members-only or redeem-only house's member list, open under its row (node v0.2.19).
  let membersOf: number | null = null;
  /** Add and Remove show only once asked for: only the house's own node can change members (the walk-through). */
  let editMembers = false;
  let members: HouseMember[] = [];
  let membersLoading = false;
  let memberAdd = "";

  function pct(bps: number): string {
    return (bps / 100).toFixed(1) + "%";
  }
  function util(h: House): number {
    return h.mintcapunits > 0 ? Math.min(100, (h.mintedunits / h.mintcapunits) * 100) : 0;
  }

  async function loadHouses(click = false) {
    housesLoading = true;
    reading(click);
    try {
      houses = await api.listHouses().catch(failed("houses"));
      unread.houses = false;
    } catch (e) {
      readFailed(e, click);
    }
    housesLoading = false;
    loadClaims();
    if ((await detectNoteUnit()) === "mg") loadGold();
  }

  // Gram notes: note amounts in the node's unit, and each house's card with the disclosure (Gold B, node v1.2.0: its
  // status with the protest, cure or failure, its own rate, its sECX escrow and till as ratios, the overdue bills the
  // chain sees), from gethouse and gethousecapital.
  $: A = noteAmounts($noteUnit);
  let cards: Record<number, HouseCard> = {};
  // A rate this window posted and no block has shown yet (ux, v0.7.19 walk): its card still reads the old rate, so the
  // words say a new one is waiting rather than "too old". It goes once the card's rate is fresh, or after two hours.
  let ratePending: Record<number, number> = {};
  $: for (const id of Object.keys(ratePending).map(Number)) {
    if (cards[id]?.rateFresh || Date.now() - ratePending[id] > 2 * 3600_000) {
      const { [id]: _, ...rest } = ratePending;
      ratePending = rest;
    }
  }
  // The mint form's house can't issue on its card: Mint waits (the node is still the judge once it's enabled).
  $: mintStale = A.unit === "mg" && !!cards[Number(mintHouseId)] && !cards[Number(mintHouseId)].rateFresh;
  // While a rate waits for its block, or Mint waits on a card, each new block reloads the cards: the tab otherwise
  // reloads them only when a section opens, and Mint would stay off after the rate landed.
  let cardsAt = 0;
  $: if (height > cardsAt && (Object.keys(ratePending).length || mintStale)) {
    cardsAt = height;
    loadGold();
  }

  async function loadGold() {
    const next: Record<number, HouseCard> = {};
    for (const h of houses) {
      try {
        next[h.id] = houseCard(h, await getHouseCapital(h.id));
      } catch {
        // A house the node can't describe yet, or a node from before Gold B: no card.
      }
    }
    cards = next;
  }

  async function doRegister() {
    if (!regName || !regEscrow) return;
    const name = regName.trim();
    const escrow = parseFloat(regEscrow);
    regBusy = true;
    error = "";
    try {
      const tier = $noteUnit === "mg" ? 0 : parseInt(regTier);
      const txid = await withUnlock(() => api.registerHouse(name, tier, escrow, 1000, 1, 0.001, regType), {
        what: "charter the house",
      });
      const kind = regType === "open" ? "house" : regType === "members" ? "members-only house" : "redeem-only house";
      showReceipt({ txid, what: `Chartered the ${kind} "${name}" with ${escrow} ${BASE_TICKER} pledged` });
      regName = "";
      regEscrow = "";
      regType = "open";
      await loadHouses();
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  async function showMembers(houseId: number) {
    if (membersOf === houseId) { membersOf = null; return; }
    membersOf = houseId;
    members = [];
    memberAdd = "";
    editMembers = false;
    membersLoading = true;
    try {
      members = await api.listHouseMembers(houseId).catch(failed("members"));
      unread.members = false;
    } catch (e) {
      error = nice(e);
    }
    membersLoading = false;
  }

  // Add the addresses typed (one per line, or separated by spaces or commas), or remove one. The node allows one
  // change per house per block, and only with the house's keys.
  async function changeMembers(houseId: number, add: boolean, addresses: string[]) {
    if (addresses.length === 0) return;
    regBusy = true;
    error = "";
    try {
      const n = addresses.length === 1 ? "1 member" : `${addresses.length} members`;
      const txid = await withUnlock(() => api.changeHouseMembers(houseId, add, addresses), {
        what: `${add ? "add" : "remove"} ${n}`,
      });
      showReceipt({
        txid,
        what: add ? `Added ${n} to ${houseWord(houseId)}` : `Removed ${n} from ${houseWord(houseId)} (in effect 3 blocks after it confirms)`,
      });
      memberAdd = "";
      members = await api.listHouseMembers(houseId).catch(failed("members"));
      unread.members = false;
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  async function doAttest(houseId: number) {
    regBusy = true;
    error = "";
    try {
      const what = attestWhat($noteUnit);
      // The walk (11-08): one op per house per block, so an attestation sent while the house's rate post was still
      // pooled was refused by the node's mempool (house-op-in-mempool), yet the wallet returned a txid and only
      // re-broadcast it half an hour later (freebankd will make attesthouse say "Refused"). Wait for the block first.
      const fresh = await fbCall("listunspent", [0, 0]).catch(() => []);
      if (Array.isArray(fresh) && fresh.length > 0) {
        error =
          "Your wallet has a payment still waiting for a block. One change per house goes in each block, so attest " +
          `once that's in a block (${$network.block_wait}).`;
        regBusy = false;
        return;
      }
      const txid = await withUnlock(() => api.attestHouse(houseId), { what: `attest ${houseWord(houseId)}'s ${what}` });
      showReceipt({ txid, what: `Attested ${houseWord(houseId)}'s ${what}` });
      await loadHouses();
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  // Gold B (node v1.2.0), Run a house: the house posts its own rate in sats a gram (bid: what it pays; ask: what it
  // charges), signed by a rate key its partners register once (sethouseratekey). The node refuses an ask below the bid
  // or more than 2% above it, and a bid that rises more than 25% in 24 hours; issuing needs a rate under 24 hours old.
  let rateHouse = "";
  let rateBid = "";
  let rateAsk = "";
  $: rateBidSats = parseEcx(rateBid);
  $: rateAskSats = parseEcx(rateAsk);
  $: rateProblem =
    !rateBid || !rateAsk
      ? ""
      : !rateBidSats || !rateAskSats
        ? ECX_PROBLEM
        : rateAskSats < rateBidSats
          ? "The ask can't be below the bid."
          : rateAskSats * 10_000 > rateBidSats * 10_200
            ? "The ask can be at most 2% above the bid."
            : "";
  $: rateOk = !!rateHouse && !!rateBidSats && !!rateAskSats && !rateProblem;
  const txOf = (r: unknown) => (typeof r === "string" ? r : String((r as { txid?: unknown })?.txid ?? ""));

  async function doPostRate() {
    const id = parseInt(rateHouse);
    const bid = rateBidSats ?? 0;
    const ask = rateAskSats ?? 0;
    // By its name (ux, 12-03: "post House #5's rate" for a house called uxtwo).
    const who = houses.find((h) => h.id === id)?.classid ?? `House #${id}`;
    regBusy = true;
    error = "";
    try {
      // One unlock for both (the walk, 11-08: two prompts in a row read as a mistake): the rate, or the first time the
      // key that signs the house's rates, after which the rate goes once that is in a block.
      let keyed = false;
      const txid = txOf(
        await withUnlock(
          async () => {
            try {
              return await fbCall("posthouserate", [id, bid, ask]);
            } catch (e) {
              if (!/no rate key/i.test(String(nice(e)))) throw e;
              keyed = true;
              return await fbCall("sethouseratekey", [id]);
            }
          },
          { what: `post ${who}'s rate` },
        ),
      );
      if (!keyed) ratePending = { ...ratePending, [id]: Date.now() };
      showReceipt({
        txid,
        what: keyed
          ? `Set ${who}'s rate key. Post the rate again once that is in a block (${$network.block_wait}).`
          : `Posted ${who}'s rate: it pays ${fmtEcx(bid)} ${BASE_TICKER} a gram and asks ${fmtEcx(ask)} ${BASE_TICKER}`,
      });
      await loadHouses();
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  // Run a house (v0.4.0): the house's mint. Its keyset recorded on chain before it issues, and its batch locks
  // approved with the partners' keys here (they never go to the mint's server). Both come as text from the server:
  // keyset.json, and the hex `createnotelock` prints there.
  let ksText = "";
  let ks: MintKeyset | null = null;
  let ksError = "";
  let ksOnChain: { id: string; postingpubkey: string }[] | null = null;
  // Recorded here and not yet in a block: re-pasting the file shouldn't offer (and pay for) a second record.
  let ksPending: Record<string, string> = {};
  let lockHex = "";
  let lockShown: { house: number; units: number; holder: string } | null = null;
  let lockFloat = "";
  $: floatOk = /^X[1-9A-HJ-NP-Za-km-z]{25,34}$/.test(lockFloat.trim());

  async function checkKeyset() {
    ks = null;
    ksOnChain = null;
    ksError = "";
    try {
      ks = parseKeysetFile(ksText.trim());
      if (ks.float) saveFloat(ks.house, ks.float);
      ksOnChain = (await api.tokenKeysets(ks.house)).keysets;
    } catch (e) {
      ksError = nice(e);
    }
  }

  async function recordKeyset() {
    if (!ks) return;
    const k = ks;
    regBusy = true;
    error = "";
    try {
      const r = await withUnlock(() => api.registerTokenKeyset(k.house, k.keys, k.postingpubkey), {
        what: `record ${houseWord(k.house)}'s token keyset`,
      });
      if (r.keysetid !== k.keysetid) {
        error = `The chain names this keyset ${r.keysetid}, not ${k.keysetid}: the mint won't see it as its own.`;
      }
      ksPending = { ...ksPending, [k.keysetid]: r.txid };
      showReceipt({ txid: r.txid, what: `Recorded ${houseWord(k.house)}'s token keyset ${k.keysetid}` });
      ksText = "";
      ks = null;
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  async function checkLock() {
    lockShown = null;
    error = "";
    try {
      lockShown = await withUnlock(() => api.checkNoteLock(lockHexFrom(lockHex)), { what: "check the lock with the house's keys", upfront: true });
      if (lockShown && !lockFloat) lockFloat = savedFloat(lockShown.house);
    } catch (e) {
      error = nice(e);
    }
  }

  async function sendLock() {
    if (!lockShown) return;
    const l = lockShown;
    regBusy = true;
    error = "";
    try {
      const float = lockFloat.trim();
      saveFloat(l.house, float);
      const txid = await withUnlock(() => api.sendNoteLock(lockHexFrom(lockHex), l.house, l.units, float), {
        what: `lock ${fmtEcx(l.units)} ${BASE_TICKER} of ${houseWord(l.house)}'s notes`,
        upfront: true,
      });
      showReceipt({
        txid,
        what: `Locked ${fmtEcx(l.units)} ${BASE_TICKER} of ${houseWord(l.house)}'s notes as token backing`,
        rows: [{ label: "Held at", value: l.holder, mono: true }],
      });
      lockHex = "";
      lockShown = null;
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  // Settlement between houses (v0.4.1): netting. A round arrives as text, is shown decoded, and this house does its
  // next step; the round that step returns is what goes on to the next house.
  let netOwn: number | null = null;
  let netOthers = "";
  let netText = "";
  let netRound: NettingRound | null = null;
  let netOut = "";
  let netWaiting: string[] = [];
  $: netStep = netRound && netOwn ? nettingStep(netRound, netOwn) : null;

  async function decodeNetting(text: string) {
    error = "";
    netRound = null;
    netWaiting = [];
    try {
      const hex = roundHexFrom(text);
      netRound = await api.decodeNetting(hex);
      netText = hex;
    } catch (e) {
      error = nice(e);
    }
  }

  // Notes being moved onto one key first: the step waits until those transfers are in a block. Done again before
  // that, the node would make a part from the notes already on the key and hand in less.
  async function consolidated() {
    error = "";
    try {
      const confs = await Promise.all(netWaiting.map(async (t) => (await api.getTransaction(t)).confirmations ?? 0));
      if (confs.every((c) => c >= 1)) netWaiting = [];
      else error = "Not all of them are in a block yet: try again once they are.";
    } catch (e) {
      error = nice(e);
    }
  }

  // An answer: the round to pass on (shown decoded), or notes first moved onto one key ("consolidating").
  async function took(r: NettingAnswer) {
    if (r.status === "consolidating") {
      netWaiting = r.txids ?? [];
      return;
    }
    netWaiting = [];
    if (r.round) {
      netOut = r.round;
      await decodeNetting(r.round);
    }
    if (r.txid) {
      const net = r.net ?? 0;
      showReceipt({ txid: r.txid, what: `Netting round sent: ${houseWord(netOwn)} ${net < 0 ? `pays ${fmtEcx(-net)} ${BASE_TICKER}` : net > 0 ? `receives ${fmtEcx(net)} ${BASE_TICKER}` : "settles even"}` });
      netOut = "";
    }
  }

  async function startNetting() {
    const own = netOwn;
    const others = netOthers.split(/[\s,]+/).filter(Boolean).map((x) => parseInt(x.replace(/^#/, ""), 10));
    if (!own || others.some((x) => !Number.isInteger(x) || x <= 0) || others.includes(own)) {
      error = "List the other houses' numbers, without your own: e.g. 2, 3.";
      return;
    }
    regBusy = true;
    error = "";
    try {
      await took(await withUnlock(() => api.createNetting(own, others), { what: `start a netting round for ${houseWord(own)}` }));
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  async function nettingAct(step: "join" | "fund" | "sign") {
    const own = netOwn;
    if (!own || !netRound) return;
    const round = netText;
    regBusy = true;
    error = "";
    try {
      const r = await withUnlock(
        () => (step === "join" ? api.joinNetting(own, round) : step === "fund" ? api.fundNetting(own, round) : api.signNetting(own, round)),
        { what: `${step} the netting round for ${houseWord(own)}` },
      );
      await took(r);
    } catch (e) {
      error = nice(e);
    }
    regBusy = false;
  }

  // Pools (M3): note ⇄ sECX AMM
  let pools: Pool[] = [];
  let myLp: LpHolding[] = [];
  let poolsLoading = false;
  let poolAction: { type: "swap" | "add" | "remove"; poolId: number } | null = null;
  let swapDir: "noteforbtx" | "btxfornote" = "noteforbtx";
  let poolAmountIn = "";
  let poolMinOut = "";
  let poolAddNoteEcx = "";
  let poolAddEcx = "";
  let poolRemoveLp = "";
  let poolBusy = false;
  // Create pool
  let createPoolId = "";
  let createNoteEcx = "";
  let createEcx = "";
  let createFeeBps = "30";

  function price(p: Pool): string {
    // The node leaves the spot price out while a pool side is empty. It is sats per note unit: on an older node both
    // sides count in sats (1 note unit = 1 sat), so sECX paid per sECX of notes; on a gram node sats per mg.
    if (p.spot_price_sats_x1e8 == null) return "no price yet";
    if (A.unit === "mg") return `${fmtEcx(Math.round((p.spot_price_sats_x1e8 / 1e8) * 1000))} ${BASE_TICKER} a gram of notes`;
    return `${(p.spot_price_sats_x1e8 / 1e8).toFixed(6)} ${BASE_TICKER} per ${BASE_TICKER} of notes`;
  }

  // An empty or zero "least out" is no limit; anything else must be a valid amount (null if not), in what comes out.
  function minOut(v: string | number | null, notesOut: boolean): number | null {
    return v === "" || v === null || Number(v) === 0 ? 0 : notesOut ? A.parse(v) : parseEcx(v);
  }

  async function loadPools(click = false) {
    poolsLoading = true;
    reading(click);
    try {
      pools = await api.listPools().catch(failed("pools"));
      unread.pools = false;
      try {
        myLp = await api.listMyLp();
        locked.lp = false;
      } catch (e) {
        if (!walletLocked(e)) throw e;
        locked.lp = true;
      }
    } catch (e) {
      readFailed(e, click);
    }
    poolsLoading = false;
  }

  async function unlockLp() {
    const lp = await unlockToRead(() => api.listMyLp(), "see your liquidity");
    if (lp) {
      myLp = lp;
      locked.lp = false;
    }
  }

  function startPoolAction(type: "swap" | "add" | "remove", poolId: number) {
    poolAction = { type, poolId };
    swapDir = "noteforbtx";
    poolAmountIn = "";
    poolMinOut = "";
    poolAddNoteEcx = "";
    poolAddEcx = "";
    poolRemoveLp = "";
  }

  async function submitPoolAction() {
    if (!poolAction) return;
    const { type, poolId } = poolAction;
    poolBusy = true;
    error = "";
    try {
      if (type === "swap") {
        const dir = swapDir;
        const amountIn = dir === "noteforbtx" ? A.parse(poolAmountIn) : parseEcx(poolAmountIn);
        const least = minOut(poolMinOut, dir === "btxfornote");
        if (amountIn === null || least === null) throw new Error(A.unit === "mg" ? `${A.problem} (${BASE_TICKER}: ${ECX_PROBLEM})` : ECX_PROBLEM);
        const txid = await withUnlock(() => api.swapNote(poolId, dir, amountIn, least), { what: "swap in the pool" });
        showReceipt({
          txid,
          what: dir === "noteforbtx"
            ? `Swapped ${A.unit === "mg" ? A.fmt(amountIn) : `${fmtEcx(amountIn)} ${BASE_TICKER}`} of notes for ${BASE_TICKER} in Pool #${poolId}`
            : `Swapped ${fmtEcx(amountIn)} ${BASE_TICKER} for notes in Pool #${poolId}`,
        });
      } else if (type === "add") {
        const notes = A.parse(poolAddNoteEcx);
        const ecx = parseEcx(poolAddEcx);
        if (notes === null || ecx === null) throw new Error(A.unit === "mg" ? `${A.problem} (${BASE_TICKER}: ${ECX_PROBLEM})` : ECX_PROBLEM);
        const txid = await withUnlock(() => api.addLiquidity(poolId, notes, ecx), { what: "add liquidity" });
        showReceipt({
          txid,
          what: `Added ${A.fmt(notes)} of notes and ${fmtEcx(ecx)} ${BASE_TICKER} to Pool #${poolId}`,
        });
      } else {
        const lp = Number(poolRemoveLp);
        if (!Number.isInteger(lp) || lp < 1) throw new Error("Enter how many LP units to burn.");
        const txid = await withUnlock(() => api.removeLiquidity(poolId, lp), { what: "remove liquidity" });
        showReceipt({ txid, what: `Removed ${lp.toLocaleString()} LP units from Pool #${poolId}` });
      }
      poolAction = null;
      await loadPools();
    } catch (e) {
      error = nice(e);
    }
    poolBusy = false;
  }

  async function doCreatePool() {
    if (!createPoolId || !createNoteEcx || !createEcx) return;
    const notes = A.parse(createNoteEcx);
    const ecx = parseEcx(createEcx);
    if (notes === null || ecx === null) { error = A.unit === "mg" ? `${A.problem} (${BASE_TICKER}: ${ECX_PROBLEM})` : ECX_PROBLEM; return; }
    const poolId = parseInt(createPoolId);
    poolBusy = true;
    error = "";
    try {
      const txid = await withUnlock(() => api.createPool(poolId, notes, ecx, parseInt(createFeeBps)), {
        what: "create the pool",
      });
      showReceipt({
        txid,
        what: `Created Pool #${poolId} with ${A.fmt(notes)} of notes and ${fmtEcx(ecx)} ${BASE_TICKER}`,
      });
      createNoteEcx = "";
      createEcx = "";
      await loadPools();
    } catch (e) {
      error = nice(e);
    }
    poolBusy = false;
  }

  // Bills (M4): bills of exchange — the discount-house asset side
  let bills: Bill[] = [];
  let billsLoading = false;
  let billBusy = false;
  let billAction: { type: "endorse" | "retire"; id: number } | null = null;
  let endorsePubkey = "";
  /** Retire's "in notes" amount, sECX (node v0.2.27: the drawee of a bill a house holds pays in that house's notes). */
  let retireNotes = "";
  /** The wallet's coins of the lending house's notes that the node may burn (confirmed, not demanded), largest first. */
  let retireCoins: number[] = [];
  let retireError = "";
  let newBillPubkey = "";
  let billBody = "";
  let billAmount = "";
  let billEscrow = "";
  let billMatureIn = "1000";
  let billGrace = "1008";
  /** Gold B: the bill's reference house (its 30-day highest ask prices repayment in sECX); a house with a rate. */
  let billRefHouse = "";
  $: rateHouses = houses.filter((h) => cards[h.id]?.ask30);
  /** A bill's face in the node's unit (sats, or mg on a gram node): `face_mg` on a gram node, `amount` before. */
  const faceUnits = (b: Bill) => billUnits(b);
  /** What a bill's face in mg costs in sats when repaid in sECX: at its reference house's highest ask of the last 30
   *  days, whoever holds the bill (node v1.2.3), plus the 0.5% margin retirebill adds by default
   *  (SA-W6, node v1.2.2), rounded up. Null: no such house or no rate. */
  const REPAY_MARGIN_BPS = 50;
  const faceWorth = (b: Bill) => {
    const r = b.ref_house_id ? cards[b.ref_house_id]?.ask30 : null;
    return r ? Math.ceil((faceUnits(b) * r * (10_000 + REPAY_MARGIN_BPS)) / 10_000_000) : null;
  };
  const BILL_STATUS: Record<string, string> = {
    a: "Active", r: "Retired", d: "Defaulted", x: "Disputed",
  };
  function toHex(s: string): string {
    let h = "";
    for (let i = 0; i < s.length; i++) h += s.charCodeAt(i).toString(16).padStart(2, "0");
    return h;
  }

  async function loadBills(click = false) {
    billsLoading = true;
    reading(click);
    try {
      bills = await api.listMyBills().catch(failed("bills"));
      unread.bills = false;
      locked.bills = false;
    } catch (e) {
      if (walletLocked(e)) locked.bills = true;
      else readFailed(e, click);
    }
    billsLoading = false;
  }

  async function unlockBills() {
    const b = await unlockToRead(() => api.listMyBills(), "see your bills");
    if (b) {
      bills = b;
      unread.bills = false;
      locked.bills = false;
    }
  }

  async function doIssueBill() {
    if (!billAmount || !billEscrow) return;
    billBusy = true;
    error = "";
    try {
      // The tip now, not a figure from the last refresh: maturity counts from it.
      const now = (await api.getBlockchainInfo()).blocks;
      const maturity = now + parseInt(billMatureIn || "1000");
      const bodyHex = toHex(billBody || "bill");
      const face = A.parse(billAmount);
      if (face === null) throw new Error(A.problem);
      const escrow = parseFloat(billEscrow);
      // The face goes as the node reads it: whole mg on a gram node, else an 8-decimal amount of sECX.
      // Gold B (node v1.2.0): on a gram chain the node needs the reference house (the walk, 11-08: without it, refused).
      const ref = $noteUnit === "mg" ? Number(billRefHouse) || undefined : undefined;
      if ($noteUnit === "mg" && !ref) throw new Error("Choose the bill's reference house first.");
      const txid = await withUnlock(
        () => api.issueBill(bodyHex, billArg(face, $noteUnit), escrow, maturity, parseInt(billGrace || "1008"), 0.001, ref),
        { what: "issue the bill" },
      );
      showReceipt({
        txid,
        what: `Issued a bill for ${A.fmt(face)}, bonded with ${escrow} ${BASE_TICKER}`,
        rows: [{ label: "Matures at", value: `block ${maturity.toLocaleString()}` }],
      });
      billBody = "";
      billAmount = "";
      billEscrow = "";
      await loadBills();
    } catch (e) {
      error = nice(e);
    }
    billBusy = false;
  }

  async function getBillPubkey() {
    error = "";
    try {
      newBillPubkey = await withUnlock(() => api.getNewBillPubkey(), { what: "make a new bill pubkey" });
    } catch (e) {
      error = nice(e);
    }
  }

  async function doEndorseBill() {
    if (!billAction || !endorsePubkey) return;
    billBusy = true;
    error = "";
    try {
      const id = billAction.id;
      const to = endorsePubkey.trim();
      const txid = await withUnlock(() => api.endorseBill(id, to), { what: `endorse Bill #${id}` });
      // Node rule G (after v1.2.6): until it's in a block, the drawee's retire or the holder's claim can displace it.
      showReceipt({ txid, what: `Handed Bill #${id} on. It's theirs once this is in a block (${$network.block_wait})` });
      billAction = null;
      endorsePubkey = "";
      await loadBills();
    } catch (e) {
      error = nice(e);
    }
    billBusy = false;
  }

  // Repay in notes (node v0.2.27, design's reflux item 1): a bill a house holds (owner_house_id) can be repaid, by its
  // drawee, partly or wholly in that house's own notes, burned at par; the rest is paid in sECX. The units of the house's
  // notes this wallet could pay that way: its undemanded ones, at most the face.
  function repayNotes(b: Bill): number {
    const h = b.owner_house_id ?? 0;
    if (!repaysInNotes || !h || !(b.roles ?? []).includes("acceptor")) return 0;
    const n = notes.find((x) => x.house_id === h);
    const free = n ? n.units - n.demanded_units : 0;
    return Math.max(0, Math.min(free, faceUnits(b)));
  }

  // The node's version, from its subversion ("/FreeBank:0.2.29/"), read when the screen opens: arguments an older node
  // refuses aren't sent to it. Node v0.2.27 or later takes `notes` on retirebill, so the form is offered only there.
  let nodeVersion: [number, number, number] = [0, 0, 0];
  let repaysInNotes = false;
  // Node v0.2.26 or later refuses a redeem from a wallet without the house's keys (every gram node does).
  let redeemRefuses = false;
  function nodeAtLeast(a: number, b: number, c: number): boolean {
    const [x, y, z] = nodeVersion;
    return x !== a ? x > a : y !== b ? y > b : z >= c;
  }
  async function checkNodeVersion() {
    try {
      const m = /FreeBank:(\d+)\.(\d+)\.(\d+)/.exec((await api.getNetworkInfo()).subversion);
      nodeVersion = m ? [Number(m[1]), Number(m[2]), Number(m[3])] : [0, 0, 0];
    } catch {
      nodeVersion = [0, 0, 0];
    }
    repaysInNotes = nodeAtLeast(0, 2, 27);
    redeemRefuses = nodeAtLeast(0, 2, 26);
    try {
      familyFrom = await api.familyRuleHeight();
    } catch {
      familyFrom = null;
    }
    loadClaims();
  }

  // What the node burns for "up to `target` units": whole coins, the largest that still fit (node v0.2.27,
  // HouseHeldRetireBillInNotes). Worked out here so the form offers what will go, not what the node would refuse.
  function burnFor(target: number): number {
    let burned = 0;
    for (const c of retireCoins) if (c <= target - burned) burned += c;
    return burned;
  }

  async function startRetire(b: Bill) {
    retireError = "";
    if (repayNotes(b) <= 0) return doRetireBill(b.id, 0);
    try {
      retireCoins = (await api.listNoteCoins(b.owner_house_id ?? 0))
        .filter((c) => c.house_id === b.owner_house_id && !c.demand_height && c.confirmations >= 1 && c.units > 0)
        .map((c) => c.units)
        .sort((x, y) => y - x);
    } catch {
      retireCoins = [];
    }
    billAction = { type: "retire", id: b.id };
    retireNotes = A.input(burnFor(repayNotes(b)));
    if (!burnFor(repayNotes(b))) retireError = "Your notes of this house aren't in a block yet: wait a block, or pay it all in sECX.";
  }

  async function doRetireBill(id: number, notesUnits: number) {
    billBusy = true;
    error = "";
    try {
      const r = await withUnlock(() => api.retireBill(id, notesUnits), { what: `repay Bill #${id}` });
      const inNotes = r.notes_burned > 0;
      showReceipt({
        txid: r.txid,
        what: inNotes ? `Repaid Bill #${id}, ${A.fmt(r.notes_burned)} of it in notes` : `Retired Bill #${id}`,
        rows: inNotes ? [{ label: "In notes", value: `${A.fmt(r.notes_burned)}, back to the house that issued them` }] : undefined,
      });
      billAction = null;
      retireNotes = "";
      await Promise.all([loadBills(), loadNotes()]);
    } catch (e) {
      // Beside the form when it is open, where the eye is; else at the top, as before.
      if (billAction?.type === "retire" && billAction.id === id) retireError = nice(e);
      else error = nice(e);
    }
    billBusy = false;
  }

  function retireInNotes(b: Bill) {
    retireError = "";
    const u = A.parse(retireNotes);
    if (u === null || u <= 0) { retireError = `${A.problem} Or pay it all in sECX.`; return; }
    if (u > repayNotes(b)) { retireError = `You can pay at most ${A.fmt(repayNotes(b))} of it in notes.`; return; }
    const burn = burnFor(u);
    if (!burn) {
      const smallest = retireCoins.length ? retireCoins[retireCoins.length - 1] : 0;
      retireError = smallest
        ? `Notes go whole, coin by coin, and your smallest coin of this house's notes is ${A.fmt(smallest)}: enter at least that, or Send the notes to yourself first to split a coin.`
        : "Your notes of this house aren't in a block yet: wait a block, or pay it all in sECX.";
      return;
    }
    if (burn !== u) {
      retireNotes = A.input(burn);
      retireError = `Notes go whole, coin by coin: ${A.fmt(burn)} of them fits. Press Repay again to pay that much in notes.`;
      return;
    }
    doRetireBill(b.id, burn);
  }

  async function doClaimBillEscrow(id: number) {
    billBusy = true;
    error = "";
    try {
      const txid = await withUnlock(() => api.claimBillEscrow(id), { what: `claim Bill #${id}'s escrow` });
      showReceipt({ txid, what: `Claimed Bill #${id}'s escrow` });
      await loadBills();
    } catch (e) {
      error = nice(e);
    }
    billBusy = false;
  }

</script>

<nav class="segments" aria-label="Credit">
  {#each SEGS as [s, label]}
    <button class:active={seg === s} on:click={() => open(s)}>{label}</button>
  {/each}
</nav>
<button class="link-btn ways-open" on:click={() => waysOpen.set("")} data-testid="ways-open-credit">Ways to use FreeBank ›</button>
<svelte:window on:click|capture={noteRow} />
<span bind:this={firstMark} hidden></span>

<!-- A reading's "isn't answering" steps aside while the node is away (ux's FRICTION 122). A click's answer goes under
     its row, saying FreeBank is stopped while the stopped notice is up (ux's 123). -->
{#if $toShow(readError)}
  <div data-testid="credit-read-error">
    <Notice kind="error" message={readError} on:dismiss={() => (readError = "")} />
  </div>
{/if}
{#if error}
  {#key error}
    <div use:placeNear data-testid="credit-error">
      <Notice kind="error" click message={error} on:dismiss={() => (error = "")} />
    </div>
  {/key}
{/if}

{#if seg === "notes"}
      <!-- Notes (M1): per-house credit notes — hold / send / redeem / demand -->
      {#if locked.notes}
        <div class="card locked-read">
          <p>Your wallet is locked: this FreeBank node lists notes, pool shares and bills only while it's unlocked.</p>
          <button on:click={unlockAll}>Unlock</button>
        </div>
      {/if}
      <div class="card">
        <div class="notes-head">
          <h2>My notes</h2>
          <button class="link-btn" on:click={() => loadNotes(true)} disabled={notesLoading}>
            {notesLoading ? "…" : "Refresh"}
          </button>
        </div>
        {#if locked.notes}
          <p class="muted small">—</p>
        {:else if notes.length === 0}
          {#if said("notes")}
          <div class="empty">
            <p>You don't hold any notes yet.</p>
            {#if !housesLoading && houses.length === 0 && said("houses")}
              <p class="muted small">{syncing ? "Your FreeBank node is still catching up; houses and their notes show once it has." : "Notes are issued by houses, and there are no houses on this network yet."}</p>
            {:else}
              <p class="muted small">Anyone can send you a note at one of your addresses (see Receive){$noteUnit === "sat" || $notePoolsOpen ? ", or you can buy one in a pool" : ""}.</p>
            {/if}
            {#if balance === 0}<p class="muted small">{NEED_COINS}</p>{/if}
          </div>
          {/if}
        {:else}
          {#each notes as n}
            <div class="note-row">
              <div class="note-top">
                <div>
                  <span class="note-house">{nameOf(houses, n.house_id)}</span>
                  <span class="badge badge-{n.house_status}">{STATUS_LABEL[n.house_status] ?? n.house_status}</span>
                  {#if typeOf(houses, n.house_id) !== "open"}<span class="badge badge-members">{TYPE_LABEL[typeOf(houses, n.house_id)]}</span>{/if}
                </div>
                <div class="note-units">{A.fmt(n.units)}</div>
              </div>
              {#if A.unit === "sat"}<div class="hint">{n.units.toLocaleString()} units</div>{/if}
              {#if cards[n.house_id]}
                <div class="house-card">
                  <div class="house-stats">
                    <div><span class="stat-label">House</span> {statusWords(cards[n.house_id].status, cards[n.house_id])}</div>
                    <div><span class="stat-label">Rate</span> {rateWords(cards[n.house_id])}</div>
                    {#if cards[n.house_id].escrowSats > 0}<div><span class="stat-label">{BASE_TICKER} escrow</span> {fmtEcx(cards[n.house_id].escrowSats)} {BASE_TICKER}{cards[n.house_id].escrowRatio !== null ? `, ${pct1(cards[n.house_id].escrowRatio ?? 0)} of notes and deposits` : ""}</div>{/if}
                    {#if cards[n.house_id].tillSats > 0}<div><span class="stat-label">Till</span> {fmtEcx(cards[n.house_id].tillSats)} {BASE_TICKER}{cards[n.house_id].tillRatio !== null ? `, ${pct1(cards[n.house_id].tillRatio ?? 0)} of notes` : ""}{cards[n.house_id].tillAt ? `, at block ${(cards[n.house_id].tillAt ?? 0).toLocaleString("en-US")} (it may have spent it since)` : ""}</div>{/if}
                    {#if payoutWords(n.units, cards[n.house_id].bid, spreadOf(n.house_id))}<div><span class="stat-label">Paid out now</span> {payoutWords(n.units, cards[n.house_id].bid, spreadOf(n.house_id))}</div>{/if}
                  </div>
                  <p class="hint disclosure">{disclosure(cards[n.house_id])}</p>
                </div>
              {/if}
              {#if n.demanded_units > 0}
                <div class="note-demanded">
                  {#if n.house_status === "d"}
                    {A.fmt(n.demanded_units)} in the house's payout queue, earning {queueRate(houses, n.house_id)}
                  {:else if n.house_status === "o" || n.house_status === "s"}
                    {A.fmt(n.demanded_units)} demanded{demandDue(n) ? `: the house must pay by about block ${(demandDue(n) ?? 0).toLocaleString("en-US")}` : ": the house must pay it within the demand window"}
                    {#if (n.protested_units ?? 0) > 0}<br />{A.fmt(n.protested_units ?? 0)} protested: the house must pay or suspend payment{cards[n.house_id]?.cureUntil ? ` by about block ${(cards[n.house_id]?.cureUntil ?? 0).toLocaleString("en-US")}` : ""}, otherwise it fails.{/if}
                  {:else}
                    {A.fmt(n.demanded_units)} demanded; the house has failed, so holders are paid from what the chain can seize
                  {/if}
                </div>
                {#if protestable(n)}
                  <!-- Legal's wording (USER_WARNINGS §2.6 F, "Houses and notes"). -->
                  <div class="note-protest">
                    <p class="hint">The house didn't pay your demand within its window. A protest gives it 7 days to pay or to
                      suspend payment, or what is left of a cure already running; otherwise it fails. The 7 days are given
                      once in any 180 days: a protest within 180 days of its last one, or of the end of a suspension, fails
                      the house at once.</p>
                    <button on:click={() => doProtest(n.house_id)} disabled={protestBusy === n.house_id}>
                      {protestBusy === n.house_id ? "…" : "Protest the unpaid demand"}
                    </button>
                  </div>
                {/if}
              {/if}
              {#if n.house_status === "i"}
                <div class="note-protest">
                  <p class="hint">This house has failed. A claim burns these notes {twoStep ? "and registers them " : ""}for their share of what the chain can seize,
                    mainly its {BASE_TICKER} escrow{A.unit === "mg" ? ", each gram at its highest bid of the 90 days before it failed" : ""}{twoStep ? `; Collect, under "Your claims on failed houses", then pays it` : ""}.
                    That may not cover them in full. Claims close 2 years after the house failed{cards[n.house_id]?.failedAt ? ` (about block ${((cards[n.house_id]?.failedAt ?? 0) + CLAIM_WINDOW).toLocaleString("en-US")})` : ""};
                    after that these notes can't be claimed.</p>
                  {#if cards[n.house_id]?.collectionDone === false}
                    <p class="hint">Payouts open once the house has collected the bills it holds, each repaid or retired{cards[n.house_id]?.collectionBackstop ? `, or at about block ${(cards[n.house_id]?.collectionBackstop ?? 0).toLocaleString("en-US")} at the latest` : ""}.
                      Until then {twoStep ? "Collect" : "Claim"} says what is still out; a bill that is due can be collected now, which brings payouts closer.</p>
                  {/if}
                  {#if collectFirst[n.house_id] && !twoStep}
                    <button on:click={() => doCollectFirst(n.house_id)} disabled={protestBusy === n.house_id}>
                      {protestBusy === n.house_id ? "…" : `Collect bill #${collectFirst[n.house_id]}`}
                    </button>
                  {:else}
                    <button on:click={() => doClaim(n.house_id, n.units)} disabled={protestBusy === n.house_id}>
                      {protestBusy === n.house_id ? "…" : `Claim ${A.fmt(n.units)}`}
                    </button>
                  {/if}
                </div>
              {/if}
              <div class="note-actions">
                <!-- A redeem-only house's notes pass only back to the house or to the holder's own key: Gather moves them
                     onto one of this wallet's addresses (a redeem takes coins summing exactly to the amount). -->
                <button on:click={() => startAction("send", n.house_id)}>{typeOf(houses, n.house_id) === "redeem" ? "Gather" : "Send"}</button>
                <!-- Redeem pays from the house's own wallet, so only a node holding the house's keys can (without them the
                     node burns the notes and pays nothing). Demand is the holder's way. -->
                <button on:click={() => startAction("redeem", n.house_id)} disabled={!n.redeemable}>Redeem</button>
                <button on:click={() => startAction("demand", n.house_id)} disabled={!n.demandable}>Demand</button>
              </div>
              {#if action && action.houseId === n.house_id}
                <div class="note-form">
                  <label>
                    Amount ({A.label})
                    <input type="number" bind:value={actionUnits} placeholder={A.unit === "mg" ? "0.000" : "0.00000000"} step={A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
                  </label>
                  {#if A.unit === "mg" && action.type !== "send" && A.parse(actionUnits)}
                    <p class="hint">{payoutWords(A.parse(actionUnits) ?? 0, cards[n.house_id]?.bid ?? null, spreadOf(n.house_id)) ?? "This house has no rate posted right now."}</p>
                    <!-- Legal's wording (USER_WARNINGS §2.6 F, "Grams and sECX"). -->
                    <p class="hint">{action.type === "demand"
                      ? "A formal demand is paid in sECX at no less than the house's rate when you make it; a later cut doesn't reduce it."
                      : "When you redeem, you sign for what you are paid."}</p>
                  {/if}
                  {#if unitsEcho(actionUnits)}
                    <p class="hint">{unitsEcho(actionUnits)}</p>
                  {/if}
                  {#if action.type === "send" && typeOf(houses, n.house_id) === "redeem"}
                    <p class="hint">This house's notes go only back to the house. Gather moves them onto one of your own addresses, so a redeem or a demand can take them together.</p>
                  {:else if action.type === "send"}
                    <label>
                      To address
                      <input type="text" bind:value={actionAddress} placeholder="X… (empty: to one of your own addresses)" />
                    </label>
                    {#if typeOf(houses, n.house_id) === "members"}
                      <p class="hint">Members only: this house's notes can go only to its members.</p>
                    {/if}
                  {/if}
                  {#if action.type === "redeem"}
                    {#if n.house_status === "d"}
                      <p class="hint">The house is suspended: only notes under demand can be redeemed now, with their interest.</p>
                    {/if}
                    <p class="hint" data-testid="redeem-from">{redeemFromWords(redeemRefuses || A.unit === "mg")}</p>
                  {/if}
                  {#if action.type === "demand"}
                    {#if n.house_status === "d"}
                      <p class="hint">Your notes join the house's payout queue and earn {queueRate(houses, n.house_id)} from today. The house can pay you at any time; until it does, these notes can't be sent.</p>
                    {:else}
                      <p class="hint">A formal demand: the house must pay you in full within the demand window. Until it pays, these notes can't be sent.</p>
                    {/if}
                  {/if}
                  <div class="note-form-actions">
                    <button on:click={submitAction} disabled={actionBusy || !actionUnits}>
                      {actionBusy ? "…" : action.type === "send" ? (typeOf(houses, n.house_id) === "redeem" ? "Gather" : "Send note") : action.type === "redeem" ? "Redeem" : "Lodge demand"}
                    </button>
                    <button class="secondary" on:click={() => (action = null)}>Cancel</button>
                  </div>
                </div>
              {/if}
            </div>
          {/each}
        {/if}
        {#if !locked.notes && Object.keys(myClaims).length > 0}
          <!-- The family rules (node v1.2.12): a registered claim is paid by a collect. -->
          <div class="claims">
            <h3>Your claims on failed houses</h3>
            <p class="hint">A claim is paid in two steps: Claim burned the notes and registered them; Collect pays them from
              the house's {BASE_TICKER} escrow, at amounts fixed once for every claim. Anyone can send a collect; when you do,
              this wallet pays its fee, 0.001 {BASE_TICKER}.</p>
            {#each Object.entries(myClaims) as [hid, cs] (hid)}
              <div class="note-row">
                <div class="note-top"><span class="note-house">{nameOf(houses, Number(hid))}</span></div>
                <p class="hint claim-line">{claimsWords(cs)}, {cs.every((c) => collectingAt(c, collecting, height)) ? "being paid: its collect is waiting for a block" : "not yet paid"}{claimsPay(cs) !== null ? `; ${fmtEcx(claimsPay(cs) ?? 0)} ${BASE_TICKER} when collected` : ""}.</p>
                {#if cs.every((c) => collectingAt(c, collecting, height))}
                  <!-- Nothing to press until the collect's block. -->
                {:else if collectFirst[Number(hid)]}
                  <button on:click={() => doCollectFirst(Number(hid))} disabled={protestBusy === Number(hid)}>
                    {protestBusy === Number(hid) ? "…" : `Collect bill #${collectFirst[Number(hid)]}`}
                  </button>
                {:else}
                  <button on:click={() => doCollect(Number(hid))} disabled={protestBusy === Number(hid)}>
                    {protestBusy === Number(hid) ? "…" : "Collect"}
                  </button>
                {/if}
              </div>
            {/each}
          </div>
        {/if}
      </div>
      <!-- v0.4.8: sell or buy a house's notes through the money changer. Its quotes are in sECX: not on a gram-notes
           chain until they're in grams (v0.7.0). -->
      {#if !locked.notes && $noteUnit !== "mg"}
        <NoteChanger {notes} on:changed={() => loadNotes()} />
      {/if}

      {#if houses.length > 0}
      <details class="advanced tools">
        <summary>House tools: mint notes</summary>
      <div class="card">
        <h3>Mint notes</h3>
        {#if A.unit === "mg"}
          <p class="muted">Issue new notes from a house your FreeBank node controls. Enter the amount in grams. The house issues only with a rate posted in the last 24 hours, its {BASE_TICKER} escrow at least 10% of its notes and deposits, and its till at least 2% of its notes, both counted at its highest ask of the last 30 days.</p>
        {:else}
          <p class="muted">Issue new notes from a house your FreeBank node controls. Enter the amount in {BASE_TICKER}: notes are base-native, 1 unit = 1 sat.</p>
        {/if}
        <p class="hint role-line" data-testid="notice-house">{R1_HOUSE}</p>
        <div class="form">
          <label>
            House ID
            <input type="number" bind:value={mintHouseId} placeholder="e.g. 1" />
          </label>
          <label>
            Amount ({A.label})
            <input type="number" bind:value={mintUnits} placeholder={A.unit === "mg" ? "0.000" : "0.00000000"} step={A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
          </label>
          {#if unitsEcho(mintUnits)}
            <p class="hint">{unitsEcho(mintUnits)}</p>
          {/if}
          {#if A.unit === "mg" && cards[Number(mintHouseId)]}
            <p class="hint disclosure">Whoever takes these notes should see this: {disclosure(cards[Number(mintHouseId)])}</p>
          {/if}
          <!-- Said before the passphrase, from the house's card: a house issues only with a rate under 24 hours old (ux's
               FRICTION 111). The node is still the judge: the card can be a minute old. -->
          {#if mintStale && ratePending[Number(mintHouseId)]}
            <p class="blocked-why" data-testid="mint-rate-stale">
              This house's new rate is waiting for a block, so it can't issue notes yet. Mint once it's in a block
              ({$network.block_wait}).
            </p>
          {:else if mintStale}
            <p class="blocked-why" data-testid="mint-rate-stale">
              {cards[Number(mintHouseId)].bid ? "This house's rate is more than 24 hours old" : "This house hasn't posted a rate yet"},
              so it can't issue notes. Post one first (Credit › Houses › House tools › Your house's rate), and mint once
              it's in a block.
            </p>
          {/if}
          {#if mintHouseId && typeOf(houses, mintHouseId) !== "open"}
            <label>
              To a member (FreeBank address)
              <input type="text" bind:value={mintTo} placeholder={typeOf(houses, mintHouseId) === "redeem" ? "X… (required)" : "X… (empty: the house's own key)"} />
            </label>
          {/if}
          <button on:click={doMint} disabled={actionBusy || !mintHouseId || !mintUnits || mintStale}>
            {actionBusy ? "…" : "Mint"}
          </button>
        </div>
      </div>
      </details>
      {/if}
    {:else if seg === "houses"}
      <!-- Houses (M2): the directory of competing note-issuers -->
      <div class="card">
        <div class="notes-head">
          <h2>Houses</h2>
          <button class="link-btn" on:click={() => loadHouses(true)} disabled={housesLoading}>
            {housesLoading ? "…" : "Refresh"}
          </button>
        </div>
        <p class="muted">Every note-issuing house on the chain. A note is only as sound as the house behind it — check its status{A.unit === "mg" ? ", its rate and whether it pays" : " and its escrow"} before you trust its notes.</p>
        {#if A.unit === "mg"}<p class="muted small">FreeBank sets no gold price: each house pays its notes at a rate it sets itself.</p>{/if}
        {#if houses.length === 0}
          {#if said("houses")}
          <div class="empty">
            <p>{syncing ? "Your FreeBank node is still catching up; houses show once it has." : "No houses on this network yet."}</p>
            <p class="muted small">
              {balance > 0 ? "You can charter the first one below." : `Chartering one takes an sECX escrow. ${NEED_COINS}`}
            </p>
          </div>
          {/if}
        {:else}
          {#each houses as h}
            <div class="note-row">
              <div class="note-top">
                <div>
                  <span class="note-house">#{h.id} · {h.classid}</span>
                  <span class="badge badge-{h.effective_status.charAt(0)}">{STATUS_WORD[h.effective_status] ?? h.effective_status}</span>
                  {#if houseType(h) !== "open"}<span class="badge badge-members">{TYPE_LABEL[houseType(h)]}</span>{/if}
                </div>
                {#if A.unit === "sat" && typeof h.lambdax10 === "number"}<div class="note-units" title="Tier {h.tier}">notes up to {(h.lambdax10 / 10).toFixed(1).replace(/\.0$/, "")}× its escrow</div>{/if}
              </div>
              {#if A.unit === "mg"}
              <div class="house-stats">
                <div><span class="stat-label">Notes outstanding</span> {A.fmt(h.mintedunits)}{h.mintcapunits > 0 ? ` of a ${A.fmt(h.mintcapunits)} limit` : ""}</div>
                {#if cards[h.id]}
                  <div><span class="stat-label">Status</span> {statusWords(cards[h.id].status, cards[h.id])}</div>
                  <div><span class="stat-label">Rate</span> {rateWords(cards[h.id])}{cards[h.id].rateFresh ? "" : ratePending[h.id] ? ": a new rate is waiting for a block" : cards[h.id].bid ? ": older than 24 hours, so it can't issue until it posts again" : ", so it can't issue notes until it posts one (its owner posts it under House tools, at the bottom of this tab)"}</div>
                  {#if cards[h.id].escrowSats > 0}<div><span class="stat-label">{BASE_TICKER} escrow</span> {fmtEcx(cards[h.id].escrowSats)} {BASE_TICKER}{cards[h.id].escrowRatio !== null ? `, ${pct1(cards[h.id].escrowRatio ?? 0)} of notes and deposits` : ""}</div>{/if}
                  {#if cards[h.id].tillSats > 0}<div><span class="stat-label">Till</span> {fmtEcx(cards[h.id].tillSats)} {BASE_TICKER}{cards[h.id].tillRatio !== null ? `, ${pct1(cards[h.id].tillRatio ?? 0)} of notes` : ""}{cards[h.id].tillAt ? `, at block ${(cards[h.id].tillAt ?? 0).toLocaleString("en-US")} (it may have spent it since)` : ""}</div>{/if}
                  {#if cards[h.id].demandInterestMg > 0}<div><span class="stat-label">Interest owed on demanded notes</span> {A.fmt(cards[h.id].demandInterestMg)}</div>{/if}
                  {#if cards[h.id].overdueSeen > 0}<div><span class="stat-label">Overdue bills</span> {overdueWords(cards[h.id].overdueSeen)}</div>{/if}
                {/if}
              </div>
              {#if cards[h.id]}<p class="hint disclosure">{disclosure(cards[h.id])}</p>{/if}
              {:else}
              <div class="house-stats">
                <div><span class="stat-label">Escrow pledged</span> {h.activeescrow} {BASE_TICKER}</div>
                <div><span class="stat-label">Notes outstanding</span> {fmtEcx(h.mintedunits)} of {fmtEcx(h.mintcapunits)} {BASE_TICKER} cap</div>
                <div><span class="stat-label">Last attested</span> {h.lastattestheight > 0 ? `block ${h.lastattestheight} · ${h.lastattestreserves} sECX` : "never"}</div>
              </div>
              {/if}
              {#if h.mintcapunits > 0}
                <div class="util-bar"><div class="util-fill" style="width:{util(h)}%"></div></div>
              {/if}
              {#if houseType(h) !== "open"}
              <div class="note-actions">
                  <button on:click={() => showMembers(h.id)}>
                    {membersOf === h.id ? "Hide members" : `Members${typeof h.member_records === "number" ? ` (${h.member_records})` : ""}`}
                  </button>
              </div>
              {/if}
              {#if membersOf === h.id}
                <div class="note-form">
                  <p class="hint">
                    {houseType(h) === "redeem"
                      ? "Only members can hold this house's notes, and notes pass only between the house and the holder."
                      : "Only members can hold this house's notes."}
                    The list is public. A holder removed keeps their notes and can still redeem or demand them.
                  </p>
                  {#if membersLoading}
                    <p class="muted small">Loading…</p>
                  {:else if members.length === 0}
                    {#if said("members")}<p class="muted small">No members yet.</p>{/if}
                  {:else}
                    {#each members as m (m.address)}
                      <div class="member-row">
                        <span class="mono small">{m.address}</span>
                        <span class="muted small">
                          {m.removal_height > 0 ? (m.active ? `leaving at block ${m.removal_height}` : `removed at block ${m.removal_height}`) : `since block ${m.added_height}`}
                        </span>
                        {#if editMembers && m.removal_height === 0}
                          <button class="link-btn" on:click={() => changeMembers(h.id, false, [m.address])} disabled={regBusy}>Remove</button>
                        {/if}
                      </div>
                    {/each}
                  {/if}
                  {#if editMembers}
                  <label>
                    Add members (FreeBank addresses, one per line)
                    <textarea rows="2" bind:value={memberAdd} placeholder="X…"></textarea>
                  </label>
                  <div class="note-form-actions">
                    <button
                      on:click={() => changeMembers(h.id, true, memberAdd.split(/[\s,]+/).filter(Boolean))}
                      disabled={regBusy || !memberAdd.trim()}
                    >Add</button>
                  </div>
                  <p class="hint">Changes need this house's keys on your FreeBank node, one change a block.</p>
                  {:else}
                  <button class="link-btn" on:click={() => (editMembers = true)}>Change members (your own house)…</button>
                  {/if}
                </div>
              {/if}
            </div>
          {/each}
        {/if}
      </div>

      <details class="advanced tools">
        <summary>House tools: charter a house{$noteUnit === "mg" ? ", your house's rate, attest its till" : `, attest its ${BASE_TICKER}`}, your mint's tokens, settle with other houses</summary>
      <div class="card">
        <h3>Charter a house</h3>
        <p class="muted">Open your own note-issuing house, kept honest by convertibility: its notes are paid out on demand. Your FreeBank node holds the keys.</p>
        <p class="hint role-line">{R1_HOUSE}</p>
        <div class="form">
          <label>
            Name (note-class id)
            <input type="text" bind:value={regName} placeholder="e.g. clyde — a–z 0–9, ≤16 chars" />
          </label>
          {#if $noteUnit === "mg"}
            <!-- Gold B (node v1.2.0, freebankd 11-08): tier no longer sets how much a house may issue (the escrow ramp
                 and the till do); it sets who owns it. The app charters with one owner, so solo (tier 0). -->
            <p class="hint">Ownership: solo, one owner signing for the house. A partnership (two or more owners, fixed or
              open to new ones) is chartered from the command line for now.</p>
          {:else}
          <label>
            Tier (0–3): a higher tier may issue more notes for each sECX of escrow
            <input type="number" bind:value={regTier} min="0" max="3" />
          </label>
          {/if}
          <label>
            sECX escrow
            <input type="number" bind:value={regEscrow} placeholder="at least {MIN_PLEDGE}, e.g. 1.0" step="0.00000001" />
          </label>
          <label>
            Who may hold its notes (fixed for the life of the house)
            <select bind:value={regType}>
              <option value="open">Anyone</option>
              <option value="members">Members only</option>
              <option value="redeem">Members only, and notes pass only between the house and the holder</option>
            </select>
          </label>
          <!-- ux, 11-29 and 12-03: an owner who picked Anyone found out on the phone that only members-only houses invite. -->
          <p class="hint">A members-only house can invite people from your phone (Invite to my house) and keep their wallets
            for them. A house whose notes anyone may hold can't.</p>
          {#if regEscrowLow}<p class="blocked-why">A house's {BASE_TICKER} escrow must be at least {MIN_PLEDGE} {BASE_TICKER}.</p>{/if}
          <button on:click={doRegister} disabled={regBusy || !regName || !regEscrow || regEscrowLow || balance === 0}>
            {regBusy ? "…" : "Charter house"}
          </button>
          {#if balance === 0 && houses.length > 0}<p class="blocked-why">{NEED_COINS}</p>{/if}
        </div>
      </div>
      {#if $noteUnit === "mg"}
      <div class="card" data-testid="house-rate">
        <h3>Your house's rate</h3>
        <p class="muted">Your house pays its notes in {BASE_TICKER} at a rate it sets itself, in {BASE_TICKER} a gram: what it
          pays (bid) and what it charges (ask). FreeBank sets no gold price. The house can issue notes only with a rate
          posted in the last 24 hours. The ask can be at most 2% above the bid; the bid can rise at most 25% in a day and
          fall any amount. A formal demand is paid at no less than the bid when it's made, so a later cut doesn't reduce it.</p>
        <p class="hint role-line">{R1_HOUSE}</p>
        <div class="form">
          <label>
            House #
            <input type="number" bind:value={rateHouse} placeholder="e.g. 1" />
          </label>
          {#if cards[Number(rateHouse)]}
            <p class="hint">Now: {rateWords(cards[Number(rateHouse)])}{cards[Number(rateHouse)].rateFresh ? "" : ratePending[Number(rateHouse)] ? ". A new rate is waiting for a block." : cards[Number(rateHouse)].bid ? ". Older than 24 hours: it can't issue until you post again." : ". Post one to issue notes."}</p>
          {/if}
          <label>
            It pays ({BASE_TICKER} a gram)
            <input type="number" bind:value={rateBid} placeholder="0.00100000" step="0.00000001" min="0" />
          </label>
          <label>
            It asks ({BASE_TICKER} a gram)
            <input type="number" bind:value={rateAsk} placeholder="0.00101000" step="0.00000001" min="0" />
          </label>
          {#if rateProblem}<p class="blocked-why">{rateProblem}</p>{/if}
          <button on:click={doPostRate} disabled={regBusy || !rateOk}>Post this rate</button>
          <p class="hint">The first time, this registers the key that signs your house's rates; post again once that is in a block.
            A rate waiting for a block gives way to any other action on the house (FreeBank v1.2.1): if it doesn't
            confirm, post it again after the next block.</p>
        </div>
      </div>
      {/if}
      <div class="card">
        <h3>{$noteUnit === "mg" ? "Attest the till" : `Attest its ${BASE_TICKER}`}</h3>
        <p class="muted">{$noteUnit === "mg"
          ? `A house your FreeBank node holds the keys of shows on chain the ${BASE_TICKER} it controls (its till), checked at that block. It can spend it afterwards, and it isn't seized if the house fails; only the escrow is.`
          : ATTEST_SECX_LINE}</p>
        <p class="hint role-line">{R1_HOUSE}</p>
        <div class="form">
          <label>
            House #
            <input type="number" bind:value={attestId} placeholder="e.g. 1" />
          </label>
          <button on:click={() => doAttest(parseInt(attestId))} disabled={regBusy || !attestId}>{$noteUnit === "mg" ? "Attest the till" : `Attest its ${BASE_TICKER}`}</button>
        </div>
      </div>
      <div class="card" data-testid="house-mint">
        <h3>Tokens: your house's mint</h3>
        <p class="muted">The mint issues tokens redeemable for your house's notes, from its own server. The house's keys stay
          here: the mint issues nothing until you record its keyset, and its batch locks need your approval.</p>
        <h4>Record the mint's keyset</h4>
        <div class="form">
          <label>
            The mint's keyset.json (in its folder on the server), pasted whole
            <textarea rows="3" bind:value={ksText} on:input={() => { ks = null; ksError = ""; }} placeholder={'{"house":…,"keysetid":"00…","keys":[…],"postingpubkey":"02…"}'}></textarea>
          </label>
          <button on:click={checkKeyset} disabled={!ksText.trim()}>Check it</button>
          <Answer bind:message={ksError} cls="blocked-why" />
          {#if ks}
            <div class="house-stats">
              <div><span class="stat-label">House</span> #{ks.house}</div>
              <div><span class="stat-label">Keyset</span> <span><span class="mono">{ks.keysetid}</span> · {ks.keys.length} keys, its id checked</span></div>
              <div><span class="stat-label">Posts signed by</span> <span class="mono small">{ks.postingpubkey}</span></div>
            </div>
            {#if ksPending[ks.keysetid] && !ksOnChain?.some((k) => k.id === ks?.keysetid)}
              <p class="muted small">Recorded, waiting for a block (transaction <span class="mono">{ksPending[ks.keysetid].slice(0, 16)}…</span>). Check it again once it's in a block ({$network.block_wait}).</p>
            {:else if ksOnChain?.some((k) => k.id === ks?.keysetid)}
              <p class="muted small">Already recorded{ksOnChain.find((k) => k.id === ks?.keysetid)?.postingpubkey === ks.postingpubkey ? "." : ", with another posting key: the mint needs a new keyset."}</p>
            {:else}
              <button on:click={recordKeyset} disabled={regBusy}>{regBusy ? "…" : `Record it for ${houseWord(ks.house)}`}</button>
              <p class="hint">Needs this house's keys on your FreeBank node, and a small fee.</p>
            {/if}
          {/if}
        </div>
        <h4>Approve a batch lock</h4>
        <p class="muted small">On the mint's server, in its folder:
          <span class="mono">F=$(cat float-address) &amp;&amp; [ -n "$F" ] &amp;&amp; freebank-cli createnotelock &lt;house&gt; &lt;units&gt; 0.001 "$F"</span>.
          Paste what it prints. The mint's wallet pays the fee.</p>
        <div class="form">
          <label>
            What createnotelock printed (or just its hex)
            <textarea rows="2" bind:value={lockHex} on:input={() => (lockShown = null)} placeholder={'{"hex": "0d000000…", …}'}></textarea>
          </label>
          <button on:click={checkLock} disabled={regBusy || !lockHex.trim()}>Check it</button>
          {#if lockShown}
            <div class="house-stats">
              <div><span class="stat-label">Locks</span> {fmtEcx(lockShown.units)} {BASE_TICKER} of House #{lockShown.house}'s notes as token backing</div>
              <div><span class="stat-label">Takes notes held at</span> <span class="mono small">{lockShown.holder}</span></div>
            </div>
            <label>
              The mint's float address (float in its keyset.json; remembered here)
              <input type="text" class="mono" bind:value={lockFloat} placeholder="X…" />
            </label>
            {#if floatOk && lockFloat.trim() !== lockShown.holder}
              <p class="blocked-why">This lock takes notes from {lockShown.holder}, not the mint's float: don't send it. A customer's
                notes may sit there, waiting for room. Make the lock again with the float's address.</p>
            {/if}
            <button on:click={sendLock} disabled={regBusy || !floatOk || lockFloat.trim() !== lockShown.holder}>{regBusy ? "…" : "Approve and send"}</button>
          {/if}
        </div>
      </div>
      <!-- v0.7.0: netting here counts sECX at par; on a gram-notes chain it waits for its gram screens. -->
      {#if $noteUnit !== "mg"}
      <div class="card" data-testid="house-netting">
        <h3>Settle with other houses: netting</h3>
        <p class="muted">The Edinburgh exchange: each house hands in the other houses' notes it holds, they're all
          burned, and only each house's net is paid, in {BASE_TICKER} at par. A round passes from house to house as a
          block of text: everyone joins, then funds, then signs; the last signature sends it. Every house signs, so
          nothing is settled without you.</p>
        <div class="form">
          <label>
            Your house #
            <input type="number" bind:value={netOwn} placeholder="e.g. 1" />
          </label>
          <h4>Start a round</h4>
          <label>
            The other houses, by number
            <input type="text" bind:value={netOthers} placeholder="e.g. 2, 3, 4" />
          </label>
          <button on:click={startNetting} disabled={regBusy || !netOwn || !netOthers.trim()}>{regBusy ? "…" : "Start a round"}</button>
          <h4>A round you were given</h4>
          <label>
            The round, pasted whole
            <textarea rows="3" bind:value={netText} on:input={() => { netRound = null; netOut = ""; netWaiting = []; }} placeholder="the hex another house passed you"></textarea>
          </label>
          <button on:click={() => decodeNetting(netText)} disabled={regBusy || !netText.trim()}>Check it</button>
          {#if netWaiting.length}
            <p class="muted small">Your notes are first being moved onto one key ({netWaiting.length} transfer{netWaiting.length > 1 ? "s" : ""}).
              Once they're in a block, do the same step again.</p>
            <button on:click={consolidated} disabled={regBusy}>They're in a block?</button>
          {/if}
          {#if netRound}
            <div class="house-stats">
              <div><span class="stat-label">Stage</span> {netRound.stage}{netRound.stage !== "complete" ? `, expires at block ${netRound.expiryheight}` : ""}</div>
              <div><span class="stat-label">Started by</span> {nameOf(houses, netRound.starter)}{netRound.starter === netOwn ? " (yours)" : ""}, who pays its fee of {netRound.fee} {BASE_TICKER}</div>
              {#each netRound.houses as h}
                {@const part = netRound.parts.find((p) => p.house === h)}
                {@const n = netRound.nets?.find((x) => x.house === h)}
                <div>
                  <span class="stat-label">{nameOf(houses, h)}{h === netOwn ? " (yours)" : ""}</span>
                  <span>
                    {#if !part}not joined yet{:else}
                      hands in {part.bundles.length ? part.bundles.map((b) => `${fmtEcx(b.units)} of ${nameOf(houses, b.issuer)}`).join(", ") : "nothing"}
                    {/if}
                    {#if n}{` · ${n.net > 0 ? `receives ${fmtEcx(n.receives)} ${BASE_TICKER}` : n.net < 0 ? `pays ${fmtEcx(n.pays)} ${BASE_TICKER}` : "settles even"}`}{/if}{#if part?.funded}{" · funded"}{/if}{#if netRound.signed.includes(h)}{" · signed"}{/if}
                  </span>
                </div>
              {/each}
            </div>
            {#if netStep}
              {#if netRound.error}<p class="blocked-why">{netRound.error}</p>{/if}
              {#if netStep.kind === "join"}
                <button on:click={() => nettingAct("join")} disabled={regBusy || netWaiting.length > 0}>{regBusy ? "…" : `Join for ${houseWord(netOwn)}`}</button>
                <p class="hint">Adds every confirmed note of the other houses your house holds.</p>
              {:else if netStep.kind === "fund"}
                <button on:click={() => nettingAct("fund")} disabled={regBusy}>{regBusy ? "…" : `Fund ${houseWord(netOwn)}'s part`}</button>
                <p class="hint">Sets aside the coins paying your net at par{netRound.starter === netOwn ? `, and the round's fee (${netRound.fee} ${BASE_TICKER})` : ""};
                  a house owing nothing still marks its part funded. Your FreeBank node holds those coins for the round until it's
                  sent, or until the FreeBank node restarts.</p>
              {:else if netStep.kind === "sign"}
                <button on:click={() => nettingAct("sign")} disabled={regBusy}>{regBusy ? "…" : `Sign for ${houseWord(netOwn)}`}</button>
                <p class="hint">Signing agrees to every bundle, net and payment above{netRound.starter === netOwn ? `, and to paying the round's fee` : ""}. The last signature sends the round.</p>
              {:else if netStep.kind === "done"}
                <p class="muted small">Every house has signed: the last signature sent the round.</p>
              {:else}
                <p class="muted small">{netStep.why}</p>
              {/if}
            {/if}
          {/if}
          {#if netOut}
            <label>
              Pass this round on to the next house
              <textarea rows="3" readonly class="mono small" value={netOut}></textarea>
            </label>
            <button on:click={() => navigator.clipboard?.writeText(netOut)}>Copy</button>
          {/if}
        </div>
      </div>
      {:else}
      <div class="card" data-testid="house-netting-grams">
        <h3>Settle with other houses: netting</h3>
        <p class="muted">Netting on a gram-notes chain is from the command line for now.</p>
      </div>
      {/if}
      </details>
    {:else if seg === "pools"}
      {#if $noteUnit === "mg" && !$notePoolsOpen}
        <div class="card" data-testid="pools-grams">
          <h3>Pools</h3>
          <p class="muted">No pools on this chain yet. FreeBank doesn't hold, count or check gold tokens: they live on
            Ethereum, and a house names in its charter the ones it pays out.</p>
        </div>
      {/if}
      {#if $noteUnit === "sat" || $notePoolsOpen}
      <!-- Pools (M3): notes ⇄ sECX, a constant-product pool -->
      {#if locked.lp}
        <div class="card locked-read">
          <p>Your wallet is locked: this FreeBank node lists notes, pool shares and bills only while it's unlocked.</p>
          <button on:click={unlockAll}>Unlock</button>
        </div>
      {/if}
      {#if pools.length > 0}
      <div class="card">
        <div class="notes-head">
          <h2>My pool shares</h2>
          <button class="link-btn" on:click={() => loadPools(true)} disabled={poolsLoading}>
            {poolsLoading ? "…" : "Refresh"}
          </button>
        </div>
        {#if locked.lp}
          <p class="muted small">—</p>
        {:else if myLp.length === 0}
          <p class="muted">You haven't added to any pool. Adding to one below earns a share of its swap fees.</p>
        {:else}
          {#each myLp as lp}
            <div class="note-row">
              <div class="note-top">
                <div>
                  <span class="note-house">Pool #{lp.pool_id}</span>
                  <span class="badge badge-o">{pct(lp.share_bps)}</span>
                </div>
                <div class="note-units">{lp.lp_units.toLocaleString()} shares · fee {pct(lp.fee_bps)}</div>
              </div>
              <div class="house-stats">
                <div><span class="stat-label">My share</span> {pct(lp.share_bps)} of {lp.lp_supply.toLocaleString()} shares</div>
                <div><span class="stat-label">Underlying notes</span> {A.fmt(lp.my_note_units)}</div>
                <div><span class="stat-label">Underlying {BASE_TICKER}</span> {fmtEcx(lp.my_btx_sats)} {BASE_TICKER}</div>
              </div>
            </div>
          {/each}
        {/if}
      </div>

      {/if}

      <div class="card">
        <div class="notes-head">
          <h2>Pools</h2>
          <button class="link-btn" on:click={() => loadPools(true)} disabled={poolsLoading}>
            {poolsLoading ? "…" : "Refresh"}
          </button>
        </div>
        <p class="muted">A pool swaps a house's notes for {BASE_TICKER} and back, at a price set by what it holds. Swap here, or put notes and {BASE_TICKER} in a pool to earn a share of its fees.</p>
        {#if pools.length === 0}
          {#if said("pools")}
          <div class="empty">
            <p>No pools on this network yet.</p>
            {#if houses.length > 0 || said("houses")}
            <p class="muted small">
              {houses.length === 0
                ? "Each pool trades one house's notes, so pools come after houses, and there are no houses yet."
                : "A house's note holders can seed the first one below."}
            </p>
            {/if}
          </div>
          {/if}
        {:else}
          {#each pools as p}
            <div class="note-row">
              <div class="note-top">
                <div>
                  <span class="note-house">Pool #{p.pool_id}</span>
                  <span class="badge badge-o">fee {pct(p.fee_bps)}</span>
                </div>
                <div class="note-units">{price(p)}</div>
              </div>
              <div class="house-stats">
                <div><span class="stat-label">Note reserve</span> {A.fmt(p.note_reserve)}</div>
                <div><span class="stat-label">{BASE_TICKER} reserve</span> {fmtEcx(p.btx_reserve)} {BASE_TICKER}</div>
                <div><span class="stat-label">Pool shares</span> {p.lp_supply.toLocaleString()}</div>
              </div>
              <div class="note-actions">
                <button on:click={() => startPoolAction("swap", p.pool_id)}>Swap</button>
                <button on:click={() => startPoolAction("add", p.pool_id)}>Add</button>
                <button on:click={() => startPoolAction("remove", p.pool_id)}>Remove</button>
              </div>
              {#if poolAction && poolAction.poolId === p.pool_id}
                <div class="note-form">
                  {#if poolAction.type === "swap"}
                    <div class="conn-modes">
                      <button
                        class:active={swapDir === "noteforbtx"}
                        on:click={() => (swapDir = "noteforbtx")}
                      >Note → {BASE_TICKER}</button>
                      <button
                        class:active={swapDir === "btxfornote"}
                        on:click={() => (swapDir = "btxfornote")}
                      >{BASE_TICKER} → Note</button>
                    </div>
                    <label>
                      {swapDir === "noteforbtx" ? `Notes in (${A.label})` : `${BASE_TICKER} in`}
                      <input type="number" bind:value={poolAmountIn} placeholder={swapDir === "noteforbtx" && A.unit === "mg" ? "0.000" : "0.00000000"} step={swapDir === "noteforbtx" && A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
                    </label>
                    <label>
                      {swapDir === "noteforbtx" ? `Least ${BASE_TICKER} out` : `Least notes out (${A.label})`}
                      <input type="number" bind:value={poolMinOut} placeholder="empty or 0 = no slippage limit" step={swapDir === "btxfornote" && A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
                    </label>
                  {:else if poolAction.type === "add"}
                    <label>
                      Notes ({A.label})
                      <input type="number" bind:value={poolAddNoteEcx} placeholder={A.unit === "mg" ? "0.000" : "0.00000000"} step={A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
                    </label>
                    <label>
                      {BASE_TICKER}
                      <input type="number" bind:value={poolAddEcx} placeholder="0.00000000" step="0.00000001" min="0" />
                    </label>
                    <p class="hint">Liquidity is deposited pro-rata to the pool's current ratio; excess is refunded.</p>
                  {:else}
                    <label>
                      Shares to take out
                      <input type="number" bind:value={poolRemoveLp} placeholder="shares" />
                    </label>
                    <p class="hint">Gives back your shares and pays you their notes and {BASE_TICKER} at the pool's current ratio.</p>
                  {/if}
                  <div class="note-form-actions">
                    <button on:click={submitPoolAction} disabled={poolBusy}>
                      {poolBusy ? "…" : poolAction.type === "swap" ? "Swap" : poolAction.type === "add" ? "Add liquidity" : "Remove liquidity"}
                    </button>
                    <button class="secondary" on:click={() => (poolAction = null)}>Cancel</button>
                  </div>
                </div>
              {/if}
            </div>
          {/each}
        {/if}
      </div>

      {#if houses.length > 0}
      <details class="advanced tools">
        <summary>House tools: create a pool</summary>
      <div class="card">
        <h3>Create a pool</h3>
        <p class="muted">Seed a new note/{BASE_TICKER} pool. The pool id is the house id whose notes it trades. You supply both sides of its starting liquidity.</p>
        <p class="hint role-line">{R4_POOL}</p>
        <div class="form">
          <label>
            Pool id (house id)
            <input type="number" bind:value={createPoolId} placeholder="e.g. 1" />
          </label>
          <label>
            Seed notes ({A.label})
            <input type="number" bind:value={createNoteEcx} placeholder={A.unit === "mg" ? "0.000" : "0.00000000"} step={A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
          </label>
          <label>
            Seed {BASE_TICKER}
            <input type="number" bind:value={createEcx} placeholder="0.00000000" step="0.00000001" min="0" />
          </label>
          <label>
            Fee (hundredths of a percent: 30 = 0.3%)
            <input type="number" bind:value={createFeeBps} placeholder="e.g. 30" />
          </label>
          {#if createPoolId && typeOf(houses, createPoolId) !== "open"}
            <p class="blocked-why">House #{createPoolId} is members only: its notes can't go into a pool.</p>
          {/if}
          <button on:click={doCreatePool} disabled={poolBusy || !createPoolId || !createNoteEcx || !createEcx || typeOf(houses, createPoolId) !== "open"}>
            {poolBusy ? "…" : "Create pool"}
          </button>
        </div>
      </div>
      </details>
      {/if}
      {/if}
    {:else if seg === "bills"}
      <!-- Bills (M4): bills of exchange — the discount-house asset side -->
      {#if locked.bills}
        <div class="card locked-read">
          <p>Your wallet is locked: this FreeBank node lists notes, pool shares and bills only while it's unlocked.</p>
          <button on:click={unlockAll}>Unlock</button>
        </div>
      {/if}
      <div class="card">
        <div class="notes-head">
          <h2>My bills</h2>
          <button class="link-btn" on:click={() => loadBills(true)} disabled={billsLoading}>
            {billsLoading ? "…" : "Refresh"}
          </button>
        </div>
        {#if A.unit === "mg"}
          <p class="muted">A bill is a promise to pay, on a set date, an amount set in grams of gold: repaid in {BASE_TICKER} at the highest rate its reference house asked in the last 30 days, whoever holds the bill, or in a house's notes at par once that house holds it, with a bond in {BASE_TICKER} held until then. Here are the bills you hold, wrote, or agreed to pay.</p>
        {:else}
          <p class="muted">A bill is a promise to pay a set amount of {BASE_TICKER} on a set date, with a bond held until then. Here are the bills you hold, wrote, or agreed to pay.</p>
        {/if}
        {#if locked.bills}
          <p class="muted small">—</p>
        {:else if bills.length === 0}
          {#if said("bills")}
          <div class="empty">
            <p>You have no bills yet.</p>
            <p class="muted small">
              {balance > 0
                ? "Issue one under House tools, or share a bill key so someone can hand a bill to you."
                : "Someone can hand a bill to you: share a bill key below."}
            </p>
          </div>
          {/if}
        {:else}
          {#each bills as b}
            <div class="note-row">
              <div class="note-top">
                <div>
                  <span class="note-house">Bill #{b.id}</span>
                  <span class="badge badge-bill-{b.status}">{BILL_STATUS[b.status] ?? b.status}</span>
                </div>
                <div class="note-units">{A.fmt(faceUnits(b))}</div>
              </div>
              <div class="house-stats">
                {#if A.unit === "mg" && b.status === "a"}
                  <div><span class="stat-label">Paid in {BASE_TICKER}</span> {faceWorth(b) !== null ? `about ${fmtEcx(faceWorth(b) ?? 0)} ${BASE_TICKER}: its reference house's highest ask of the last 30 days, plus 0.5%` : `at its reference house's highest ask of the last 30 days, plus 0.5%${b.owner_house_id ? ", or in the lending house's notes at par" : ""}`}</div>
                {/if}
                <div><span class="stat-label">Bond</span> {b.escrow} {BASE_TICKER}</div>
                {#if b.status === "a"}<div><span class="stat-label">Matures</span> {b.maturity_height > height ? `in about ${days(b.maturity_height - height)}` : "now"} (block {b.maturity_height}), then {days(b.grace_blocks)} to pay</div>{/if}
                {#if canClaimBond(b, height)}
                  <div class="soft-error" data-testid="bill-past-due"><span class="stat-label">Past due</span> not paid in time: you can claim the bond</div>
                {/if}
                {#if b.roles && b.roles.length}
                  <div><span class="stat-label">Your role</span> {b.roles.join(", ")}</div>
                {/if}
                {#if b.owner_house_id}
                  <div><span class="stat-label">Lent by</span> {nameOf(houses, b.owner_house_id)}</div>
                {/if}
              </div>
              <div class="note-actions">
                <button on:click={() => { billAction = { type: "endorse", id: b.id }; endorsePubkey = ""; }} disabled={b.status !== "a"}>Endorse</button>
                <button on:click={() => startRetire(b)} disabled={billBusy || b.status !== "a"}>{repayNotes(b) > 0 ? "Repay" : "Retire"}</button>
                <button on:click={() => doClaimBillEscrow(b.id)} disabled={billBusy || !canClaimBond(b, height)}>Claim the bond</button>
              </div>
              {#if billAction && billAction.type === "retire" && billAction.id === b.id}
                <div class="note-form" data-testid="repay-in-notes">
                  <p class="small">
                    {nameOf(houses, b.owner_house_id ?? 0)} holds this bill, so you can repay it in the house's own notes: they
                    go back to the house, at par. You hold {A.fmt(repayNotes(b))} of them that you can use.
                  </p>
                  <label>
                    In notes ({A.label})
                    <input type="number" bind:value={retireNotes} step={A.unit === "mg" ? "0.001" : "0.00000001"} min="0" />
                  </label>
                  <p class="hint">
                    The rest, {A.fmt(Math.max(0, faceUnits(b) - (A.parse(retireNotes) ?? 0)))},
                    is paid in {BASE_TICKER}{A.unit === "mg" ? " at its reference house's highest ask of the last 30 days, plus 0.5%" : ""}; your bond comes back.
                  </p>
                  <Answer bind:message={retireError} cls="soft-error small" />
                  <div class="note-form-actions">
                    <button on:click={() => retireInNotes(b)} disabled={billBusy || !retireNotes} data-testid="repay-notes">
                      {billBusy ? "…" : "Repay"}
                    </button>
                    <button class="secondary" on:click={() => doRetireBill(b.id, 0)} disabled={billBusy}>All in {BASE_TICKER}</button>
                    <button class="secondary" on:click={() => { billAction = null; retireError = ""; }}>Cancel</button>
                  </div>
                </div>
              {/if}
              {#if billAction && billAction.type === "endorse" && billAction.id === b.id}
                <div class="note-form">
                  <label>
                    Hand it to (their bill key)
                    <input type="text" bind:value={endorsePubkey} placeholder="02…" />
                  </label>
                  <div class="note-form-actions">
                    <button on:click={doEndorseBill} disabled={billBusy || !endorsePubkey}>
                      {billBusy ? "…" : "Endorse bill"}
                    </button>
                    <button class="secondary" on:click={() => (billAction = null)}>Cancel</button>
                  </div>
                </div>
              {/if}
            </div>
          {/each}
        {/if}
      </div>

      <div class="card">
        <h3>Receive a bill</h3>
        <p class="muted">Share a new bill key so someone can hand a bill to you.</p>
        <p class="hint">A bill handed to you shows in your bills once its block is in ({$network.block_wait}). Pay for
          it, or hand over goods, only once it shows here: until then it can still be taken back.</p>
        {#if newBillPubkey}
          <div class="address-display">
            <code>{newBillPubkey}</code>
            <button on:click={() => navigator.clipboard.writeText(newBillPubkey)}>Copy</button>
          </div>
        {/if}
        <button on:click={getBillPubkey}>New bill key</button>
      </div>

      <details class="advanced tools">
        <summary>House tools: issue a bill</summary>
      <div class="card">
        <h3>Issue a bill</h3>
        <p class="muted">Draw and accept a bill: a dated promise for a face amount, with a bond the holder can claim if it isn't paid.</p>
        <p class="hint role-line" data-testid="notice-bill">{R5_BILL}</p>
        <div class="form">
          <label>
            Description
            <input type="text" bind:value={billBody} placeholder="e.g. 90-day trade bill" />
          </label>
          <label>
            Face amount ({A.label}){A.unit === "mg" ? ", repaid in sECX at the reference house's highest ask of the last 30 days, or in a house's notes at par once that house holds the bill" : ""}
            <input type="number" bind:value={billAmount} placeholder={A.unit === "mg" ? "e.g. 50.000" : "e.g. 1.0"} step={A.unit === "mg" ? "0.001" : "0.00000001"} />
          </label>
          {#if A.unit === "mg"}
            <label>
              Reference house: whoever holds the bill, what is repaid in {BASE_TICKER} is priced at this house's highest
              ask of the last 30 days
              <select bind:value={billRefHouse}>
                <option value="">Choose a house with a rate</option>
                {#each rateHouses as h (h.id)}
                  <option value={String(h.id)}>#{h.id} · {h.classid}: {fmtEcx(cards[h.id]?.ask30 ?? 0)} {BASE_TICKER} a gram</option>
                {/each}
              </select>
            </label>
            {#if rateHouses.length === 0 && said("houses")}<p class="blocked-why">No house has posted a rate yet, and a bill needs one to refer to.</p>{/if}
          {/if}
          <label>
            Escrow bond ({BASE_TICKER})
            <input type="number" bind:value={billEscrow} placeholder="e.g. 0.1" step="0.00000001" />
          </label>
          <label>
            Matures in (FreeBank blocks, about 144 a day){billMatureIn ? `: about ${days(parseInt(billMatureIn) || 0)}` : ""}
            <input type="number" bind:value={billMatureIn} placeholder="1000" />
          </label>
          <label>
            Then blocks to pay it in{billGrace ? `: about ${days(parseInt(billGrace) || 0)}` : ""}
            <input type="number" bind:value={billGrace} placeholder="1008" />
          </label>
          <button on:click={doIssueBill} disabled={billBusy || !billAmount || !billEscrow || balance === 0 || (A.unit === "mg" && !billRefHouse)}>
            {billBusy ? "…" : "Issue bill"}
          </button>
          {#if balance === 0}<p class="blocked-why">Issuing a bill takes a bond in sECX. {NEED_COINS}</p>{/if}
        </div>
      </div>
      </details>
{/if}
<span bind:this={lastMark} hidden></span>

<style>
  /* The issuer's forms, folded at the foot of each segment (v0.2.6), in the app's fold (.advanced, v0.2.7: the
     walk-through found its ▶ unlike the others). The forms' cards lie flat inside it. */
  .tools {
    margin-top: 8px;
    margin-bottom: 14px;
  }
  /* The family rules' registered claims, under My notes. */
  .claims {
    margin-top: 18px;
  }
  .claims > .hint {
    margin: 6px 0 12px;
  }
  .claim-line {
    margin: 8px 0 10px;
  }
  .tools > :global(.card) {
    background: transparent;
    border: none;
    border-radius: 0;
    padding: 4px 0 14px;
    margin: 0;
  }
  .tools > :global(.card + .card) {
    border-top: 1px solid var(--border-color);
    padding-top: 14px;
  }
  .locked-read {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }
  .locked-read p {
    margin: 0;
  }
  .house-card {
    margin: 0.4rem 0;
  }
  .disclosure {
    border-left: 2px solid var(--border-color);
    padding-left: 0.6rem;
  }
</style>
