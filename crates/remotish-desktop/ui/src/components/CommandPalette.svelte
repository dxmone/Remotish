<script lang="ts">
  // Kommandopalett (Ctrl+K): sök bland anslutningar eller skriv en adress för snabbanslutning.
  // Den markerade anslutningen erbjuder "som <senast använda inloggning>" (Anslut som → Senast
  // använda): Skift+Enter eller klick ansluter med den, Tab byter till nästa senast använda.
  import { Search, Zap, CornerDownLeft, UserRound } from "@lucide/svelte";
  import NodeIcon from "./NodeIcon.svelte";
  import { app } from "../lib/state.svelte";
  import { data } from "../lib/data.svelte";
  import { dataApi, type ConnectAs } from "../lib/api-data";

  let query = $state("");
  let index = $state(0);
  let input: HTMLInputElement;

  const all = $derived(app.connections());
  const results = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const list = q
      ? all.filter(({ node, path }) => `${node.text} ${node.host ?? ""} ${path}`.toLowerCase().includes(q))
      : all;
    return list.slice(0, 50);
  });
  // En adress (användare@värd, schema://, COMx, cmd) erbjuds alltid som snabbanslutning.
  const quick = $derived(query.trim().length > 0 && app.canQuickConnect);
  const total = $derived(results.length + (quick ? 1 : 0));

  $effect(() => {
    void query;
    index = 0;
  });

  $effect(() => input?.focus());

  // Senast använda inloggningar för den markerade anslutningen.
  type LastUsed = { label: string; connectAs: ConnectAs };
  const cache = new Map<string, LastUsed[]>();
  let lastUsed = $state<LastUsed[]>([]);
  let asIndex = $state(0);
  const activeNode = $derived(index < results.length ? results[index].node : null);
  $effect(() => {
    const n = activeNode;
    asIndex = 0;
    if (!n || !n.rights.read || !n.rights.connectAs) {
      lastUsed = [];
      return;
    }
    const id = n.id;
    lastUsed = cache.get(id) ?? [];
    if (cache.has(id)) return;
    dataApi
      .connectAsOptions(id)
      .then((o) => {
        cache.set(id, o.lastUsed);
        if (activeNode?.id === id) lastUsed = o.lastUsed;
      })
      .catch(() => cache.set(id, []));
  });
  const as = $derived(lastUsed[asIndex] ?? null);

  function chooseAs(i: number) {
    const n = results[i]?.node;
    const ca = as;
    if (!n || !ca) return;
    close();
    data.connectAs(n.id, ca.connectAs);
  }

  function close() {
    app.paletteOpen = false;
  }

  function choose(i: number) {
    close();
    if (quick && i === results.length) app.quickConnect(query.trim());
    else if (results[i]) app.connect(results[i].node.id);
  }

  function keydown(e: KeyboardEvent) {
    if (e.key === "ArrowDown") index = (index + 1) % Math.max(total, 1);
    else if (e.key === "ArrowUp") index = (index - 1 + total) % Math.max(total, 1);
    else if (e.key === "Enter" && e.shiftKey && as) chooseAs(index);
    else if (e.key === "Enter") choose(index);
    else if (e.key === "Tab" && lastUsed.length > 1) asIndex = (asIndex + (e.shiftKey ? lastUsed.length - 1 : 1)) % lastUsed.length;
    else if (e.key === "Escape") close();
    else return;
    e.preventDefault();
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="scrim" onclick={close}>
  <div class="palette" onclick={(e) => e.stopPropagation()} role="dialog" aria-label="Anslut" tabindex="-1">
    <label class="bar">
      <Search size={18} />
      <input
        bind:this={input}
        bind:value={query}
        onkeydown={keydown}
        placeholder="Sök anslutning eller skriv adress – admin@router, rdp://server, COM3, cmd"
        data-testid="palette-input"
      />
      <span class="kbd">Esc</span>
    </label>
    <div class="list" role="listbox">
      {#each results as r, i (r.node.id)}
        <button class="item" class:active={i === index} role="option" aria-selected={i === index} onmouseenter={() => (index = i)} onclick={() => choose(i)}>
          <NodeIcon kind={r.node.kind} protocol={r.node.protocol} />
          <span class="name">{r.node.text}</span>
          <span class="path">{r.path}</span>
          <span class="host mono">{r.node.host ?? ""}</span>
          {#if i === index && as}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <span
              class="as"
              role="button"
              tabindex="-1"
              title={lastUsed.length > 1 ? "Skift+Enter ansluter som den här inloggningen, Tab byter till nästa senast använda" : "Skift+Enter ansluter som den här inloggningen"}
              onclick={(e) => {
                e.stopPropagation();
                chooseAs(i);
              }}
              data-testid="palette-connect-as"
            >
              <UserRound size={13} /> som <b>{as.label}</b>{#if lastUsed.length > 1}<span class="count">{asIndex + 1}/{lastUsed.length}</span>{/if}<span class="kbd">⇧↵</span>
            </span>
          {/if}
        </button>
      {/each}
      {#if quick}
        <button class="item quick" class:active={index === results.length} role="option" aria-selected={index === results.length} onmouseenter={() => (index = results.length)} onclick={() => choose(results.length)} data-testid="palette-quick">
          <span class="zap"><Zap size={16} /></span>
          <span class="name">Snabbanslut till <b class="mono">{query.trim()}</b></span>
          <CornerDownLeft size={14} />
        </button>
      {/if}
      {#if total === 0}
        <div class="empty muted">Inga anslutningar ännu. Skriv en adress för att ansluta direkt.</div>
      {/if}
    </div>
  </div>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 55;
    background: var(--scrim);
    backdrop-filter: blur(3px);
    display: grid;
    place-items: start center;
    padding-top: 14vh;
  }
  .palette {
    width: min(640px, calc(100vw - 48px));
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-lg);
    overflow: hidden;
    animation: rise 150ms var(--ease);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 0 16px;
    height: 54px;
    border-bottom: 1px solid var(--border);
    color: var(--text-faint);
  }
  .bar input {
    flex: 1;
    border: 0;
    outline: none;
    background: none;
    font-size: 15px;
    color: var(--text);
  }
  .list {
    max-height: 50vh;
    overflow: auto;
    padding: 6px;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    height: 38px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    text-align: left;
    cursor: pointer;
  }
  .item.active {
    background: var(--accent-soft);
  }
  .name {
    flex: none;
    max-width: 45%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .path {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-faint);
    font-size: var(--text-xs);
  }
  .host {
    color: var(--text-muted);
    font-size: var(--text-xs);
  }
  .as {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    max-width: 45%;
    padding: 2px 6px 2px 8px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    background: var(--bg-elevated);
    color: var(--text-muted);
    font-size: var(--text-xs);
    white-space: nowrap;
    overflow: hidden;
    cursor: pointer;
  }
  .as:hover {
    border-color: var(--accent);
    color: var(--text);
  }
  .as b {
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--text);
    font-weight: 600;
  }
  .as .count {
    color: var(--text-faint);
  }
  .quick .name {
    flex: 1;
    max-width: none;
  }
  .zap {
    display: grid;
    place-items: center;
    color: var(--accent);
  }
  .empty {
    padding: 18px;
    text-align: center;
    font-size: var(--text-sm);
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(-6px);
    }
  }
</style>
