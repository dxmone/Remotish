<script lang="ts" module>
  export type MenuItem =
    | {
        label: string;
        icon?: typeof import("@lucide/svelte").Plug;
        danger?: boolean;
        disabled?: boolean;
        action?: () => void;
        shortcut?: string;
        /** Undermeny ("Anslut som", "Anslut med alternativ", "Administration" …). */
        children?: MenuItem[] | (() => Promise<MenuItem[]>);
        /** Bocken i en kryssruta (t.ex. "Sortera alfabetiskt"). */
        checked?: boolean;
        testid?: string;
      }
    | "separator";
</script>

<script lang="ts">
  // Snabbmeny vid muspekaren. Stängs vid klick utanför eller Esc. Rader med `children` öppnar en
  // undermeny till höger (vid klick eller när pekaren vilar på raden).
  import { Check, ChevronRight } from "@lucide/svelte";
  import Self from "./ContextMenu.svelte";
  let { x, y, items, onclose, nested = false }: { x: number; y: number; items: MenuItem[]; onclose: () => void; nested?: boolean } = $props();

  let sub = $state<{ index: number; x: number; y: number; items: MenuItem[] } | null>(null);

  async function openSub(e: Event, i: number, item: Exclude<MenuItem, "separator">) {
    if (!item.children || item.disabled || sub?.index === i) return;
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const items = typeof item.children === "function" ? await item.children() : item.children;
    sub = { index: i, x: r.right + 2, y: r.top - 5, items: items.length ? items : [{ label: "(inga)", disabled: true }] };
  }

  let menu: HTMLDivElement;
  let pos = $state({ left: 0, top: 0 });

  $effect(() => {
    // offsetWidth/-Height: storleken utan öppningsanimationens skalning.
    const w = menu.offsetWidth, h = menu.offsetHeight;
    pos = { left: Math.max(8, Math.min(x, innerWidth - w - 8)), top: Math.max(8, Math.min(y, innerHeight - h - 8)) };
    menu.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
  });
</script>

<svelte:window onkeydown={(e) => e.key === "Escape" && onclose()} />

{#if !nested}
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="catch" onclick={onclose} oncontextmenu={(e) => (e.preventDefault(), onclose())}></div>
{/if}
<div class="menu" role="menu" bind:this={menu} style:left="{pos.left}px" style:top="{pos.top}px">
  {#each items as item, i (i)}
    {#if item === "separator"}
      <div class="sep"></div>
    {:else}
      <button
        role="menuitem"
        class:danger={item.danger}
        class:open={sub?.index === i}
        disabled={item.disabled}
        aria-haspopup={item.children ? "menu" : undefined}
        data-checked={item.checked === undefined ? undefined : item.checked}
        data-testid={item.testid}
        onmouseenter={(e) => (item.children ? openSub(e, i, item) : (sub = null))}
        onclick={(e) => {
          if (item.children) {
            openSub(e, i, item);
            return;
          }
          onclose();
          item.action?.();
        }}
      >
        <span class="ic">{#if item.checked}<Check size={15} strokeWidth={2} />{:else if item.icon}<item.icon size={15} strokeWidth={1.8} />{/if}</span>
        <span class="lbl">{item.label}</span>
        {#if item.shortcut}<span class="kbd">{item.shortcut}</span>{/if}
        {#if item.children}<span class="ic"><ChevronRight size={14} /></span>{/if}
      </button>
    {/if}
  {/each}
</div>
{#if sub}
  {#key sub}
    <Self x={sub.x} y={sub.y} items={sub.items} {onclose} nested />
  {/key}
{/if}

<style>
  .catch {
    position: fixed;
    inset: 0;
    z-index: 60;
  }
  .menu {
    position: fixed;
    z-index: 61;
    min-width: 220px;
    max-height: calc(100vh - 16px);
    overflow-y: auto;
    padding: 5px;
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    box-shadow: var(--shadow-lg);
    animation: pop 110ms var(--ease);
  }
  button {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    height: 30px;
    padding: 0 10px 0 8px;
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    font-size: var(--text-sm);
    text-align: left;
    cursor: pointer;
    outline: none;
  }
  button:hover,
  button.open,
  button:focus-visible {
    background: var(--surface-hover);
  }
  button:disabled {
    opacity: 0.45;
    cursor: default;
  }
  button.danger {
    color: var(--danger);
  }
  .ic {
    display: inline-flex;
    width: 16px;
    color: var(--text-muted);
  }
  .danger .ic {
    color: inherit;
  }
  .lbl {
    flex: 1;
  }
  .sep {
    height: 1px;
    margin: 4px 6px;
    background: var(--border);
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: scale(0.97);
    }
  }
</style>
