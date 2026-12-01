<script lang="ts">
  // Flikfält och flikytor i huvudfönstret, med flikgrupper (dra en flik till höger-
  // eller nederkanten, eller välj i flikens snabbmeny) och lägena sida vid sida, rutnät och
  // överlappande (Window → Tile/Cascade). Flikytorna ligger alltid kvar i samma lista (de flyttas
  // bara), så att terminaler och fjärrskrivbord inte startas om när de byter plats.
  import { X, Home as HomeIcon, Circle, Settings2, SlidersHorizontal, LayoutGrid, Copy, PanelRight, PanelBottom, Rows3, Columns3, Grid2x2, Layers, SquareStack, Combine, ArrowRightLeft } from "@lucide/svelte";
  import { views } from "../lib/views";
  import NodeIcon from "./NodeIcon.svelte";
  import ContextMenu, { type MenuItem } from "./ContextMenu.svelte";
  import { app, type Tab } from "../lib/state.svelte";
  import { layout, paneRect, tabbarRect, LAYOUT_LABELS, type LayoutMode } from "../lib/layout.svelte";
  import { crtApi } from "../lib/api-crt";

  const TABBAR = 40;

  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  /** Fliken som dras (HTML5 dra och släpp; nyckeln hålls här så att testernas syntetiska händelser fungerar). */
  let dragKey = $state<string | null>(null);
  let dropZone = $state<"right" | "bottom" | null>(null);

  $effect(() => {
    layout.noteActive(app.active);
  });

  const ordered = $derived(layout.ordered());
  const groups = $derived(layout.tiling() ? [0] : layout.groups());
  const tabsOf = (g: number) => (layout.tiling() ? ordered : layout.tabsIn(g));

  function activate(tab: Tab) {
    app.active = tab.key;
  }

  async function cloneTab(tab: Tab) {
    if (tab.session === undefined) return;
    await app.run(() => crtApi.clone(tab.session!));
  }

  function layoutItems(): MenuItem[] {
    const icon: Record<LayoutMode, typeof Rows3> = { tabs: SquareStack, "tile-v": Rows3, "tile-h": Columns3, grid: Grid2x2, cascade: Layers };
    return (Object.keys(LAYOUT_LABELS) as LayoutMode[]).map((m) => ({ label: LAYOUT_LABELS[m], icon: icon[m], checked: layout.mode === m, testid: `layout-${m}`, action: () => layout.setMode(m) }));
  }

  function tabMenu(e: MouseEvent, tab: Tab) {
    e.preventDefault();
    const s = tab.session !== undefined ? app.sessions[tab.session] : null;
    const gs = layout.groups();
    const g = layout.groupOf(tab.key);
    const items: MenuItem[] = [];
    if (s?.kind === "terminal") items.push({ label: "Klona session", icon: Copy, testid: "menu-clone-session", action: () => cloneTab(tab) }, "separator");
    items.push(
      { label: "Flytta till ny flikgrupp till höger", icon: PanelRight, testid: "menu-group-right", disabled: layout.tiling() || layout.tabsIn(g).length < 2, action: () => layout.newGroup(tab.key, "row") },
      { label: "Flytta till ny flikgrupp nedanför", icon: PanelBottom, testid: "menu-group-down", disabled: layout.tiling() || layout.tabsIn(g).length < 2, action: () => layout.newGroup(tab.key, "column") },
    );
    if (gs.length > 1 && !layout.tiling()) {
      items.push(
        { label: "Flytta till flikgrupp", icon: ArrowRightLeft, testid: "menu-group-move", children: gs.filter((x) => x !== g).map((x) => ({ label: `Flikgrupp ${gs.indexOf(x) + 1}`, testid: `menu-group-${gs.indexOf(x) + 1}`, action: () => layout.moveToGroup(tab.key, x) })) },
        { label: "Samla i en flikgrupp", icon: Combine, testid: "menu-group-single", action: () => layout.single() },
      );
    }
    items.push("separator", { label: "Ordna", icon: LayoutGrid, testid: "menu-arrange", children: layoutItems() });
    if (tab.view !== "home" || app.tabs.length > 1) items.push("separator", { label: "Stäng flik", icon: X, action: () => app.closeTab(tab.key) });
    menu = { x: e.clientX, y: e.clientY, items };
  }

  function arrangeMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    menu = { x: r.left, y: r.bottom + 4, items: layoutItems() };
  }

  // ---------- dra och släpp ----------
  function dragStart(e: DragEvent, tab: Tab) {
    dragKey = tab.key;
    e.dataTransfer?.setData("text/plain", tab.key);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = "move";
  }
  function dragEnd() {
    dragKey = null;
    dropZone = null;
  }
  function overArea(e: DragEvent) {
    if (!dragKey || layout.tiling()) return;
    e.preventDefault();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    // Höger- eller nederkanten skapar en ny grupp.
    dropZone = e.clientX > r.right - r.width * 0.15 ? "right" : e.clientY > r.bottom - r.height * 0.15 ? "bottom" : null;
  }
  function dropArea(e: DragEvent) {
    if (!dragKey) return;
    e.preventDefault();
    const key = dragKey;
    const zone = dropZone;
    dragEnd();
    if (zone === "right") layout.newGroup(key, "row");
    else if (zone === "bottom") layout.newGroup(key, "column");
  }
  function dropOnGroup(e: DragEvent, g: number) {
    if (!dragKey) return;
    e.preventDefault();
    e.stopPropagation();
    const key = dragKey;
    dragEnd();
    if (!layout.tiling() && layout.groupOf(key) !== g) layout.moveToGroup(key, g);
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="area" class:tiling={layout.tiling()} data-testid="tab-area" data-layout={layout.tiling() ? layout.mode : "tabs"} data-groups={groups.length} data-dir={layout.dir} ondragover={overArea} ondrop={dropArea} ondragleave={(e) => e.currentTarget === e.target && (dropZone = null)}>
  {#each groups as g, gi (g)}
    {@const r = tabbarRect(g, TABBAR)}
    <div
      class="tabbar"
      role="tablist"
      tabindex="-1"
      data-testid="tab-group"
      data-group={gi + 1}
      style:left={r.left}
      style:top={r.top}
      style:width={r.width}
      style:height={r.height}
      ondragover={(e) => dragKey && (e.preventDefault(), e.stopPropagation(), (dropZone = null))}
      ondrop={(e) => dropOnGroup(e, g)}
    >
      {#each tabsOf(g) as tab (tab.key)}
        {@const s = tab.session !== undefined ? app.sessions[tab.session] : null}
        <div
          class="tab"
          class:active={app.active === tab.key}
          class:shown={!layout.tiling() && layout.shownIn(g) === tab.key}
          role="tab"
          aria-selected={app.active === tab.key}
          tabindex="0"
          draggable="true"
          data-testid="tab"
          data-view={tab.view}
          data-key={tab.key}
          data-session={tab.session ?? ""}
          onclick={() => activate(tab)}
          onkeydown={(e) => e.key === "Enter" && activate(tab)}
          onauxclick={(e) => e.button === 1 && app.closeTab(tab.key)}
          oncontextmenu={(e) => tabMenu(e, tab)}
          ondragstart={(e) => dragStart(e, tab)}
          ondragend={dragEnd}
        >
          {#if s}
            <NodeIcon kind="connection" protocol={s.protocol} size={15} />
            <span class="tab-title">{s.title}</span>
            <span class="dot" class:ok={s.connected} class:bad={s.closed} title={s.status}><Circle size={7} fill="currentColor" strokeWidth={0} /></span>
          {:else}
            {#if tab.view === "home"}<HomeIcon size={15} />{:else if tab.view === "settings"}<Settings2 size={15} />{:else if tab.view === "item"}<SlidersHorizontal size={15} />{/if}
            <span class="tab-title">{tab.title ?? tab.view}</span>
          {/if}
          {#if tab.view !== "home" || app.tabs.length > 1}
            <button class="tab-close" aria-label="Stäng flik" onclick={(e) => (e.stopPropagation(), app.closeTab(tab.key))}><X size={13} /></button>
          {/if}
        </div>
      {/each}
      {#if gi === groups.length - 1}
        <button class="new-tab" title="Ny anslutning (Ctrl+K)" aria-label="Ny anslutning" onclick={() => (app.paletteOpen = true)}>+</button>
        <div class="grow"></div>
        <button class="arrange" class:on={layout.mode !== "tabs" || groups.length > 1} title="Ordna sessioner: flikar, sida vid sida, rutnät, överlappande" aria-label="Ordna sessioner" data-testid="layout-menu" onclick={arrangeMenu}><LayoutGrid size={15} /></button>
      {/if}
    </div>
  {/each}

  {#each ordered as tab (tab.key)}
    {@const View = views[tab.view]}
    {@const r = paneRect(tab, TABBAR)}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="pane"
      class:hidden={!r}
      class:tile={layout.tiling() && !!r}
      class:tile-active={layout.tiling() && app.active === tab.key}
      data-testid="pane"
      data-view={tab.view}
      data-key={tab.key}
      style:left={r?.left}
      style:top={r?.top}
      style:width={r?.width}
      style:height={r?.height}
      style:z-index={r?.["z-index"]}
      onpointerdown={() => app.active !== tab.key && (app.active = tab.key)}
    >
      {#if View}
        <View {tab} active={app.active === tab.key} {...tab.props ?? {}} />
      {:else}
        <div class="missing">Okänd vy: {tab.view}</div>
      {/if}
    </div>
  {/each}

  {#if dragKey && dropZone}
    <div class="drop {dropZone}" data-testid="drop-zone"></div>
  {/if}
</div>

{#if menu}<ContextMenu {...menu} onclose={() => (menu = null)} />{/if}

<style>
  .area {
    position: relative;
    flex: 1;
    min-height: 0;
  }
  .tabbar {
    position: absolute;
    display: flex;
    align-items: flex-end;
    gap: 2px;
    padding: 0 8px;
    background: var(--bg-sunken);
    border-bottom: 1px solid var(--border);
    overflow-x: auto;
    overflow-y: hidden;
    box-sizing: border-box;
    z-index: 2;
  }
  .area[data-groups="2"] .tabbar + .tabbar,
  .area[data-groups="3"] .tabbar + .tabbar,
  .area[data-groups="4"] .tabbar + .tabbar {
    border-left: 1px solid var(--border);
  }
  .tab {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 32px;
    max-width: 240px;
    padding: 0 6px 0 12px;
    border-radius: var(--radius-sm) var(--radius-sm) 0 0;
    color: var(--text-muted);
    font-size: var(--text-sm);
    cursor: default;
    flex: none;
    outline: none;
  }
  .tab:hover {
    background: var(--surface-hover);
    color: var(--text);
  }
  .tab.shown {
    background: color-mix(in srgb, var(--bg) 60%, var(--bg-sunken));
    color: var(--text);
  }
  .tab.active {
    background: var(--bg);
    color: var(--text);
    box-shadow: inset 0 2px 0 var(--accent);
  }
  .tab-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dot {
    display: inline-flex;
    color: var(--warning);
  }
  .dot.ok {
    color: var(--success);
  }
  .dot.bad {
    color: var(--text-faint);
  }
  .tab-close {
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    border: 0;
    border-radius: var(--radius-xs);
    background: none;
    color: var(--text-faint);
    cursor: pointer;
    opacity: 0;
  }
  .tab:hover .tab-close,
  .tab.active .tab-close {
    opacity: 1;
  }
  .tab-close:hover {
    background: var(--surface-active);
    color: var(--text);
  }
  .new-tab,
  .arrange {
    align-self: center;
    width: 28px;
    height: 28px;
    margin-left: 4px;
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    color: var(--text-faint);
    font-size: 18px;
    cursor: pointer;
    flex: none;
    display: grid;
    place-items: center;
  }
  .new-tab:hover,
  .arrange:hover {
    background: var(--surface-hover);
    color: var(--text);
  }
  .arrange.on {
    color: var(--accent);
  }
  .grow {
    flex: 1;
  }
  .pane {
    position: absolute;
    box-sizing: border-box;
  }
  .pane.hidden {
    visibility: hidden;
    left: 0;
    top: 40px;
    width: 100%;
    height: calc(100% - 40px);
  }
  .pane.tile {
    border: 1px solid var(--border);
  }
  .area.tiling:not([data-layout="cascade"]) .pane.tile {
    border-width: 0 1px 1px 0;
  }
  .area[data-layout="cascade"] .pane.tile {
    box-shadow: var(--shadow-lg);
    border-radius: var(--radius-sm);
    overflow: hidden;
  }
  .pane.tile-active {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .missing {
    padding: 24px;
    color: var(--text-muted);
  }
  .drop {
    position: absolute;
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    border: 2px dashed var(--accent);
    pointer-events: none;
    z-index: 60;
  }
  .drop.right {
    top: 40px;
    right: 0;
    bottom: 0;
    width: 50%;
  }
  .drop.bottom {
    left: 0;
    right: 0;
    bottom: 0;
    height: 50%;
  }
</style>
