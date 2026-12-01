<script lang="ts">
  // Miljöns loggar (Logs-tabellen i en Rocket-databas): anslutningshistorik, ändrings-, fel- och
  // säkerhetslogg samt loggbok. Varje logg kräver sin globala läsbehörighet
  // (ConnectionHistoryRead, ChangeLogRead, ErrorLogRead, SecurityLogRead, LogbookRead).
  import { onMount } from "svelte";
  import { History as ScrollText, RefreshCw, Lock, TriangleAlert } from "@lucide/svelte";
  import { dataApi, type LogEntry, type LogKind } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { app } from "../../lib/state.svelte";

  let { active }: { active: boolean } = $props();

  let available = $state(true);
  let kinds = $state<LogKind[]>([]);
  let selected = $state<number | null>(null);
  let rows = $state<LogEntry[]>([]);
  let filter = $state("");
  let error = $state("");
  let loading = $state(false);

  async function init() {
    try {
      const info = await dataApi.logsInfo();
      available = info.available;
      kinds = info.kinds;
      const first = kinds.find((k) => k.logType === 2 && k.allowed) ?? kinds.find((k) => k.allowed);
      if (selected === null || !kinds.find((k) => k.logType === selected)?.allowed) selected = first?.logType ?? null;
      if (selected !== null) await load(selected);
      else rows = [];
    } catch (e) {
      error = errorText(e);
    }
  }

  async function load(t: number) {
    selected = t;
    loading = true;
    error = "";
    try {
      rows = await dataApi.logs(t);
    } catch (e) {
      rows = [];
      error = errorText(e);
    } finally {
      loading = false;
    }
  }

  onMount(init);

  // Miljön kan ha bytts medan fliken var dold.
  let wasActive = false;
  $effect(() => {
    if (active && !wasActive) init();
    wasActive = active;
  });

  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter((r) => `${r.itemName} ${r.username} ${r.computer} ${r.details}`.toLowerCase().includes(q));
  });

  function when(ts: string): string {
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? ts : d.toLocaleString("sv-SE");
  }
</script>

<div class="page" data-testid="logs-page">
  <header>
    <div class="hicon"><ScrollText size={20} /></div>
    <div class="title">
      <h1>Loggar</h1>
      <p>Loggarna i den öppna Rocket-databasen{app.info ? ` (${app.info.environment})` : ""}.</p>
    </div>
    {#if selected !== null}
      <button class="btn sm" onclick={() => load(selected!)} disabled={loading} data-testid="logs-refresh"><RefreshCw size={13} /> Läs igen</button>
    {/if}
  </header>

  {#if !available}
    <div class="empty" data-testid="logs-unavailable">Loggar finns bara i Rocket-databaser. Öppna en Rocket-databas för att se loggarna.</div>
  {:else}
    <div class="tabs" role="tablist">
      {#each kinds as k (k.logType)}
        <button
          role="tab"
          aria-selected={selected === k.logType}
          class:on={selected === k.logType}
          disabled={!k.allowed}
          title={k.allowed ? k.label : `Kräver behörigheten ${k.ident}`}
          data-testid="logs-tab-{k.logType}"
          onclick={() => load(k.logType)}
        >
          {#if !k.allowed}<Lock size={12} />{/if}{k.label}
        </button>
      {/each}
    </div>
    {#if kinds.every((k) => !k.allowed)}
      <div class="empty" data-testid="logs-denied"><Lock size={15} /> Du saknar behörighet att läsa miljöns loggar (t.ex. ConnectionHistoryRead krävs).</div>
    {:else}
      <div class="toolbar">
        <input class="input" placeholder="Filtrera på objekt, användare, dator eller text" bind:value={filter} data-testid="logs-filter" />
        <span class="count">{shown.length} poster{rows.length >= 2000 ? " (de 2000 senaste)" : ""}</span>
      </div>
      {#if error}<div class="form-error" role="alert"><TriangleAlert size={15} /> {error}</div>{/if}
      <div class="table" data-testid="logs-table">
        <div class="tr head"><span>Tid</span><span>Objekt</span><span>Användare</span><span>Dator</span><span>Detaljer</span></div>
        {#each shown as r (r.id)}
          <div class="tr" data-testid="log-row">
            <span class="mono">{when(r.timestamp)}</span><span>{r.itemName}</span><span>{r.username}</span><span>{r.computer}</span><span class="details" title={r.details}>{r.details}</span>
          </div>
        {:else}
          <div class="empty">{loading ? "Läser…" : "Inga poster."}</div>
        {/each}
      </div>
    {/if}
  {/if}
</div>

<style>
  .page {
    height: 100%;
    overflow: auto;
    padding: 24px 28px;
    background: var(--bg);
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  header {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .hicon {
    display: grid;
    place-items: center;
    width: 38px;
    height: 38px;
    border-radius: var(--radius-md);
    background: var(--accent-soft);
    color: var(--accent);
  }
  .title {
    flex: 1;
  }
  h1 {
    margin: 0;
    font: 600 20px/1.2 var(--font-display);
  }
  p {
    margin: 2px 0 0;
    color: var(--text-muted);
    font-size: var(--text-sm);
  }
  .tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .tabs button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 5px 12px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    color: var(--text);
    font-size: var(--text-sm);
    cursor: pointer;
  }
  .tabs button.on {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .tabs button:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .toolbar .input {
    flex: 1;
    max-width: 420px;
  }
  .count {
    color: var(--text-muted);
    font-size: var(--text-xs);
  }
  .table {
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    background: var(--bg-elevated);
    font-size: var(--text-sm);
  }
  .tr {
    display: grid;
    grid-template-columns: 160px minmax(120px, 1fr) 130px 120px minmax(160px, 2fr);
    gap: 10px;
    padding: 6px 12px;
    border-top: 1px solid var(--border);
    align-items: baseline;
  }
  .tr.head {
    border-top: none;
    font-weight: 600;
    color: var(--text-muted);
  }
  .tr span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--text-xs);
  }
  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 16px;
    color: var(--text-muted);
  }
</style>
