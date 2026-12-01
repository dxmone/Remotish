<script lang="ts">
  // Modal dialog med mörkad bakgrund. Esc stänger, fokus hamnar i första fältet.
  import type { Snippet } from "svelte";
  import { X } from "@lucide/svelte";

  let { title, subtitle = "", width = 440, onclose, children, footer }: {
    title: string;
    subtitle?: string;
    width?: number;
    onclose: () => void;
    children: Snippet;
    footer?: Snippet;
  } = $props();

  let panel: HTMLDivElement;

  $effect(() => {
    const first = panel?.querySelector<HTMLElement>("input, select, textarea, button.primary");
    first?.focus();
  });
</script>

<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="scrim" onclick={onclose} onkeydown={(e) => e.key === "Escape" && onclose()}>
  <div
    class="panel"
    style:width="{width}px"
    role="dialog"
    aria-modal="true"
    aria-label={title}
    tabindex="-1"
    bind:this={panel}
    onclick={(e) => e.stopPropagation()}
  >
    <header>
      <div>
        <h2>{title}</h2>
        {#if subtitle}<p class="muted">{subtitle}</p>{/if}
      </div>
      <button class="btn ghost icon sm" aria-label="Stäng" onclick={onclose}><X size={16} /></button>
    </header>
    <div class="body">{@render children()}</div>
    {#if footer}<footer>{@render footer()}</footer>{/if}
  </div>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    background: var(--scrim);
    backdrop-filter: blur(3px);
    display: grid;
    place-items: start center;
    padding: min(12vh, 96px) 16px 16px;
    overflow: auto;
    z-index: 50;
    animation: fade var(--fast) var(--ease);
  }
  .panel {
    max-width: calc(100vw - 48px);
    /* Får aldrig gå utanför fönstret: kroppen scrollar, rubrik och knappar syns alltid. */
    max-height: calc(100vh - min(12vh, 96px) - 16px);
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-lg);
    outline: none;
    animation: rise 160ms var(--ease);
  }
  header {
    flex: none;
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--space-3);
    padding: var(--space-4) var(--space-4) 0 var(--space-5);
  }
  h2 {
    margin: 4px 0 0;
    font: 600 var(--text-lg) var(--font-display);
  }
  p {
    margin: 4px 0 0;
    font-size: var(--text-sm);
  }
  .body {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
    padding: var(--space-4) var(--space-5);
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    user-select: text;
  }
  footer {
    flex: none;
    display: flex;
    justify-content: flex-end;
    gap: var(--space-2);
    padding: var(--space-3) var(--space-4);
    border-top: 1px solid var(--border);
    background: var(--bg);
    border-radius: 0 0 var(--radius-lg) var(--radius-lg);
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(8px) scale(0.98);
    }
  }
</style>
