<script lang="ts">
  // Filöverföringsflik (SFTP-anslutning, SFTP-flik för en SSH-session eller FTP/FTPS): den här
  // datorn till vänster (LocalPane) och servern till höger. Ladda upp/ned filer och mappar med
  // förlopp, dra mellan panelerna eller från Utforskaren, ny mapp, byt namn och ta bort.
  import { onMount } from "svelte";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { ArrowUp, RefreshCw, Upload, Download, FolderPlus, Pencil, Trash2, Folder, File, FileText, FileArchive, FileCode2, Image, HardDriveDownload, CheckCircle2, CircleX, LoaderCircle, House, PanelLeft, ArrowLeft } from "@lucide/svelte";
  import LocalPane from "./LocalPane.svelte";
  import TextPrompt from "../TextPrompt.svelte";
  import ContextMenu, { type MenuItem } from "../ContextMenu.svelte";
  import { app } from "../../lib/state.svelte";
  import { termApi, termEvents, humanSize, type SftpView, type SftpEntry } from "../../lib/api-term";
  import type { Tab } from "../../lib/state.svelte";

  let { tab, active }: { tab: Tab; active: boolean } = $props();
  const s = $derived(tab.session !== undefined ? app.sessions[tab.session] : undefined);

  let v = $state<SftpView | null>(null);
  let selected = $state<string[]>([]);
  let anchor = -1;
  let pathEdit = $state("");
  let editingPath = $state(false);
  let dragging = $state(false);
  let prompt = $state<{ title: string; label: string; value: string; confirm: string; danger?: boolean; message?: string; submit: (x: string) => void } | null>(null);
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let root = $state<HTMLDivElement>();
  let remoteEl = $state<HTMLDivElement>();
  // Den här datorns filer bredvid servern (valet sparas).
  let showLocal = $state(localStorage.getItem("remotish-transfer-local") !== "0");
  let localPath = $state("");
  let localRefresh = $state(0);
  function toggleLocal() {
    showLocal = !showLocal;
    localStorage.setItem("remotish-transfer-local", showLocal ? "1" : "0");
  }
  // En nedladdning som blir klar visas i den lokala panelen.
  let doneDownloads = new Set<number>();
  $effect(() => {
    for (const t of v?.transfers ?? []) {
      if (!t.upload && t.done && !doneDownloads.has(t.id)) {
        doneDownloads.add(t.id);
        localRefresh++;
      }
    }
  });

  onMount(() => {
    const id = s?.id;
    if (id === undefined) return;
    // Lyssna först och hämta sedan läget: ett svar som kommer medan lyssnaren registreras går
    // annars förlorat (fliken stod kvar på "Läser /…").
    const listening = termEvents.sftp((x) => {
      if (x.id === id) {
        if (v?.path !== x.path) selected = [];
        v = x;
      }
    });
    listening
      .then(() => termApi.sftp(id))
      .then((x) => {
        // En händelse som redan kommit är nyare.
        if (!v) v = x;
      })
      .catch(() => {});
    const offs = [
      listening,
      // Filer som släpps från Utforskaren (Tauri ger sökvägar).
      getCurrentWebview().onDragDropEvent((e) => {
        if (!active || !root) return;
        const p = e.payload;
        if (p.type === "leave") dragging = false;
        else if (p.type === "enter" || p.type === "over") dragging = inside(p.position);
        else if (p.type === "drop") {
          dragging = false;
          if (inside(p.position) && p.paths.length) upload(p.paths);
        }
      }),
    ];
    return () => offs.forEach((o) => o.then((f) => f()));
  });

  function inside(pos: { x: number; y: number }) {
    const r = (remoteEl ?? root!).getBoundingClientRect();
    const x = pos.x / devicePixelRatio;
    const y = pos.y / devicePixelRatio;
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
  }

  const id = $derived(s?.id ?? -1);
  const crumbs = $derived.by(() => {
    const p = v?.path ?? "";
    const parts = p.split("/").filter(Boolean);
    return [{ name: "/", path: "/" }, ...parts.map((n, i) => ({ name: n, path: "/" + parts.slice(0, i + 1).join("/") }))];
  });
  const files = $derived(selected.filter((n) => v?.entries.some((e) => e.name === n && !e.isDir)));
  const activeTransfers = $derived(v?.transfers ?? []);

  function iconFor(e: SftpEntry) {
    if (e.isDir) return Folder;
    const ext = e.name.split(".").pop()?.toLowerCase() ?? "";
    if (["zip", "gz", "tgz", "bz2", "xz", "7z", "tar", "rar"].includes(ext)) return FileArchive;
    if (["png", "jpg", "jpeg", "gif", "svg", "webp", "bmp"].includes(ext)) return Image;
    if (["sh", "py", "js", "ts", "rs", "c", "go", "json", "yaml", "yml", "xml", "conf", "cfg", "ini"].includes(ext)) return FileCode2;
    if (["txt", "log", "md", "csv"].includes(ext)) return FileText;
    return File;
  }

  function date(t: number | null) {
    if (!t) return "";
    const d = new Date(t * 1000);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  function navigate(path: string) {
    selected = [];
    app.run(() => termApi.sftpNavigate(id, path));
  }

  function open(e: SftpEntry) {
    if (e.isDir) navigate(join(v!.path, e.name));
    else download([e.name]);
  }

  function join(dir: string, name: string) {
    return dir.endsWith("/") ? dir + name : `${dir}/${name}`;
  }

  function click(ev: MouseEvent, e: SftpEntry, i: number) {
    if (ev.shiftKey && anchor >= 0 && v) {
      const [a, b] = [Math.min(anchor, i), Math.max(anchor, i)];
      selected = v.entries.slice(a, b + 1).map((x) => x.name);
    } else if (ev.ctrlKey) {
      selected = selected.includes(e.name) ? selected.filter((n) => n !== e.name) : [...selected, e.name];
      anchor = i;
    } else {
      selected = [e.name];
      anchor = i;
    }
  }

  async function pickUpload() {
    const paths = await app.run(() => termApi.pick("open-many", "Ladda upp till " + (v?.path ?? "")));
    if (paths?.length) upload(paths);
  }

  function upload(paths: string[]) {
    app.run(() => termApi.sftpUpload(id, paths));
  }

  // Markerade filer och mappar; till den lokala panelens mapp när den visas.
  async function download(names = selected) {
    if (!names.length) return;
    await app.run(() => termApi.sftpDownload(id, names, showLocal && localPath ? localPath : undefined));
  }

  function dragStart(e: DragEvent, name: string) {
    if (!selected.includes(name)) selected = [name];
    e.dataTransfer?.setData("application/x-remotish-remote", JSON.stringify(selected));
    if (e.dataTransfer) e.dataTransfer.effectAllowed = "copy";
  }

  async function downloadTo() {
    const [dir] = (await app.run(() => termApi.pick("folder", "Ladda ned till mapp"))) ?? [];
    if (dir) app.run(() => termApi.sftpDownload(id, files, dir));
  }

  function newFolder() {
    prompt = { title: "Ny mapp", label: "Namn", value: "", confirm: "Skapa", submit: (n) => app.run(() => termApi.sftpMkdir(id, n)) };
  }

  function rename(name = selected[0]) {
    if (!name) return;
    prompt = { title: "Byt namn", label: "Nytt namn", value: name, confirm: "Byt namn", submit: (n) => app.run(() => termApi.sftpRename(id, name, n)) };
  }

  function remove(names = selected) {
    if (!names.length) return;
    prompt = {
      title: names.length === 1 ? `Ta bort ${names[0]}?` : `Ta bort ${names.length} objekt?`,
      label: "",
      value: "",
      confirm: "Ta bort",
      danger: true,
      message: "Filerna tas bort på servern. Mappar måste vara tomma.",
      submit: () => app.run(() => termApi.sftpDelete(id, names)),
    };
  }

  function context(ev: MouseEvent, e?: SftpEntry) {
    ev.preventDefault();
    if (e && !selected.includes(e.name)) selected = [e.name];
    const one = selected.length === 1;
    menu = {
      x: ev.clientX,
      y: ev.clientY,
      items: [
        ...(e?.isDir ? [{ label: "Öppna", icon: Folder, action: () => open(e) } satisfies MenuItem] : []),
        { label: showLocal ? "Ladda ned till den här datorn" : "Ladda ned", icon: Download, disabled: !selected.length, action: () => download() },
        { label: "Ladda ned till…", icon: HardDriveDownload, disabled: !files.length, action: downloadTo },
        { label: "Ladda upp hit…", icon: Upload, action: pickUpload },
        "separator",
        { label: "Ny mapp", icon: FolderPlus, action: newFolder },
        { label: "Byt namn", icon: Pencil, shortcut: "F2", disabled: !one, action: () => rename() },
        { label: "Ta bort", icon: Trash2, danger: true, shortcut: "Del", disabled: !selected.length, action: () => remove() },
      ],
    };
  }

  function keydown(e: KeyboardEvent) {
    if ((e.target as HTMLElement).tagName === "INPUT") return;
    if (e.key === "F2") rename();
    else if (e.key === "Delete") remove();
    else if (e.key === "Backspace") app.run(() => termApi.sftpUp(id));
    else if (e.key === "F5") navigate(v?.path ?? "/");
    else if (e.key === "Enter" && selected.length === 1) {
      const en = v?.entries.find((x) => x.name === selected[0]);
      if (en) open(en);
    } else if (e.key === "a" && e.ctrlKey) selected = v?.entries.map((x) => x.name) ?? [];
    else return;
    e.preventDefault();
  }

  // HTML5-släpp (när Tauris dra-och-släpp är avstängt, eller filer från webbläsaren).
  async function drop(e: DragEvent) {
    e.preventDefault();
    dragging = false;
    // Från den lokala panelen.
    const local = e.dataTransfer?.getData("application/x-remotish-local");
    if (local) {
      upload(JSON.parse(local));
      return;
    }
    const list = [...(e.dataTransfer?.files ?? [])];
    for (const f of list) {
      const data = new Uint8Array(await f.arrayBuffer());
      await app.run(() => termApi.sftpUploadData(id, f.name, data));
    }
  }
</script>

{#if s}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div class="sftp" bind:this={root} data-testid="sftp-tab" data-session={s.id} data-protocol={v?.protocol ?? ""} tabindex="0" role="application" onkeydown={keydown}>
    <div class="panes" class:split={showLocal}>
    {#if showLocal}
      <LocalPane bind:path={localPath} canSend={!!v?.connected} refreshKey={localRefresh} onsend={upload} onreceive={(names) => download(names)} />
    {/if}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="remote" class:dragging bind:this={remoteEl}
      ondragover={(e) => { const t = e.dataTransfer?.types ?? []; if (t.includes("Files") || t.includes("application/x-remotish-local")) { e.preventDefault(); dragging = true; } }}
      ondragleave={() => (dragging = false)} ondrop={drop}>
    <div class="bar">
      <button class="btn ghost icon sm" class:on={showLocal} title={showLocal ? "Dölj den här datorns filer" : "Visa den här datorns filer"} aria-label="Den här datorn" aria-pressed={showLocal} onclick={toggleLocal} data-testid="sftp-toggle-local"><PanelLeft size={15} /></button>
      <button class="btn ghost icon sm" title="Upp en nivå (Backspace)" aria-label="Upp" disabled={!v?.connected} onclick={() => app.run(() => termApi.sftpUp(id))} data-testid="sftp-up"><ArrowUp size={15} /></button>
      <button class="btn ghost icon sm" title="Uppdatera (F5)" aria-label="Uppdatera" disabled={!v?.connected} onclick={() => navigate(v?.path ?? "/")}><RefreshCw size={14} /></button>
      {#if editingPath}
        <!-- svelte-ignore a11y_autofocus -->
        <input class="input mono path" bind:value={pathEdit} autofocus onblur={() => (editingPath = false)}
          onkeydown={(e) => { if (e.key === "Enter") { editingPath = false; navigate(pathEdit); } else if (e.key === "Escape") editingPath = false; }} data-testid="sftp-path-input" />
      {:else}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="crumbs" title="Klicka för att skriva en sökväg" onclick={(e) => { if (e.target === e.currentTarget) { pathEdit = v?.path ?? ""; editingPath = true; } }} data-testid="sftp-path">
          {#each crumbs as c, i (c.path)}
            {#if i > 1}<span class="slash">/</span>{/if}
            <button class="crumb" onclick={() => navigate(c.path)}>{#if i === 0}<House size={13} />{:else}{c.name}{/if}</button>
          {/each}
        </div>
      {/if}
      <div class="acts">
        <button class="btn sm" disabled={!v?.connected} onclick={pickUpload} data-testid="sftp-upload"><Upload size={14} />Ladda upp</button>
        <button class="btn sm" disabled={!selected.length} title={showLocal ? "Ladda ned markerade filer och mappar till den här datorns mapp" : "Ladda ned till nedladdningsmappen"} onclick={() => download()} data-testid="sftp-download">{#if showLocal}<ArrowLeft size={14} />{:else}<Download size={14} />{/if}Ladda ned</button>
        <span class="sep"></span>
        <button class="btn ghost icon sm" title="Ny mapp" aria-label="Ny mapp" disabled={!v?.connected} onclick={newFolder} data-testid="sftp-mkdir"><FolderPlus size={15} /></button>
        <button class="btn ghost icon sm" title="Byt namn (F2)" aria-label="Byt namn" disabled={selected.length !== 1} onclick={() => rename()} data-testid="sftp-rename"><Pencil size={14} /></button>
        <button class="btn ghost icon sm danger" title="Ta bort (Del)" aria-label="Ta bort" disabled={!selected.length} onclick={() => remove()} data-testid="sftp-delete"><Trash2 size={14} /></button>
      </div>
    </div>

    {#if !v?.connected}
      <div class="center">
        {#if s.closed}
          <CircleX size={28} />
          <div class="big">Kunde inte ansluta</div>
          <div class="muted">{v?.status ?? s.status}</div>
        {:else}
          <LoaderCircle size={26} class="spin" />
          <div class="muted">{v?.status ?? "Ansluter…"}</div>
        {/if}
      </div>
    {:else}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="list" oncontextmenu={(e) => context(e)} data-testid="sftp-list">
        <div class="row head"><span>Namn</span><span class="r">Storlek</span><span>Ändrad</span></div>
        {#each v.entries as e, i (e.name)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div class="row" class:sel={selected.includes(e.name)} class:dir={e.isDir} role="option" aria-selected={selected.includes(e.name)} tabindex="-1" data-testid="sftp-entry" data-name={e.name}
            draggable="true" ondragstart={(ev) => dragStart(ev, e.name)} onclick={(ev) => click(ev, e, i)} ondblclick={() => open(e)} oncontextmenu={(ev) => (ev.stopPropagation(), context(ev, e))}>
            {#snippet ic()}
              {@const I = iconFor(e)}
              <I size={15} />
            {/snippet}
            <span class="name"><span class="fi">{@render ic()}</span><span class="nm">{e.name}</span></span>
            <span class="r mono">{e.isDir ? "" : humanSize(e.size)}</span>
            <span class="mono faint">{date(e.modified)}</span>
          </div>
        {:else}
          <div class="empty">Mappen är tom. Släpp filer här för att ladda upp.</div>
        {/each}
      </div>
    {/if}
    {#if dragging}
      <div class="drop"><Upload size={26} /><div>Släpp för att ladda upp till <span class="mono">{v?.path}</span></div></div>
    {/if}
    </div>
    </div>

    {#if activeTransfers.length}
      <div class="transfers" data-testid="sftp-transfers">
        {#each activeTransfers as t (t.id)}
          {@const pct = t.total ? Math.round((t.bytes / t.total) * 100) : t.done ? 100 : 0}
          <div class="tr" class:err={!!t.error} class:done={t.done && !t.error}>
            {#if t.error}<CircleX size={14} />{:else if t.done}<CheckCircle2 size={14} />{:else if t.upload}<Upload size={14} />{:else}<Download size={14} />{/if}
            <span class="tn" title={t.error ?? t.name}>{t.name}</span>
            <div class="meter"><div class="fill" style:width="{pct}%"></div></div>
            <span class="mono tp">{t.error ? "Fel" : `${humanSize(t.bytes)}${t.total ? " / " + humanSize(t.total) : ""}`}</span>
          </div>
        {/each}
      </div>
    {/if}

    <div class="status">
      {#if v?.busy}<LoaderCircle size={12} class="spin" />{/if}
      {#if v?.protocol}<span class="proto" data-testid="sftp-protocol">{v.protocol}</span>{/if}
      <span data-testid="sftp-status">{v?.status ?? s.status}</span>
      <span class="grow"></span>
      {#if v?.connected}<span class="faint">{v.entries.length} objekt{selected.length ? ` · ${selected.length} markerade` : ""}</span>{/if}
    </div>

  </div>
{/if}

{#if prompt}<TextPrompt {...prompt} onclose={() => (prompt = null)} />{/if}
{#if menu}<ContextMenu {...menu} onclose={() => (menu = null)} />{/if}

<style>
  .sftp {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    outline: none;
    background: var(--bg);
  }
  .panes {
    flex: 1;
    display: grid;
    grid-template-columns: 1fr;
    min-height: 0;
  }
  .panes.split {
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  }
  .remote {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .proto {
    padding: 0 6px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-xs);
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.04em;
  }
  .bar :global(.btn.on) {
    color: var(--accent);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 44px;
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
    flex: none;
  }
  .crumbs {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 1px;
    height: 30px;
    padding: 0 6px;
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    border: 1px solid var(--border);
    overflow: hidden;
    cursor: text;
    min-width: 0;
  }
  .crumb {
    display: inline-flex;
    align-items: center;
    height: 22px;
    padding: 0 6px;
    border: 0;
    border-radius: var(--radius-xs);
    background: none;
    font-family: var(--font-mono);
    font-size: var(--text-sm);
    color: var(--text-muted);
    cursor: pointer;
    white-space: nowrap;
  }
  .crumb:hover {
    background: var(--surface-hover);
    color: var(--text);
  }
  .crumb:last-child {
    color: var(--text);
    font-weight: 600;
  }
  .slash {
    color: var(--text-faint);
    font-size: var(--text-sm);
  }
  .path {
    flex: 1;
    height: 30px;
    font-size: var(--text-sm);
  }
  .acts {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .acts .danger {
    color: var(--danger);
  }
  .sep {
    width: 1px;
    height: 16px;
    margin: 0 4px;
    background: var(--border);
  }
  .list {
    flex: 1;
    overflow-y: auto;
    padding: 4px 8px;
    min-height: 0;
  }
  .row {
    display: grid;
    grid-template-columns: 1fr 110px 150px;
    gap: 12px;
    align-items: center;
    height: 30px;
    padding: 0 10px;
    border-radius: var(--radius-sm);
    font-size: var(--text-sm);
    cursor: default;
  }
  .row.head {
    position: sticky;
    top: 0;
    height: 28px;
    background: var(--bg);
    color: var(--text-muted);
    font-size: var(--text-xs);
    font-weight: 600;
    z-index: 1;
  }
  .row:not(.head):hover {
    background: var(--surface-hover);
  }
  .row.sel {
    background: var(--accent-soft) !important;
  }
  .row .r {
    text-align: right;
  }
  .row .mono {
    font-size: 12px;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
  }
  .fi {
    display: inline-flex;
    color: var(--text-faint);
  }
  .dir .fi {
    color: var(--accent);
  }
  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dir .nm {
    font-weight: 500;
  }
  .empty {
    padding: 40px;
    text-align: center;
    color: var(--text-faint);
    font-size: var(--text-sm);
  }
  .center {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    color: var(--text-muted);
  }
  .big {
    font-size: var(--text-lg);
    font-weight: 600;
    color: var(--text);
  }
  .center :global(.spin),
  .status :global(.spin) {
    animation: spin 0.9s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .transfers {
    flex: none;
    max-height: 150px;
    overflow-y: auto;
    padding: 6px 12px;
    border-top: 1px solid var(--border);
    background: var(--bg-elevated);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .tr {
    display: grid;
    grid-template-columns: 16px minmax(120px, 260px) 1fr 150px;
    gap: 10px;
    align-items: center;
    font-size: var(--text-xs);
    color: var(--accent);
  }
  .tr.done {
    color: var(--success);
  }
  .tr.err {
    color: var(--danger);
  }
  .tn {
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meter {
    height: 5px;
    border-radius: 3px;
    background: var(--surface-active);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: 3px;
    background: currentColor;
    transition: width 160ms var(--ease);
  }
  .tp {
    text-align: right;
    color: var(--text-muted);
  }
  .status {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 28px;
    padding: 0 14px;
    border-top: 1px solid var(--border);
    font-size: var(--text-xs);
    color: var(--text-muted);
    flex: none;
  }
  .grow {
    flex: 1;
  }
  .drop {
    position: absolute;
    inset: 52px 12px 12px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    border: 2px dashed var(--accent);
    border-radius: var(--radius-lg);
    background: color-mix(in srgb, var(--accent) 10%, var(--bg) 80%);
    color: var(--accent);
    font-size: var(--text-md);
    font-weight: 600;
    pointer-events: none;
    z-index: 3;
  }
</style>
