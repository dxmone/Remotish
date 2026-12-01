<script lang="ts">
  // Miljöns egna variabler ("Variables"), används som %CUSTOM_NAMN% i anslutningar och program.
  import { onMount } from "svelte";
  import { Plus, Trash2, Variable, TriangleAlert } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { dataApi } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let rows = $state<[string, string][]>([]);
  let loaded = $state(false);
  let busy = $state(false);
  let error = $state("");

  onMount(async () => {
    // Rader som lagts till medan listan lästes behålls.
    rows = [...((await app.run(() => dataApi.variables())) ?? []), ...rows];
    loaded = true;
  });

  function add() {
    rows.push(["", ""]);
    queueMicrotask(() => document.querySelector<HTMLInputElement>(`[data-testid=var-name-${rows.length - 1}]`)?.focus());
  }

  async function save(e: Event) {
    e.preventDefault();
    busy = true;
    error = "";
    try {
      const n = await dataApi.setVariables($state.snapshot(rows) as [string, string][]);
      app.toast(`Sparade ${n} variabler`, "success");
      data.close();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Miljövariabler" subtitle="Används som %CUSTOM_NAMN% i värd, användare, URL och i externa program." width={580} onclose={() => data.close()}>
  <form id="vars" onsubmit={save} data-testid="variables-dialog">
    <div class="rows" style:--grid="minmax(0, 0.8fr) minmax(0, 1.2fr) 32px">
      {#if rows.length}
        <div class="row head"><span>Namn</span><span>Värde</span><span></span></div>
      {/if}
      {#each rows as row, i (i)}
        <div class="row">
          <div class="name">
            <span class="pre mono">%CUSTOM_</span>
            <input class="input mono" bind:value={row[0]} placeholder="NAMN" aria-label="Namn" spellcheck="false" data-testid="var-name-{i}" />
          </div>
          <input class="input" bind:value={row[1]} placeholder="Värde" aria-label="Värde" data-testid="var-value-{i}" />
          <button type="button" class="btn ghost icon" title="Ta bort" aria-label="Ta bort" onclick={() => rows.splice(i, 1)}><Trash2 size={15} /></button>
        </div>
      {:else}
        {#if loaded}<div class="empty">Inga variabler. Lägg till en för t.ex. en gemensam hopp-värd eller ett kund-id.</div>{/if}
      {/each}
    </div>
    <div><button type="button" class="btn sm" onclick={add} data-testid="var-add"><Plus size={14} /> Lägg till variabel</button></div>
    {#if error}
      <div class="form-error" role="alert"><TriangleAlert size={15} /> {error}</div>
    {/if}
  </form>
  {#snippet footer()}
    <span class="footer-hint"><Variable size={14} /> Sparas i miljön</span>
    <button class="btn" onclick={() => data.close()}>Avbryt</button>
    <button class="btn primary" type="submit" form="vars" disabled={busy} data-testid="vars-ok">Spara</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .name {
    position: relative;
    display: flex;
    align-items: center;
  }
  .pre {
    position: absolute;
    left: 10px;
    font-size: var(--text-xs);
    color: var(--text-faint);
    pointer-events: none;
  }
  .name .input {
    padding-left: 72px;
  }
</style>
