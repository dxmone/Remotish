<script lang="ts">
  // Sidopanel: miljö, sök och anslutningsträd med snabbmeny.
  import { Search, Plus, Plug, FolderOpen, FolderPlus, Pencil, Trash2, Star, Database, HardDrive, FileLock2, ChevronsUpDown, WifiOff, RefreshCw, X, Pin, PinOff, UserRound, Unplug, Radar, SlidersHorizontal, Ellipsis } from "@lucide/svelte";
  import TreeItem from "./TreeItem.svelte";
  import ContextMenu, { type MenuItem } from "./ContextMenu.svelte";
  import TextPrompt from "./TextPrompt.svelte";
  import TreeDialogs from "./TreeDialogs.svelte";
  import { app } from "../lib/state.svelte";
  import { api, type TreeNode } from "../lib/api";
  import { data } from "../lib/data.svelte";
  import { dataApi } from "../lib/api-data";

  /** Fäst panel (alltid synlig) eller dölj automatiskt (visas när pekaren vilar på ikonen). */
  let { pinned = true, ontogglepin }: { pinned?: boolean; ontogglepin?: () => void } = $props();

  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let prompt = $state<{ title: string; label: string; value: string; confirm: string; submit: (v: string) => void } | null>(null);
  let confirmDelete = $state<TreeNode[] | null>(null);
  let reconnecting = $state(false);

  // Offline: försök återansluta automatiskt varje minut (intervall för automatiskt återanslutningsförsök).
  $effect(() => {
    if (!app.info?.offline) return;
    const timer = setInterval(() => data.reconnect(true), 60_000);
    return () => clearInterval(timer);
  });

  async function reconnectNow() {
    reconnecting = true;
    await data.reconnect(false);
    reconnecting = false;
  }
  let search: HTMLInputElement;

  // Ångra-listan ändras med varje sparning (trädet läses då om).
  $effect(() => {
    void app.tree;
    data.refreshUndo();
  });

  const BackendIcon = $derived(app.info?.backend === "rocket-sql" ? Database : app.info?.backend === "rocket-file" ? FileLock2 : HardDrive);
  const backendLabel = $derived(app.info?.backend === "rocket-sql" ? "Rocket-databas" : app.info?.backend === "rocket-file" ? "Rocket-filmiljö" : "Lokal miljö");

  /** Mappen där nya objekt hamnar: vald mapp, den valda nodens förälder, eller första rotmappen. */
  function targetFolder(n: TreeNode | null): string | null {
    if (n && n.kind.startsWith("folder")) return n.id;
    if (n) return n.parentId;
    return app.tree.find((r) => r.kind === "folder-connections")?.id ?? app.tree[0]?.id ?? null;
  }

  /** Får nya objekt skapas i mappen? (_CreateSubItems_ eller _Private_ – då blir objektet privat) */
  function canCreateIn(parent: string | null): boolean {
    if (!parent) return false;
    const r = app.find(parent)?.rights;
    return r ? r.create || r.createPrivate : true;
  }

  function newFolder(n: TreeNode | null) {
    const parent = targetFolder(n);
    if (!parent || !canCreateIn(parent)) return;
    prompt = {
      title: "Ny mapp",
      label: "Namn",
      value: "",
      confirm: "Skapa",
      submit: async (v) => {
        const id = await app.run(() => api.createFolder(parent, v));
        if (id) {
          app.expanded[parent] = true;
          app.selected = id;
        }
      },
    };
  }

  /** "Anslut med port". */
  function askPort(submit: (port: number) => void) {
    prompt = {
      title: "Anslut med port",
      label: "Port",
      value: "",
      confirm: "Anslut",
      submit: (v) => {
        const port = Number(v.trim());
        if (!Number.isInteger(port) || port < 1 || port > 65535) {
          app.toast("Porten ska vara 1–65535", "error");
          return;
        }
        submit(port);
      },
    };
  }

  function rename(n: TreeNode) {
    if (!n.rights.edit) return;
    prompt = { title: "Byt namn", label: "Namn", value: n.text, confirm: "Spara", submit: (v) => app.run(() => api.rename(n.id, v)) };
  }

  /** SFTP-flik för en SSH-anslutning (samma värd, inloggning och hopp-värd). */
  async function openSftp(id: string) {
    const req = await app.run(() => api.connect(id, "Sftp"));
    if (req) app.passwordRequest = req;
  }

  function contextFor(e: MouseEvent, n: TreeNode) {
    if (app.selection.length > 1 && app.isSelected(n.id)) {
      menu = { x: e.clientX, y: e.clientY, items: data.multiMenuItems(data.selectedNodes(), (nodes) => (confirmDelete = nodes)) };
      return;
    }
    const connectable = n.kind === "connection" || n.kind === "favorite";
    const isRoot = n.parentId === "00000000-0000-0000-0000-000000000000";
    const full: MenuItem[] = [
      ...(connectable ? [{ label: "Anslut", icon: Plug, shortcut: "Enter", disabled: !n.rights.read, action: () => app.connect(n.id) } satisfies MenuItem] : []),
      ...(connectable && (n.protocol === "Ssh" || n.protocol === "OpenSsh" || n.protocol === "Sftp") ? [{ label: "Öppna SFTP", icon: FolderOpen, action: () => openSftp(n.id) } satisfies MenuItem] : []),
      ...(connectable ? data.connectionMenuItems(n, askPort) : []),
      ...(connectable ? ["separator" as const] : []),
      ...data.folderMenuItems(n),
      ...data.treeMenuItems(n),
      { label: "Ny mapp", icon: FolderPlus, disabled: !canCreateIn(targetFolder(n)), action: () => newFolder(n) },
      ...(n.kind === "connection" ? [{ label: "Lägg till i favoriter", icon: Star, action: () => app.run(() => api.addFavorite(n.id)) } satisfies MenuItem] : []),
      // "Lägg till länkat objekt": en mapp blir en länkad mapp under Favoriter (FolderLink).
      ...(["folder-connections", "folder-credentials", "folder-applications"].includes(n.kind) && !isRoot
        ? [{ label: "Lägg till som länkad mapp i favoriter", icon: Star, testid: "menu-linked-add", action: () => app.run(() => api.addFavorite(n.id)) } satisfies MenuItem]
        : []),
      "separator",
      { label: "Byt namn", icon: Pencil, shortcut: "F2", disabled: isRoot || !n.rights.edit, action: () => rename(n) },
      { label: "Ta bort", icon: Trash2, danger: true, shortcut: "Del", disabled: isRoot || !n.rights.delete, action: () => (confirmDelete = [n]) },
    ];
    const at = { x: e.clientX, y: e.clientY };
    // En anslutning får först en kort meny med de vanligaste valen (som i Utforskaren); resten ligger under
    // "Visa fler alternativ". Skift+högerklick visar hela menyn direkt.
    menu = { ...at, items: connectable && !e.shiftKey ? compactConnectionMenu(n, () => (menu = { ...at, items: full })) : full };
  }

  /** De vanligaste valen för en sparad anslutning. */
  function compactConnectionMenu(n: TreeNode, more: () => void): MenuItem[] {
    const read = n.rights.read;
    const ssh = n.protocol === "Ssh" || n.protocol === "OpenSsh" || n.protocol === "Sftp";
    const open = data.openSessions(n).length > 0;
    const editable = n.kind === "connection" && n.rights.edit;
    return [
      { label: "Anslut", icon: Plug, shortcut: "Enter", disabled: !read, testid: "menu-connect", action: () => app.connect(n.id) },
      ...(ssh ? [{ label: "Öppna SFTP", icon: FolderOpen, action: () => openSftp(n.id) } satisfies MenuItem] : []),
      { label: "Anslut som", icon: UserRound, disabled: !read || !n.rights.connectAs, testid: "menu-connect-as", children: () => data.connectAsItems(n.id, (ca) => data.connectAs(n.id, ca)) },
      ...(open ? [{ label: "Koppla från", icon: Unplug, testid: "menu-disconnect", action: () => data.disconnect([n.id]) } satisfies MenuItem] : []),
      "separator",
      { label: editable ? "Redigera…" : "Egenskaper", icon: SlidersHorizontal, shortcut: "Alt+Enter", action: () => data.editNode(n) },
      ...data.copyItems(n, true),
      { label: "Ping", icon: Radar, disabled: !read, testid: "menu-ping", action: () => data.pingItems([n.id]) },
      ...(n.kind === "connection" ? [{ label: "Lägg till i favoriter", icon: Star, action: () => app.run(() => api.addFavorite(n.id)) } satisfies MenuItem] : []),
      "separator",
      { label: "Byt namn", icon: Pencil, shortcut: "F2", disabled: !n.rights.edit, action: () => rename(n) },
      { label: "Ta bort", icon: Trash2, danger: true, shortcut: "Del", disabled: !n.rights.delete, action: () => (confirmDelete = [n]) },
      "separator",
      { label: "Visa fler alternativ", icon: Ellipsis, shortcut: "Skift+högerklick", testid: "menu-more", action: more },
    ];
  }

  function keydown(e: KeyboardEvent) {
    const n = app.selected ? app.find(app.selected) : null;
    if (!n || (e.target as HTMLElement).tagName === "INPUT") return;
    if (data.treeKey(e, n)) {
      e.preventDefault();
      return;
    }
    const many = app.selection.length > 1 ? data.selectedNodes() : null;
    if (e.key === "F2" && !many) rename(n);
    else if (e.key === "Delete") {
      const nodes = many ?? [n];
      if (nodes.every((x) => x.rights.delete && x.parentId !== "00000000-0000-0000-0000-000000000000")) confirmDelete = nodes;
    }
    else return;
    e.preventDefault();
  }

  export function focusSearch() {
    search?.focus();
  }
</script>

<aside class="sidebar" onkeydown={keydown} role="presentation">
  <div class="env">
    <div class="env-icon"><BackendIcon size={16} /></div>
    <div class="env-text">
      <div class="env-name" data-testid="environment-name">{app.info?.environment ?? "…"}</div>
      <div class="env-kind">{backendLabel}</div>
    </div>
    <button class="btn ghost icon sm" title="Byt miljö" aria-label="Byt miljö" data-testid="env-switch" onclick={(e) => data.showMenu(e, data.environmentMenu())}><ChevronsUpDown size={15} /></button>
  </div>
  {#if app.info?.offline}
    <div class="offline" role="status" data-testid="offline-banner">
      <WifiOff size={15} />
      <div class="offline-text"><strong>Offline</strong> – lokal kopia. Ändringar sparas lokalt och synkas när databasen nås igen.</div>
      <button class="btn sm" disabled={reconnecting} title="Försök ansluta till databasen igen" data-testid="offline-reconnect" onclick={reconnectNow}><RefreshCw size={13} /> Återanslut</button>
    </div>
  {/if}

  <div class="tools">
    <label class="search">
      <Search size={14} />
      <!-- Dubbelklick markerar hela söktexten (inte bara ett ord). -->
      <input bind:this={search} placeholder="Sök anslutningar" bind:value={app.filter} data-testid="tree-search" ondblclick={() => search.select()} />
      {#if app.filter}
        <button class="clear" title="Rensa sökningen" aria-label="Rensa sökningen" data-testid="tree-search-clear" onclick={() => ((app.filter = ""), search.focus())}><X size={13} /></button>
      {/if}
    </label>
    <button class="btn ghost icon" title="Ny anslutning" aria-label="Ny anslutning" data-testid="new-connection" disabled={!canCreateIn(data.folderFor("connection", app.selected ? app.find(app.selected) : null))} onclick={() => data.newItem("connection", app.selected ? app.find(app.selected) : null)}><Plug size={15} /></button>
    <button class="btn ghost icon" title="Ny mapp" aria-label="Ny mapp" data-testid="new-folder" disabled={!canCreateIn(targetFolder(app.selected ? app.find(app.selected) : null))} onclick={() => newFolder(app.selected ? app.find(app.selected) : null)}><Plus size={16} /></button>
    {#if ontogglepin}
      <button class="btn ghost icon" class:on={!pinned} title={pinned ? "Dölj panelen automatiskt" : "Fäst panelen"} aria-label={pinned ? "Dölj panelen automatiskt" : "Fäst panelen"} aria-pressed={!pinned} data-testid="sidebar-pin" onclick={ontogglepin}>{#if pinned}<PinOff size={15} />{:else}<Pin size={15} />{/if}</button>
    {/if}
  </div>

  <!-- Markeringsrutan ligger ovanpå trädets nederkant, så att trädet inte flyttas när den visas. -->
  {#if app.selection.length > 1}
    <div class="multi" data-testid="multi-count">{app.selection.length} objekt markerade <button class="btn ghost sm" onclick={() => (app.selected = null)}>Avmarkera</button></div>
  {/if}

  <div class="tree" class:has-multi={app.selection.length > 1} role="tree" aria-label="Anslutningar" aria-multiselectable="true">
    {#each app.tree as node (node.id)}
      <TreeItem {node} filter={app.filter} oncontext={contextFor} />
    {/each}
  </div>
</aside>

{#if menu}
  {#key menu}
    <ContextMenu {...menu} onclose={() => (menu = null)} />
  {/key}
{/if}

{#if prompt}
  <TextPrompt {...prompt} onclose={() => (prompt = null)} />
{/if}

<TreeDialogs />

{#if confirmDelete}
  {@const nodes = confirmDelete}
  {@const n = nodes[0]}
  <TextPrompt
    title={nodes.length === 1 ? `Ta bort ${n.text}?` : `Ta bort ${nodes.length} objekt?`}
    label=""
    value=""
    confirm="Ta bort"
    danger
    message={nodes.length > 1
      ? `${nodes.map((x) => x.text).slice(0, 6).join(", ")}${nodes.length > 6 ? " …" : ""} tas bort, med allt som ligger i markerade mappar.`
      : n.children.length
        ? `Mappen och allt den innehåller (${n.children.length} objekt på första nivån) tas bort.`
        : "Objektet tas bort från miljön."}
    submit={async () => {
      if (nodes.length === 1) await app.run(() => api.remove(n.id));
      else await app.run(() => dataApi.deleteMany(nodes.map((x) => x.id)));
      app.selected = null;
    }}
    onclose={() => (confirmDelete = null)}
  />
{/if}

<style>
  .sidebar {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    height: 100%;
    background: var(--bg-elevated);
    border-right: 1px solid var(--border);
  }
  .env {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 10px 10px 6px;
    padding: 8px 6px 8px 10px;
    border-radius: var(--radius-md);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .env-icon {
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    border-radius: var(--radius-sm);
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }
  .env-text {
    flex: 1;
    min-width: 0;
  }
  .env-name {
    font-weight: 600;
    font-size: var(--text-sm);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .env-kind {
    font-size: var(--text-xs);
    color: var(--text-faint);
  }
  .tools {
    display: flex;
    gap: 4px;
    padding: 4px 10px 8px;
  }
  .search {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 32px;
    padding: 0 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
    background: var(--bg-sunken);
    color: var(--text-faint);
  }
  .search:focus-within {
    border-color: var(--accent);
    box-shadow: var(--focus);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    font-size: var(--text-sm);
    color: var(--text);
  }
  .offline {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 10px 6px;
    padding: 8px 10px;
    border-radius: var(--radius-md);
    border: 1px solid var(--danger, #e5484d);
    background: color-mix(in srgb, var(--danger, #e5484d) 14%, transparent);
    color: var(--text);
    font-size: var(--text-xs);
  }
  .offline-text {
    flex: 1;
    min-width: 0;
  }
  .multi {
    position: absolute;
    left: 10px;
    right: 10px;
    bottom: 8px;
    z-index: 2;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 2px 4px 2px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
    background: color-mix(in srgb, var(--accent) 14%, var(--bg-elevated));
    box-shadow: 0 4px 14px rgb(0 0 0 / 0.25);
    font-size: var(--text-xs);
  }
  .tree.has-multi {
    padding-bottom: 44px;
  }
  .clear {
    display: grid;
    place-items: center;
    flex: none;
    width: 18px;
    height: 18px;
    margin-right: -4px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: none;
    color: var(--text-faint);
    cursor: pointer;
  }
  .clear:hover {
    background: var(--border);
    color: var(--text);
  }
  .tree {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 2px 0 12px;
  }
</style>
