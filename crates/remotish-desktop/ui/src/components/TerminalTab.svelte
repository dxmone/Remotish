<script lang="ts">
  // Flik för en terminalsession: verktygsfält, sökfält, terminal, ZMODEM-förlopp,
  // kommandofönster och knappfält.
  import { onMount } from "svelte";
  import { Copy, ClipboardPaste, Search, Eraser, ZoomIn, ZoomOut, FileText, Terminal as TerminalIcon, LayoutGrid, Plug, Unplug, RotateCw, Keyboard, MoreHorizontal, Ellipsis, TextSelect, Lock, LockOpen, Circle, Square, Upload, Download } from "@lucide/svelte";
  import Terminal from "./Terminal.svelte";
  import ContextMenu, { type MenuItem } from "./ContextMenu.svelte";
  import FindBar from "./term/FindBar.svelte";
  import ZmodemCard from "./term/ZmodemCard.svelte";
  import CommandWindow from "./term/CommandWindow.svelte";
  import ButtonBar from "./term/ButtonBar.svelte";
  import LogDialog from "./term/LogDialog.svelte";
  import PrintDialog from "./term/PrintDialog.svelte";
  import { Quote, Printer, CopyPlus } from "@lucide/svelte";
  import { Info, Activity } from "@lucide/svelte";
  import SshInfoDialog from "./term/SshInfoDialog.svelte";
  import { sshApi } from "../lib/api-ssh";
  import { crtApi } from "../lib/api-crt";
  import TextPrompt from "./TextPrompt.svelte";
  import { app } from "../lib/state.svelte";
  import { term } from "../lib/term-state.svelte";
  import { termApi } from "../lib/api-term";
  import { listen } from "@tauri-apps/api/event";
  import type { Tab } from "../lib/state.svelte";

  let { tab, active }: { tab: Tab; active: boolean } = $props();
  const s = $derived(tab.session !== undefined ? app.sessions[tab.session] : undefined);
  const info = $derived(s ? term.info[s.id] : undefined);
  const zm = $derived(s ? term.zmodem[s.id] : undefined);
  const base = $derived(s?.fontSize || 14);
  const size = $derived(s ? (term.fontSize[s.id] ?? base) : base);

  let view = $state<Terminal>();
  let finding = $state(false);
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let logDialog = $state(false);
  /** Sessionsinformation (ssh_ui.rs) och protokollspårning (Arkiv → Spårning). */
  let connInfo = $state(false);
  let tracing = $state(false);
  onMount(() => {
    sshApi.traceGet().then((on) => (tracing = on));
    const off = sshApi.onTrace((on) => (tracing = on));
    return () => off.then((f) => f());
  });
  /** Utskrift av skärmen (`selection` null) eller markeringen (PrintDialog.svelte). */
  let printDialog = $state<{ selection: string | null } | null>(null);
  /** Dialog: lås/lås upp, inklistring av flera rader, filöverföring. */
  let prompt = $state<{ title: string; label: string; value: string; confirm: string; message?: string; submit: (v: string) => void | Promise<unknown>; cancel?: () => void } | null>(null);

  function pasteConfirm(lines: number) {
    return new Promise<boolean>((resolve) => {
      prompt = { title: "Klistra in flera rader", label: "", value: "", confirm: "Klistra in", message: `Texten har ${lines} rader. Vill du klistra in den i sessionen?`, submit: () => resolve(true), cancel: () => resolve(false) };
    });
  }

  function lockSession() {
    if (!s) return;
    const id = s.id;
    prompt = { title: "Lås session", label: "Lösenord för att låsa upp", value: "", confirm: "Lås", submit: (v) => app.run(() => termApi.lock(id, v)) };
  }

  function unlockSession() {
    if (!s) return;
    const id = s.id;
    prompt = { title: "Lås upp session", label: "Lösenord", value: "", confirm: "Lås upp", submit: (v) => app.run(() => termApi.unlock(id, v)) };
  }

  async function toggleRecording() {
    if (!s) return;
    if (!info?.recording) return app.run(() => termApi.recordStart(s.id));
    const [path] = (await app.run(() => termApi.pick("save", "Spara inspelat skript", [["Python-skript", ["py"]]], "inspelning.py"))) ?? [];
    const script = await app.run(() => termApi.recordStop(s.id, path ?? null));
    if (script !== undefined) app.toast(path ? `Skriptet sparades i ${path}` : "Inspelningen stoppades", "success");
  }

  async function sendFile(protocol: string) {
    if (!s) return;
    const paths = (await app.run(() => termApi.pick(protocol === "xmodem" || protocol === "xmodem1k" ? "open" : "open-many", "Välj filer att skicka"))) ?? [];
    if (paths.length) await app.run(() => termApi.xferSend(s.id, protocol, paths));
  }

  async function receiveFile(protocol: string) {
    if (!s) return;
    let target: string | null = null;
    if (protocol === "xmodem") {
      [target] = (await app.run(() => termApi.pick("save", "Spara XMODEM-filen som"))) ?? [];
      if (!target) return;
    }
    await app.run(() => termApi.xferReceive(s.id, protocol, target));
  }

  onMount(() => {
    term.init();
    // Screen.SendSpecial med webbvyns funktioner (MENU_COPY, MENU_FIND, MENU_ZOOM_IN, SB_* …).
    const off = listen<{ id: number; name: string }>("script-special", (e) => {
      if (s && e.payload.id === s.id) void special(e.payload.name);
    });
    return () => void off.then((f) => f());
  });

  async function special(name: string) {
    if (!s) return;
    const w = window as unknown as { __remotishSpecials?: string[] };
    (w.__remotishSpecials ??= []).push(name);
    const id = s.id;
    switch (name) {
      case "MENU_COPY": view?.copy(); break;
      case "MENU_PASTE": await view?.paste(); break;
      case "MENU_COPY_PASTE": if (view?.copy()) await view?.paste(); break;
      case "MENU_SELECT_ALL": view?.selectAll(); break;
      case "MENU_FIND": finding = true; break;
      case "MENU_ZOOM_IN": zoom(1); break;
      case "MENU_ZOOM_OUT": zoom(-1); break;
      case "MENU_TAB_LOCK": lockSession(); break;
      case "MENU_SEND_ZMODEM":
      case "MENU_ZMODEM_ADD_FILE": {
        const paths = (await app.run(() => termApi.pick("open-many", "Välj filer att skicka med ZMODEM"))) ?? [];
        if (paths.length) await app.run(() => termApi.zmodemSend(id, paths));
        break;
      }
      case "MENU_SEND_XMODEM": await sendFile("xmodem"); break;
      case "MENU_SEND_YMODEM": await sendFile("ymodem"); break;
      case "MENU_SEND_KERMIT": await sendFile("kermit"); break;
      case "MENU_RECEIVE_XMODEM": await receiveFile("xmodem"); break;
      case "MENU_PRINT_SELECTION": printDialog = { selection: view?.selection() ?? "" }; break;
      case "MENU_TOGGLE_BUTTON_BAR": term.setButtonBar(!term.buttonBar); break;
      case "MENU_GOTO_COMMAND_SESSION_WINDOW": term.setCommandWindow(true); break;
      case "MENU_SCRIPT_RUN": app.openTab({ key: "scripts", view: "scripts", title: "Skript" }); break;
      case "MENU_CONNECT": case "MENU_QUICK_CONNECT": case "MENU_TAB_NEW": case "MENU_GOTO_CONNECT_BAR": app.paletteOpen = true; break;
      default:
        if (name.startsWith("SB_")) view?.scroll(name);
        else window.dispatchEvent(new CustomEvent("remotish-special", { detail: { id, name } }));
    }
  }

  $effect(() => {
    if (s && !term.info[s.id]) term.loadInfo(s.id);
  });

  async function reconnect() {
    if (!s) return;
    await app.run(() => termApi.reconnect(s.id));
  }

  function disconnect() {
    if (s) app.run(() => termApi.disconnect(s.id));
  }

  function zoom(delta: number | null) {
    if (s) term.zoom(s.id, delta, base);
  }

  async function toggleLog() {
    if (!s) return;
    if (info?.logPath) {
      await app.run(() => termApi.logStop(s.id));
      app.toast("Sessionsloggen stoppades", "info");
    } else logDialog = true;
  }

  async function importKeymap() {
    if (!s) return;
    const [path] = (await app.run(() => termApi.pick("open", "Importera SecureCRT-tangentmappning", [["SecureCRT-tangentfil", ["key"]]]))) ?? [];
    if (!path) return;
    const r = await app.run(() => termApi.keymapImport(path));
    if (!r) return;
    await app.run(() => termApi.setKeymap(s.id, r.keymap));
    app.toast(`${r.keymap.length} tangenter mappade${r.skipped ? ` (${r.skipped} hoppades över)` : ""}`, "success");
  }

  /** Snabbmenyn: först de vanligaste valen och "Visa fler alternativ" (som för anslutningarna i
   *  trädet). Hela menyn visas direkt med Skift+högerklick (när högerklick inte klistrar in) och från
   *  knappen Fler åtgärder. */
  function contextMenu(e: MouseEvent, full = false) {
    if (!s) return;
    const sel = view?.hasSelection() ?? false;
    const pasteOnRight = term.prefs.pasteOnRightClick;
    const at = { x: e.clientX, y: e.clientY };
    const all = fullMenu(sel);
    menu = {
      ...at,
      items:
        full || (e.shiftKey && !pasteOnRight)
          ? all
          : [
              { label: "Kopiera", icon: Copy, shortcut: "Ctrl+Shift+C", disabled: !sel, testid: "menu-copy", action: () => view?.copy() },
              { label: "Klistra in", icon: ClipboardPaste, shortcut: "Ctrl+Shift+V", disabled: s.closed, testid: "menu-paste", action: () => view?.paste() },
              { label: "Markera allt", icon: TextSelect, action: () => view?.selectAll() },
              { label: "Sök i bufferten", icon: Search, shortcut: "Ctrl+Shift+F", action: () => (finding = true) },
              { label: "Rensa skärmen", icon: Eraser, action: () => view?.clear() },
              "separator",
              s.closed ? { label: "Återanslut", icon: RotateCw, action: reconnect } : { label: "Koppla ner", icon: Unplug, danger: true, action: disconnect },
              "separator",
              { label: "Visa fler alternativ", icon: Ellipsis, shortcut: pasteOnRight ? undefined : "Skift+högerklick", testid: "menu-more", action: () => (menu = { ...at, items: all }) },
            ],
    };
  }

  function fullMenu(sel: boolean): MenuItem[] {
    if (!s) return [];
    return [
        { label: "Kopiera", icon: Copy, shortcut: "Ctrl+Shift+C", disabled: !sel, action: () => view?.copy() },
        { label: "Klistra in", icon: ClipboardPaste, shortcut: "Ctrl+Shift+V", disabled: s.closed, action: () => view?.paste() },
        { label: "Klistra in som citat", icon: Quote, disabled: s.closed, testid: "menu-paste-quoted", action: () => view?.pasteQuoted() },
        { label: "Markera allt", icon: TextSelect, action: () => view?.selectAll() },
        "separator",
        { label: "Sök i bufferten", icon: Search, shortcut: "Ctrl+Shift+F", action: () => (finding = true) },
        { label: "Rensa skärmen", icon: Eraser, action: () => view?.clear() },
        "separator",
        { label: "Större text", icon: ZoomIn, shortcut: "Ctrl+=", action: () => zoom(1) },
        { label: "Mindre text", icon: ZoomOut, shortcut: "Ctrl+-", action: () => zoom(-1) },
        "separator",
        { label: info?.logPath ? "Stoppa sessionslogg" : "Logga session till fil…", icon: FileText, action: toggleLog },
        { label: "Skriv ut skärmen…", icon: Printer, testid: "menu-print-screen", action: () => (printDialog = { selection: null }) },
        { label: "Skriv ut markeringen…", icon: Printer, disabled: !sel, testid: "menu-print-selection", action: () => (printDialog = { selection: view?.selection() ?? "" }) },
        { label: "Klona session", icon: CopyPlus, testid: "menu-clone-terminal", action: () => app.run(() => crtApi.clone(s.id)) },
        { label: "Importera tangentmappning (.key)…", icon: Keyboard, action: importKeymap },
        "separator",
        { label: "Sessionsinformation…", icon: Info, testid: "menu-conn-info", action: () => (connInfo = true) },
        { label: tracing ? "Stäng av protokollspårning" : "Protokollspårning (Trace Options)", icon: Activity, testid: "menu-trace", action: () => app.run(() => sshApi.traceSet(!tracing)) },
        "separator",
        info?.locked ? { label: "Lås upp session…", icon: LockOpen, action: unlockSession } : { label: "Lås session…", icon: Lock, action: lockSession },
        { label: info?.recording ? "Stoppa skriptinspelning…" : "Spela in skript", icon: info?.recording ? Square : Circle, action: toggleRecording },
        "separator",
        { label: "Skicka med XMODEM…", icon: Upload, disabled: s.closed, action: () => sendFile("xmodem") },
        { label: "Skicka med YMODEM…", icon: Upload, disabled: s.closed, action: () => sendFile("ymodem") },
        { label: "Skicka med Kermit…", icon: Upload, disabled: s.closed, action: () => sendFile("kermit") },
        { label: "Ta emot med XMODEM…", icon: Download, disabled: s.closed, action: () => receiveFile("xmodem") },
        { label: "Ta emot med YMODEM", icon: Download, disabled: s.closed, action: () => receiveFile("ymodem") },
        { label: "Ta emot med Kermit", icon: Download, disabled: s.closed, action: () => receiveFile("kermit") },
        "separator",
        s.closed
          ? { label: "Återanslut", icon: RotateCw, action: reconnect }
          : { label: "Koppla ner", icon: Unplug, danger: true, action: disconnect },
    ];
  }

  function moreMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    contextMenu(new MouseEvent("contextmenu", { clientX: r.right - 230, clientY: r.bottom + 4 }), true);
  }
</script>

{#if s}
  <div class="tt" data-testid="terminal-tab" data-session={s.id}>
    <div class="bar">
      <span class="state" class:ok={s.connected} class:bad={s.closed}>
        <span class="pip"></span>
        <span class="st" data-testid="term-status" title={s.status}>{s.status}</span>
      </span>
      {#if info?.host && info.host !== "localhost"}<span class="host mono">{info.host}</span>{/if}
      {#if info?.logPath}
        <button class="chip" title="Loggar till {info.logPath} – klicka för att visa filen" data-testid="log-chip" onclick={() => app.run(() => termApi.reveal(info.logPath!))}>
          <span class="rec"></span>Loggar
        </button>
      {/if}
      {#if info?.statusText}<span class="chip quiet" data-testid="term-status-text">{info.statusText}</span>{/if}
      {#if info?.recording}<span class="chip" data-testid="recording-chip"><span class="rec"></span>Spelar in</span>{/if}
      {#if info?.locked}<button class="chip" data-testid="locked-chip" title="Sessionen är låst – klicka för att låsa upp" onclick={unlockSession}><Lock size={11} />Låst</button>{/if}
      {#if info?.keymap.length}<span class="chip quiet" title={info.keymap.map((k) => k.combo).join(", ")}><Keyboard size={12} />{info.keymap.length}</span>{/if}
      <div class="grow"></div>
      <div class="tools">
        <button class="btn ghost icon sm" title="Kopiera (Ctrl+Shift+C)" aria-label="Kopiera" onclick={() => view?.copy()}><Copy size={15} /></button>
        <button class="btn ghost icon sm" title="Klistra in (Ctrl+Shift+V)" aria-label="Klistra in" disabled={s.closed} onclick={() => view?.paste()}><ClipboardPaste size={15} /></button>
        <button class="btn ghost icon sm" class:on={finding} title="Sök i bufferten (Ctrl+Shift+F)" aria-label="Sök" data-testid="term-find" onclick={() => (finding = !finding)}><Search size={15} /></button>
        <button class="btn ghost icon sm" title="Rensa skärmen" aria-label="Rensa" onclick={() => view?.clear()}><Eraser size={15} /></button>
        <span class="sep"></span>
        <button class="btn ghost icon sm" title="Mindre text (Ctrl+-)" aria-label="Mindre text" onclick={() => zoom(-1)}><ZoomOut size={15} /></button>
        <button class="size mono" title="Återställ textstorlek (Ctrl+0)" data-testid="term-size" onclick={() => zoom(null)}>{size}</button>
        <button class="btn ghost icon sm" title="Större text (Ctrl+=)" aria-label="Större text" onclick={() => zoom(1)}><ZoomIn size={15} /></button>
        <span class="sep"></span>
        <button class="btn ghost icon sm" class:on={!!info?.logPath} title={info?.logPath ? `Stoppa loggen (${info.logPath})` : "Logga session till fil"} aria-label="Sessionslogg" data-testid="term-log" onclick={toggleLog}><FileText size={15} /></button>
        <button class="btn ghost icon sm" class:on={term.commandWindow} title="Kommandofönster – skicka till flera sessioner" aria-label="Kommandofönster" data-testid="toggle-command-window" onclick={() => term.setCommandWindow(!term.commandWindow)}><TerminalIcon size={15} /></button>
        <button class="btn ghost icon sm" class:on={term.buttonBar} title="Knappfält" aria-label="Knappfält" data-testid="toggle-button-bar" onclick={() => term.setButtonBar(!term.buttonBar)}><LayoutGrid size={15} /></button>
        <span class="sep"></span>
        {#if s.closed}
          <button class="btn sm primary" data-testid="term-reconnect" onclick={reconnect}><RotateCw size={13} />Återanslut</button>
        {:else}
          <button class="btn ghost icon sm" title="Koppla ner" aria-label="Koppla ner" data-testid="term-disconnect" onclick={disconnect}>{#if s.connected}<Unplug size={15} />{:else}<Plug size={15} />{/if}</button>
        {/if}
        <button class="btn ghost icon sm" title="Fler åtgärder" aria-label="Fler åtgärder" onclick={moreMenu}><MoreHorizontal size={15} /></button>
      </div>
    </div>

    <div class="body">
      <Terminal bind:this={view} id={s.id} {active} fontSize={size} keymap={info?.keymap ?? []} view={info} onpasteconfirm={pasteConfirm} onzoom={zoom} onfind={() => (finding = true)} oncontext={contextMenu} />
      {#if finding}
        <FindBar {view} onclose={() => ((finding = false), view?.clearFind(), view?.focus())} />
      {/if}
      {#if zm && zm.state && zm.state !== "idle"}
        <ZmodemCard progress={zm} />
      {/if}
      {#if s.closed}
        <div class="closed-banner" data-testid="closed-banner">
          <Unplug size={15} />
          <span>{s.status}</span>
          <button class="btn sm primary" onclick={reconnect}><RotateCw size={13} />Återanslut</button>
        </div>
      {/if}
    </div>

    {#if term.commandWindow}<CommandWindow {active} />{/if}
    {#if term.buttonBar}<ButtonBar />{/if}
  </div>

  {#if menu}<ContextMenu {...menu} onclose={() => ((menu = null), view?.focus())} />{/if}
  {#if logDialog}<LogDialog id={s.id} onclose={() => (logDialog = false)} />{/if}
  {#if connInfo}<SshInfoDialog id={s.id} onclose={() => ((connInfo = false), view?.focus())} />{/if}
  {#if printDialog}<PrintDialog id={s.id} selection={printDialog.selection} onclose={() => ((printDialog = null), view?.focus())} />{/if}
  {#if prompt}
    {@const p = prompt}
    <TextPrompt title={p.title} label={p.label} value={p.value} confirm={p.confirm} message={p.message ?? ""} submit={(v) => ((p.cancel = undefined), p.submit(v))} onclose={() => (p.cancel?.(), (prompt = null), view?.focus())} />
  {/if}
{/if}

<style>
  .tt {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--term-bg);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    height: 36px;
    padding: 0 8px 0 14px;
    border-bottom: 1px solid var(--border);
    background: var(--bg);
    flex: none;
    font-size: var(--text-xs);
    color: var(--text-muted);
    min-width: 0;
  }
  .state {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }
  .pip {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--warning);
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--warning) 18%, transparent);
    flex: none;
  }
  .state.ok .pip {
    background: var(--success);
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--success) 18%, transparent);
  }
  .state.bad .pip {
    background: var(--text-faint);
    box-shadow: none;
  }
  .st {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 380px;
    color: var(--text);
    font-weight: 500;
  }
  .host {
    color: var(--text-faint);
    white-space: nowrap;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 20px;
    padding: 0 8px;
    border-radius: 10px;
    border: 1px solid color-mix(in srgb, var(--danger) 35%, transparent);
    background: color-mix(in srgb, var(--danger) 10%, transparent);
    color: var(--danger);
    font-size: 10.5px;
    font-weight: 600;
    cursor: pointer;
    white-space: nowrap;
  }
  .chip.quiet {
    border-color: var(--border);
    background: var(--surface);
    color: var(--text-muted);
    cursor: default;
  }
  .rec {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: currentColor;
    animation: blink 1.6s infinite;
  }
  @keyframes blink {
    50% {
      opacity: 0.35;
    }
  }
  .grow {
    flex: 1;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .tools :global(.btn.on) {
    color: var(--accent);
    background: var(--accent-soft);
  }
  .tools .btn.ghost {
    color: var(--text-muted);
  }
  .tools .btn.ghost:hover {
    color: var(--text);
  }
  .sep {
    width: 1px;
    height: 16px;
    margin: 0 4px;
    background: var(--border);
  }
  .size {
    min-width: 26px;
    height: 22px;
    border: 0;
    border-radius: var(--radius-xs);
    background: none;
    color: var(--text-muted);
    font-size: 11px;
    cursor: pointer;
  }
  .size:hover {
    background: var(--surface-hover);
    color: var(--text);
  }
  .body {
    position: relative;
    flex: 1;
    min-height: 0;
  }
  .closed-banner {
    position: absolute;
    left: 50%;
    bottom: 16px;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 8px 8px 14px;
    border-radius: var(--radius-lg);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    box-shadow: var(--shadow-lg);
    font-size: var(--text-sm);
    color: var(--text-muted);
    max-width: calc(100% - 32px);
    animation: rise 180ms var(--ease);
  }
  .closed-banner span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translate(-50%, 8px);
    }
  }
</style>
