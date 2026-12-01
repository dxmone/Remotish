<script lang="ts">
  // Synka ändringar från offlinetiden (OfflineSync): en rad per
  // ändring, nyast först, ikryssad som standard. Objekt som tagits bort i databasen under tiden kan inte
  // synkas (symbolen för borttaget, rutan går inte att kryssa i); värden som ändrats i databasen får en
  // varningssymbol men kan synkas. "Synka" skickar de valda i en transaktion; "Avbryt" kastar ändringarna.
  import { onMount } from "svelte";
  import { RefreshCw, TriangleAlert, Trash2, CircleAlert } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { dataApi, type SyncEntry } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let entries = $state<SyncEntry[]>([]);
  let environment = $state("");
  let selected = $state<Record<number, boolean>>({});
  let error = $state("");
  let busy = $state(false);
  let confirmDiscard = $state(false);

  const count = $derived(entries.filter((e) => e.status !== "deleted" && selected[e.index]).length);

  onMount(async () => {
    try {
      const v = await dataApi.syncGet();
      if (!v) {
        data.closeSync();
        return;
      }
      environment = v.environment;
      entries = v.entries;
      const s: Record<number, boolean> = {};
      for (const e of v.entries) s[e.index] = e.status !== "deleted";
      selected = s;
    } catch (e) {
      error = errorText(e);
    }
  });

  function all(on: boolean) {
    for (const e of entries) if (e.status !== "deleted") selected[e.index] = on;
  }

  async function sync() {
    busy = true;
    error = "";
    try {
      const r = await dataApi.syncApply(entries.filter((e) => selected[e.index] && e.status !== "deleted").map((e) => e.index));
      app.toast(`Offlinedata synkades till databasen: ${r.applied} ändringar${r.skipped ? `, ${r.skipped} hoppades över` : ""}`, "success");
      await Promise.all([app.refreshInfo(), app.refreshTree()]);
      data.closeSync();
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }

  async function discard() {
    if (!confirmDiscard) {
      confirmDiscard = true;
      return;
    }
    busy = true;
    try {
      const n = await dataApi.syncDiscard();
      app.toast(`${n} offlineändringar kastades`, "info");
      await Promise.all([app.refreshInfo(), app.refreshTree()]);
      data.closeSync();
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Synka offlinedata" subtitle={environment} width={760} onclose={() => {}}>
  <p class="help">Här är allt som ändrades medan du arbetade offline. Välj vad som ska synkas till databasen.</p>
  <div class="tools">
    <button class="btn sm" type="button" onclick={() => all(true)} disabled={busy}>Markera alla</button>
    <button class="btn sm" type="button" onclick={() => all(false)} disabled={busy}>Avmarkera alla</button>
  </div>
  <div class="list" data-testid="offline-sync">
    <div class="r head"><span></span><span>Tid</span><span>Åtgärd</span><span>Mål</span><span>Detaljer</span></div>
    {#each entries as e (e.index)}
      <label class="r" class:deleted={e.status === "deleted"} data-testid="sync-row" data-status={e.status} data-index={e.index}>
        <input type="checkbox" bind:checked={selected[e.index]} disabled={e.status === "deleted" || busy} data-testid="sync-check-{e.index}" />
        <span class="mono">{e.timestamp}</span>
        <span>{e.action}</span>
        <span>{e.destination}</span>
        <span class="det">
          {#if e.status === "deleted"}<Trash2 size={13} />{:else if e.status === "changed"}<CircleAlert size={13} />{/if}
          {e.status === "deleted" ? `Okänt/borttaget – ${e.details}` : e.details}
        </span>
      </label>
    {/each}
  </div>
  <div class="legend">
    <span><Trash2 size={12} /> Borttaget i databasen under tiden – kan inte synkas.</span>
    <span><CircleAlert size={12} /> Ändrat i databasen under tiden – synkas ändringen skrivs databasens värde över.</span>
  </div>
  {#if confirmDiscard}
    <div class="form-error" role="alert" data-testid="sync-confirm-discard"><TriangleAlert size={15} /> Vill du verkligen avbryta? Alla ändringar från offlinetiden kastas. Klicka Avbryt igen för att bekräfta.</div>
  {/if}
  {#if error}
    <div class="form-error" role="alert" data-testid="sync-error"><TriangleAlert size={15} /> {error}</div>
  {/if}
  {#snippet footer()}
    <span class="footer-hint"><RefreshCw size={14} /> {count} av {entries.length} valda</span>
    <button class="btn" onclick={discard} disabled={busy} data-testid="sync-discard">Avbryt</button>
    <button class="btn primary" onclick={sync} disabled={busy} data-testid="sync-apply">Synka</button>
  {/snippet}
</Modal>

<style>
  .tools {
    display: flex;
    gap: 6px;
  }
  .list {
    max-height: 50vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
  }
  .r {
    display: grid;
    grid-template-columns: 24px 150px 90px 110px minmax(0, 1fr);
    gap: 8px;
    align-items: center;
    padding: 4px 8px;
    font-size: var(--text-sm);
    border-bottom: 1px solid var(--border);
  }
  .r.head {
    font-size: var(--text-xs);
    color: var(--text-faint);
  }
  .r.deleted {
    opacity: 0.6;
  }
  .det {
    display: flex;
    gap: 4px;
    align-items: center;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .legend {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--text-xs);
    color: var(--text-faint);
  }
</style>
