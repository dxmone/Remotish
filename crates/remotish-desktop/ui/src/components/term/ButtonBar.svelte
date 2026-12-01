<script lang="ts">
  // Knappfält under terminalerna. Klick skickar knappens text till
  // aktiv session eller alla; snabbmenyn väljer mål för ett enskilt tryck.
  import { Plus, Pencil, Radio, Send, Users } from "@lucide/svelte";
  import ContextMenu, { type MenuItem } from "../ContextMenu.svelte";
  import ButtonEditor from "./ButtonEditor.svelte";
  import { term } from "../../lib/term-state.svelte";
  import { app } from "../../lib/state.svelte";

  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let editIndex = $state<number | null>(null);

  async function press(i: number, target?: Parameters<typeof term.pressButton>[1]) {
    const n = await term.pressButton(i, target);
    if (n === 0) app.toast("Ingen ansluten session tog emot knappen", "info");
  }

  function context(e: MouseEvent, i: number) {
    e.preventDefault();
    menu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "Skicka till aktiv session", icon: Send, action: () => press(i, { kind: "active" }) },
        { label: "Skicka till alla sessioner", icon: Users, action: () => press(i, { kind: "all" }) },
        "separator",
        { label: "Redigera knappfältet…", icon: Pencil, action: () => ((editIndex = i), (term.buttonEditor = true)) },
      ],
    };
  }

  function escapePreview(t: string) {
    return t.replace(/\\r$/, " ⏎").replace(/\\r/g, " ⏎ ");
  }
</script>

<div class="bb" data-testid="button-bar">
  {#each term.buttons as b, i (i)}
    <button class="cb {b.color ?? ''}" title="{escapePreview(b.text)}{b.toAll ? ' · till alla sessioner' : ''}" data-testid="command-button" onclick={() => press(i)} oncontextmenu={(e) => context(e, i)}>
      {#if b.toAll}<Radio size={12} />{/if}
      <span>{b.label}</span>
    </button>
  {:else}
    <span class="empty">Knappfältet är tomt – knappar skickar kommandon med ett klick.</span>
  {/each}
  <div class="grow"></div>
  <button class="add" title="Redigera knappfältet" aria-label="Redigera knappfältet" data-testid="edit-buttons" onclick={() => ((editIndex = null), (term.buttonEditor = true))}>
    {#if term.buttons.length}<Pencil size={13} />{:else}<Plus size={14} />Lägg till knapp{/if}
  </button>
</div>

{#if menu}<ContextMenu {...menu} onclose={() => (menu = null)} />{/if}
{#if term.buttonEditor}<ButtonEditor focus={editIndex} onclose={() => (term.buttonEditor = false)} />{/if}

<style>
  .bb {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
    height: 40px;
    padding: 0 10px;
    border-top: 1px solid var(--border);
    background: var(--bg-sunken);
    overflow-x: auto;
    overflow-y: hidden;
  }
  .cb {
    --c: var(--text-faint);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding: 0 12px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
    border-left: 3px solid var(--c);
    background: var(--surface);
    color: var(--text);
    font-size: var(--text-xs);
    font-weight: 500;
    white-space: nowrap;
    cursor: pointer;
    flex: none;
    transition: background var(--fast) var(--ease), transform var(--fast) var(--ease);
  }
  .cb:hover {
    background: var(--surface-hover);
  }
  .cb:active {
    transform: translateY(1px);
  }
  .cb :global(svg) {
    color: var(--c);
  }
  .cb.accent {
    --c: var(--accent);
  }
  .cb.green {
    --c: var(--success);
  }
  .cb.amber {
    --c: var(--warning);
  }
  .cb.red {
    --c: var(--danger);
  }
  .cb.cyan {
    --c: var(--info);
  }
  .empty {
    font-size: var(--text-xs);
    color: var(--text-faint);
    white-space: nowrap;
  }
  .grow {
    flex: 1;
  }
  .add {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding: 0 9px;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-sm);
    background: none;
    color: var(--text-muted);
    font-size: var(--text-xs);
    cursor: pointer;
    flex: none;
  }
  .add:hover {
    color: var(--text);
    border-color: var(--text-faint);
  }
</style>
