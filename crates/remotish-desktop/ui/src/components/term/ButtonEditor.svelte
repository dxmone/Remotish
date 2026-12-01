<script lang="ts">
  // Redigerare för knappfältet. Sparas i datakatalogens buttons.json.
  import { Plus, Trash2, ArrowUp, ArrowDown, Radio } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { term } from "../../lib/term-state.svelte";
  import { app } from "../../lib/state.svelte";
  import { termApi, type CommandButton } from "../../lib/api-term";
  import { errorText } from "../../lib/api";

  let { focus = null, onclose }: { focus?: number | null; onclose: () => void } = $props();

  let rows = $state<CommandButton[]>(term.buttons.map((b) => ({ ...b })));
  let saving = $state(false);
  const colors = ["", "accent", "green", "amber", "red", "cyan"];
  let list: HTMLDivElement;

  $effect(() => {
    if (focus !== null) list?.querySelectorAll<HTMLInputElement>("input.lbl")[focus]?.focus();
  });

  function add() {
    rows.push({ label: "Ny knapp", text: "\\r", toAll: false, color: null });
    queueMicrotask(() => {
      const inputs = list.querySelectorAll<HTMLInputElement>("input.lbl");
      inputs[inputs.length - 1]?.select();
    });
  }

  function move(i: number, d: number) {
    const j = i + d;
    if (j < 0 || j >= rows.length) return;
    [rows[i], rows[j]] = [rows[j], rows[i]];
  }

  async function save() {
    saving = true;
    const clean = rows.filter((r) => r.label.trim()).map((r) => ({ ...r, label: r.label.trim(), color: r.color || null }));
    try {
      await termApi.saveButtons(clean);
      term.buttons = clean;
      app.toast("Knappfältet sparades", "success");
      onclose();
    } catch (e) {
      app.toast(errorText(e), "error");
    } finally {
      saving = false;
    }
  }
</script>

<Modal title="Knappfält" subtitle="Knappar skickar text till aktiv session eller alla. \r = Enter, \t = Tab, \e = Esc, \177 = oktalt." width={720} {onclose}>
  <div class="list" bind:this={list} data-testid="button-editor">
    {#if rows.length}
      <div class="hdr"><span>Etikett</span><span>Skickar</span><span>Mål</span><span>Färg</span><span></span></div>
    {/if}
    {#each rows as r, i (i)}
      <div class="row">
        <input class="input lbl" bind:value={r.label} placeholder="Etikett" aria-label="Etikett" data-testid="button-label" />
        <input class="input mono" bind:value={r.text} placeholder="show version\r" aria-label="Text att skicka" data-testid="button-text" />
        <button class="target" class:all={r.toAll} title="Växla mellan aktiv session och alla sessioner" data-testid="button-to-all" onclick={() => (r.toAll = !r.toAll)}>
          {#if r.toAll}<Radio size={12} />Alla{:else}Aktiv{/if}
        </button>
        <div class="colors">
          {#each colors as c (c)}
            <button class="dot {c || 'none'}" class:on={(r.color ?? "") === c} aria-label="Färg {c || 'ingen'}" onclick={() => (r.color = c || null)}></button>
          {/each}
        </div>
        <div class="acts">
          <button class="btn ghost icon sm" aria-label="Flytta upp" disabled={i === 0} onclick={() => move(i, -1)}><ArrowUp size={14} /></button>
          <button class="btn ghost icon sm" aria-label="Flytta ned" disabled={i === rows.length - 1} onclick={() => move(i, 1)}><ArrowDown size={14} /></button>
          <button class="btn ghost icon sm danger" aria-label="Ta bort" onclick={() => rows.splice(i, 1)}><Trash2 size={14} /></button>
        </div>
      </div>
    {:else}
      <div class="empty">Inga knappar ännu.</div>
    {/each}
    <button class="btn ghost addrow" onclick={add} data-testid="button-add"><Plus size={15} />Ny knapp</button>
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Avbryt</button>
    <button class="btn primary" disabled={saving} onclick={save} data-testid="buttons-save">Spara</button>
  {/snippet}
</Modal>

<style>
  .list {
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-height: 52vh;
    overflow-y: auto;
    margin: 0 -4px;
    padding: 0 4px;
  }
  .hdr,
  .row {
    display: grid;
    grid-template-columns: 150px 1fr 64px 116px 88px;
    gap: 8px;
    align-items: center;
  }
  .hdr {
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--text-muted);
    padding: 0 2px;
  }
  .row .input {
    height: 30px;
    font-size: var(--text-sm);
  }
  .target {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    height: 26px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--text-xs);
    color: var(--text-muted);
    cursor: pointer;
  }
  .target.all {
    border-color: color-mix(in srgb, var(--accent) 45%, transparent);
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }
  .colors {
    display: flex;
    gap: 4px;
  }
  .dot {
    width: 15px;
    height: 15px;
    border-radius: 50%;
    border: 2px solid transparent;
    cursor: pointer;
    padding: 0;
  }
  .dot.on {
    outline: 2px solid var(--text);
    outline-offset: 1px;
  }
  .dot.none {
    background: var(--surface-active);
    border-color: var(--border-strong);
  }
  .dot.accent {
    background: var(--accent);
  }
  .dot.green {
    background: var(--success);
  }
  .dot.amber {
    background: var(--warning);
  }
  .dot.red {
    background: var(--danger);
  }
  .dot.cyan {
    background: var(--info);
  }
  .acts {
    display: flex;
    justify-content: flex-end;
  }
  .acts .danger {
    color: var(--danger);
  }
  .empty {
    padding: 14px 0;
    color: var(--text-faint);
    font-size: var(--text-sm);
  }
  .addrow {
    align-self: flex-start;
    margin-top: 4px;
  }
</style>
