<script lang="ts">
  // Kommandopalett (Ctrl+K): sök bland anslutningar eller skriv en adress för snabbanslutning.
  // Den markerade anslutningen erbjuder "som <senast använda inloggning>" (Anslut som → Senast
  // använda): Skift+Enter ansluter med den och Tab byter till nästa. Klick på "som …" (eller
  // Alt+↓) visar alla val: senast använda, sparade inloggningsuppgifter och Anpassad….
  import { Search, Zap, CornerDownLeft, UserRound, ChevronDown, KeyRound, History, PenLine } from "@lucide/svelte";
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

  // Inloggningarna för den markerade anslutningen: senast använda först, sedan övriga sparade
  // inloggningsuppgifter som användaren får läsa.
  type Choice = { label: string; connectAs: ConnectAs; recent: boolean };
  const cache = new Map<string, Choice[]>();
  let choices = $state<Choice[]>([]);
  let asIndex = $state(0);
  let asOpen = $state(false);
  let pick = $state(0);
  const activeNode = $derived(index < results.length ? results[index].node : null);
  $effect(() => {
    const n = activeNode;
    asIndex = 0;
    asOpen = false;
    if (!n || !n.rights.read || !n.rights.connectAs) {
      choices = [];
      return;
    }
    const id = n.id;
    choices = cache.get(id) ?? [];
    if (cache.has(id)) return;
    dataApi
      .connectAsOptions(id)
      .then((o) => {
        const list: Choice[] = o.lastUsed.map((l) => ({ ...l, recent: true }));
        for (const c of o.credentials) {
          if (!list.some((l) => l.connectAs.kind === "credential" && l.connectAs.id === c.id))
            list.push({ label: c.folder ? `${c.folder} / ${c.name}` : c.name, connectAs: { kind: "credential", id: c.id }, recent: false });
        }
        cache.set(id, list);
        if (activeNode?.id === id) choices = list;
      })
      .catch(() => cache.set(id, []));
  });
  const recentCount = $derived(choices.filter((c) => c.recent).length);
  // Utan senast använda visas "Anslut som…" (listan), inte en förvald inloggning.
  const as = $derived(recentCount ? (choices[asIndex] ?? null) : null);

  function connectAs(i: number, ca: ConnectAs) {
    const n = results[i]?.node;
    if (!n) return;
    close();
    data.connectAs(n.id, ca);
  }

  function chooseAs(i: number) {
    if (as) connectAs(i, as.connectAs);
  }

  // Anpassad…: tillfälligt användarnamn och lösenord (som Anslut som → Anpassad… i trädet).
  function custom(i: number) {
    const n = results[i]?.node;
    if (!n) return;
    close();
    data.treeDialog = { kind: "login", title: `Anslut som – ${n.text}`, submit: (username, password) => data.connectAs(n.id, { kind: "custom", username, password }) };
  }

  function openAs() {
    asOpen = true;
    pick = as ? asIndex : 0;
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
    // Listan med inloggningar: pilar, Enter ansluter, Esc stänger listan.
    if (asOpen) {
      const n = choices.length + 1;
      if (e.key === "ArrowDown") pick = (pick + 1) % n;
      else if (e.key === "ArrowUp") pick = (pick - 1 + n) % n;
      else if (e.key === "Enter") pick < choices.length ? connectAs(index, choices[pick].connectAs) : custom(index);
      else if (e.key === "Escape" || e.key === "Tab") asOpen = false;
      else return;
      e.preventDefault();
      return;
    }
    if (e.key === "ArrowDown" && e.altKey && choices.length) openAs();
    else if (e.key === "ArrowDown") index = (index + 1) % Math.max(total, 1);
    else if (e.key === "ArrowUp") index = (index - 1 + total) % Math.max(total, 1);
    else if (e.key === "Enter" && e.shiftKey && as) chooseAs(index);
    else if (e.key === "Enter") choose(index);
    else if (e.key === "Tab" && as && choices.length > 1) asIndex = (asIndex + (e.shiftKey ? choices.length - 1 : 1)) % choices.length;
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
          {#if i === index && choices.length}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <span
              class="as"
              class:open={asOpen}
              role="button"
              tabindex="-1"
              title={as ? "Klicka för att välja en annan inloggning. Skift+Enter ansluter som den här, Tab byter." : "Välj inloggning"}
              onclick={(e) => {
                e.stopPropagation();
                if (asOpen) asOpen = false;
                else openAs();
                input?.focus();
              }}
              data-testid="palette-connect-as"
            >
              <UserRound size={13} />
              {#if as}som <b>{as.label}</b>{#if choices.length > 1}<span class="count">{asIndex + 1}/{choices.length}</span>{/if}<span class="kbd">⇧↵</span>{:else}Anslut som…{/if}
              <ChevronDown size={13} />
            </span>
          {/if}
        </button>
        {#if i === index && asOpen}
          <div class="as-list" role="listbox" aria-label="Anslut som" data-testid="palette-as-list">
            {#each choices as c, k (k)}
              <button class="as-item" class:active={pick === k} role="option" aria-selected={pick === k} onmouseenter={() => (pick = k)} onclick={() => connectAs(i, c.connectAs)} data-testid="palette-as-item">
                {#if c.recent}<History size={13} />{:else}<KeyRound size={13} />{/if}<span>{c.label}</span>{#if c.recent}<span class="tag">senast använd</span>{/if}
              </button>
            {/each}
            <button class="as-item" class:active={pick === choices.length} role="option" aria-selected={pick === choices.length} onmouseenter={() => (pick = choices.length)} onclick={() => custom(i)} data-testid="palette-as-custom">
              <PenLine size={13} /><span>Anpassad…</span>
            </button>
          </div>
        {/if}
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
  .as.open {
    border-color: var(--accent);
    color: var(--text);
  }
  .as-list {
    display: flex;
    flex-direction: column;
    margin: 2px 0 6px 34px;
    padding: 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
  }
  .as-item {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 30px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    color: var(--text-muted);
    font-size: var(--text-sm);
    text-align: left;
    cursor: pointer;
  }
  .as-item span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .as-item.active {
    background: var(--accent-soft);
    color: var(--text);
  }
  .as-item .tag {
    margin-left: auto;
    color: var(--text-faint);
    font-size: var(--text-xs);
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
