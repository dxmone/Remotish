<script lang="ts">
  // Sökfält över terminalen (sök i bufferten med @xterm/addon-search).
  import { ChevronUp, ChevronDown, X, CaseSensitive, Regex } from "@lucide/svelte";

  type Finder = { find: (t: string, back?: boolean, o?: { caseSensitive?: boolean; regex?: boolean }) => boolean; clearFind: () => void };
  let { view, onclose }: { view: Finder | undefined; onclose: () => void } = $props();

  let text = $state("");
  let caseSensitive = $state(false);
  let regex = $state(false);
  let found = $state<boolean | null>(null);
  let input: HTMLInputElement;

  $effect(() => {
    input?.focus();
  });

  function run(back = false) {
    if (!text) {
      view?.clearFind();
      found = null;
      return;
    }
    found = view?.find(text, back, { caseSensitive, regex }) ?? false;
  }

  function keydown(e: KeyboardEvent) {
    if (e.key === "Escape") onclose();
    else if (e.key === "Enter") run(e.shiftKey);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
</script>

<div class="find" role="search" data-testid="find-bar">
  <input bind:this={input} class="q" placeholder="Sök i bufferten" bind:value={text} oninput={() => run()} onkeydown={keydown} class:miss={found === false} data-testid="find-input" />
  <button class="t" class:on={caseSensitive} title="Skilj på versaler" aria-label="Skilj på versaler" onclick={() => ((caseSensitive = !caseSensitive), run())}><CaseSensitive size={15} /></button>
  <button class="t" class:on={regex} title="Reguljärt uttryck" aria-label="Reguljärt uttryck" onclick={() => ((regex = !regex), run())}><Regex size={14} /></button>
  <span class="res" data-testid="find-result">{found === null ? "" : found ? "Träff" : "Ingen träff"}</span>
  <button class="t" title="Föregående (Shift+Enter)" aria-label="Föregående" onclick={() => run(true)}><ChevronUp size={15} /></button>
  <button class="t" title="Nästa (Enter)" aria-label="Nästa" onclick={() => run()}><ChevronDown size={15} /></button>
  <button class="t" title="Stäng (Esc)" aria-label="Stäng sökning" onclick={onclose}><X size={14} /></button>
</div>

<style>
  .find {
    position: absolute;
    top: 8px;
    right: 18px;
    z-index: 5;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 4px;
    border-radius: var(--radius-md);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    box-shadow: var(--shadow-lg);
    animation: drop 140ms var(--ease);
  }
  .q {
    width: 220px;
    height: 26px;
    padding: 0 8px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    font-size: var(--text-sm);
    outline: none;
    user-select: text;
  }
  .q:focus {
    border-color: var(--accent);
  }
  .q.miss {
    border-color: var(--danger);
  }
  .t {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    color: var(--text-muted);
    cursor: pointer;
  }
  .t:hover {
    background: var(--surface-hover);
    color: var(--text);
  }
  .t.on {
    color: var(--accent);
    background: var(--accent-soft);
  }
  .res {
    min-width: 64px;
    padding: 0 6px;
    font-size: var(--text-xs);
    color: var(--text-faint);
    text-align: center;
  }
  @keyframes drop {
    from {
      opacity: 0;
      transform: translateY(-4px);
    }
  }
</style>
