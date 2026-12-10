<script lang="ts">
  // Den här datorns filer i filöverföringen (vänster panel bredvid servern): bläddra, byt enhet,
  // ny mapp, öppna i Utforskaren, och skicka markerade filer och mappar till servern (knappen,
  // Enter eller dra dem till serverns panel). Filer från servern som släpps här laddas ned hit.
  import { untrack } from "svelte";
  import { ArrowUp, RefreshCw, FolderPlus, FolderOpen, Folder, File, ArrowRight, HardDrive } from "@lucide/svelte";
  import TextPrompt from "../TextPrompt.svelte";
  import { app } from "../../lib/state.svelte";
  import { termApi, humanSize, type LocalListing } from "../../lib/api-term";

  let {
    path = $bindable(""),
    canSend,
    refreshKey = 0,
    onsend,
    onreceive,
  }: { path?: string; canSend: boolean; refreshKey?: number; onsend: (paths: string[]) => void; onreceive: (names: string[]) => void } = $props();

  let l = $state<LocalListing | null>(null);
  let selected = $state<string[]>([]);
  let anchor = -1;
  let editing = $state(false);
  let edit = $state("");
  let over = $state(false);
  let prompt = $state<{ title: string; label: string; value: string; confirm: string; submit: (x: string) => void } | null>(null);

  const sep = (p: string) => (p.endsWith("\\") ? p : p + "\\");
  const full = (name: string) => sep(l?.path ?? "") + name;

  async function load(p?: string) {
    const r = await app.run(() => termApi.localList(p ?? null));
    if (r) {
      if (r.path !== l?.path) selected = [];
      l = r;
      path = r.path;
    }
  }

  // Första listningen, och igen när något laddats ned hit.
  let first = true;
  $effect(() => {
    void refreshKey;
    untrack(() => {
      if (first) {
        first = false;
        load(path || undefined);
      } else load(l?.path);
    });
  });

  function click(ev: MouseEvent, name: string, i: number) {
    if (ev.shiftKey && anchor >= 0 && l) {
      const [a, b] = [Math.min(anchor, i), Math.max(anchor, i)];
      selected = l.entries.slice(a, b + 1).map((x) => x.name);
    } else if (ev.ctrlKey) {
      selected = selected.includes(name) ? selected.filter((n) => n !== name) : [...selected, name];
      anchor = i;
    } else {
      selected = [name];
      anchor = i;
    }
  }

  function open(name: string, isDir: boolean) {
    if (isDir) load(full(name));
    else if (canSend) onsend([full(name)]);
  }

  function send() {
    if (selected.length && canSend) onsend(selected.map(full));
  }

  function keydown(e: KeyboardEvent) {
    if ((e.target as HTMLElement).tagName === "INPUT") return;
    if (e.key === "Backspace" && l?.parent) load(l.parent);
    else if (e.key === "F5") load(l?.path);
    else if (e.key === "Enter" && selected.length === 1) {
      const en = l?.entries.find((x) => x.name === selected[0]);
      if (en) open(en.name, en.isDir);
    } else if (e.key === "a" && e.ctrlKey) selected = l?.entries.map((x) => x.name) ?? [];
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  function dragStart(e: DragEvent, name: string) {
    if (!selected.includes(name)) selected = [name];
    e.dataTransfer?.setData("application/x-remotish-local", JSON.stringify(selected.map(full)));
    if (e.dataTransfer) e.dataTransfer.effectAllowed = "copy";
  }

  function drop(e: DragEvent) {
    over = false;
    const names = e.dataTransfer?.getData("application/x-remotish-remote");
    if (!names) return;
    e.preventDefault();
    e.stopPropagation();
    onreceive(JSON.parse(names));
  }

  function newFolder() {
    prompt = {
      title: "Ny mapp",
      label: "Namn",
      value: "",
      confirm: "Skapa",
      submit: async (n) => {
        if ((await app.run(() => termApi.localMkdir(l!.path, n))) !== undefined) load(l?.path);
      },
    };
  }

  function date(t: number | null) {
    if (!t) return "";
    const d = new Date(t * 1000);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  const root = $derived(l?.roots.find((r) => l!.path.toUpperCase().startsWith(r.toUpperCase())) ?? "");
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="local" class:over tabindex="0" onkeydown={keydown} data-testid="local-pane"
  ondragover={(e) => { if (e.dataTransfer?.types.includes("application/x-remotish-remote")) { e.preventDefault(); e.stopPropagation(); over = true; } }}
  ondragleave={() => (over = false)} ondrop={drop}>
  <div class="bar">
    <span class="title"><HardDrive size={14} /> Den här datorn</span>
    {#if l?.roots.length}
      <select class="input drive" value={root} onchange={(e) => load(e.currentTarget.value)} aria-label="Enhet" data-testid="local-drive">
        {#each l.roots as r (r)}<option value={r}>{r}</option>{/each}
      </select>
    {/if}
    <button class="btn ghost icon sm" title="Upp en nivå (Backspace)" aria-label="Upp" disabled={!l?.parent} onclick={() => l?.parent && load(l.parent)} data-testid="local-up"><ArrowUp size={15} /></button>
    <button class="btn ghost icon sm" title="Uppdatera (F5)" aria-label="Uppdatera" onclick={() => load(l?.path)}><RefreshCw size={14} /></button>
    <button class="btn ghost icon sm" title="Ny mapp" aria-label="Ny mapp här" disabled={!l} onclick={newFolder}><FolderPlus size={15} /></button>
    <button class="btn ghost icon sm" title="Öppna i Utforskaren" aria-label="Öppna i Utforskaren" disabled={!l} onclick={() => l && app.run(() => termApi.reveal(l!.path))}><FolderOpen size={14} /></button>
    <span class="grow"></span>
    <button class="btn sm primary" disabled={!selected.length || !canSend} title="Skicka markerade filer och mappar till servern (Enter på en fil)" onclick={send} data-testid="local-send">Skicka <ArrowRight size={14} /></button>
  </div>
  {#if editing}
    <!-- svelte-ignore a11y_autofocus -->
    <input class="input mono pathin" bind:value={edit} autofocus onblur={() => (editing = false)}
      onkeydown={(e) => { if (e.key === "Enter") { editing = false; load(edit); } else if (e.key === "Escape") editing = false; }} data-testid="local-path-input" />
  {:else}
    <button class="pathbtn mono" title="Klicka för att skriva en sökväg" onclick={() => { edit = l?.path ?? ""; editing = true; }} data-testid="local-path">{l?.path ?? ""}</button>
  {/if}
  <div class="list" data-testid="local-list">
    <div class="row head"><span>Namn</span><span class="r">Storlek</span><span>Ändrad</span></div>
    {#each l?.entries ?? [] as e, i (e.name)}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <div class="row" class:sel={selected.includes(e.name)} class:dir={e.isDir} role="option" aria-selected={selected.includes(e.name)} tabindex="-1" draggable="true"
        data-testid="local-entry" data-name={e.name} onclick={(ev) => click(ev, e.name, i)} ondblclick={() => open(e.name, e.isDir)} ondragstart={(ev) => dragStart(ev, e.name)}>
        <span class="name"><span class="fi">{#if e.isDir}<Folder size={15} />{:else}<File size={15} />{/if}</span><span class="nm">{e.name}</span></span>
        <span class="r mono">{e.isDir ? "" : humanSize(e.size)}</span>
        <span class="mono faint">{date(e.modified)}</span>
      </div>
    {:else}
      <div class="empty">Mappen är tom.</div>
    {/each}
  </div>
  {#if over}<div class="drop">Släpp för att ladda ned hit</div>{/if}
</div>

{#if prompt}<TextPrompt {...prompt} onclose={() => (prompt = null)} />{/if}

<style>
  .local {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    outline: none;
    border-right: 1px solid var(--border);
    background: var(--bg);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 44px;
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
    flex: none;
  }
  .title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-right: 4px;
    font-weight: 600;
    font-size: var(--text-sm);
    white-space: nowrap;
  }
  .drive {
    width: 64px;
    height: 28px;
    padding: 0 4px;
  }
  .grow {
    flex: 1;
  }
  .pathbtn,
  .pathin {
    margin: 6px 10px 0;
    height: 28px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    color: var(--text);
    font-size: 12px;
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: text;
    flex: none;
  }
  .list {
    flex: 1;
    overflow-y: auto;
    padding: 4px 8px;
    min-height: 0;
  }
  .row {
    display: grid;
    grid-template-columns: 1fr 90px 130px;
    gap: 10px;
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
  .r {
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
  .empty {
    padding: 40px;
    text-align: center;
    color: var(--text-faint);
    font-size: var(--text-sm);
  }
  .drop {
    position: absolute;
    inset: 8px;
    display: grid;
    place-items: center;
    border: 2px dashed var(--accent);
    border-radius: var(--radius-lg);
    background: color-mix(in srgb, var(--bg) 80%, transparent);
    color: var(--accent);
    pointer-events: none;
  }
</style>
