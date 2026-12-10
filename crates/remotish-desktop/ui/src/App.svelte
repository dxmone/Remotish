<script lang="ts">
  // Huvudlayout: aktivitetsremsa, sidopanel, flikar med sessioner och statusfält.
  import logo from "./assets/logo.png";
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { Network, Command, Sun, Moon, Settings2, ArrowRightLeft, ScrollText, RefreshCw, History } from "@lucide/svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import { views } from "./lib/views";
  import TabArea from "./components/TabArea.svelte";
  import PasswordDialog from "./components/PasswordDialog.svelte";
  import CommandPalette from "./components/CommandPalette.svelte";
  import { app, sessionWindowId } from "./lib/state.svelte";
  import DataLayer from "./components/data/DataLayer.svelte";
  import { data } from "./lib/data.svelte";
  import ScriptDialogs from "./components/term/ScriptDialogs.svelte";
  import SshPrompts from "./components/term/SshPrompts.svelte";
  import UpdatePrompt from "./components/UpdatePrompt.svelte";
  import Tooltip from "./components/Tooltip.svelte";
  import { term } from "./lib/term-state.svelte";

  let sidebarWidth = $state(Number(localStorage.getItem("remotish-sidebar") ?? 300));
  let sidebarOpen = $state(true);
  let sidebar = $state<Sidebar>();
  // Dölj automatiskt: panelen tar ingen plats, visas ovanpå när pekaren vilar på anslutningsikonen och
  // döljs igen när pekaren lämnar den eller när en anslutning öppnas.
  let pinned = $state(localStorage.getItem("remotish-sidebar-autohide") !== "1");
  let peek = $state(false);
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  const sideVisible = $derived(pinned ? sidebarOpen : peek);

  function togglePin() {
    pinned = !pinned;
    localStorage.setItem("remotish-sidebar-autohide", pinned ? "0" : "1");
    sidebarOpen = true;
    peek = false;
  }
  function showPeek() {
    clearTimeout(hideTimer);
    if (!pinned) peek = true;
  }
  /** Döljer panelen strax efter att pekaren lämnat den – inte medan en meny eller dialog från den är öppen. */
  function leavePeek() {
    clearTimeout(hideTimer);
    if (pinned) return;
    hideTimer = setTimeout(() => {
      const busy = document.querySelector(".side:hover, .rail-nav:hover, [role=menu], [role=dialog], [role=alertdialog]");
      if (!busy) peek = false;
    }, 350);
  }
  // En ny flik eller en lösenordsfråga (en anslutning öppnas) döljer panelen.
  let tabCount = 0;
  $effect(() => {
    const n = app.tabs.length;
    if (n > tabCount && !pinned) peek = false;
    tabCount = n;
  });
  $effect(() => {
    if (app.passwordRequest && !pinned) peek = false;
  });
  function toggleSidebar() {
    if (pinned) sidebarOpen = !sidebarOpen;
    else peek = !peek;
  }

  onMount(() => {
    app.init();
  });

  // Flikytans storlek till backenden: en ny RDP-session får den som upplösning (remote.rs
  // `ui_view_size`), även när sidopanelen är dold. Flikraden och fjärrskrivbordets verktygsrad
  // (44 px) räknas bort.
  let mainEl: HTMLElement | undefined = $state();
  $effect(() => {
    if (!mainEl) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const report = () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (!mainEl) return;
        const tabbar = (mainEl.querySelector(".tabbar") as HTMLElement | null)?.offsetHeight ?? 40;
        invoke("ui_view_size", { width: mainEl.clientWidth, height: mainEl.clientHeight - tabbar - 44 }).catch(() => {});
      }, 150);
    };
    const ro = new ResizeObserver(report);
    ro.observe(mainEl);
    report();
    return () => {
      ro.disconnect();
      clearTimeout(timer);
    };
  });

  function keydown(e: KeyboardEvent) {
    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key.toLowerCase() === "k") {
      app.paletteOpen = true;
    } else if (mod && e.shiftKey && e.key.toLowerCase() === "f") {
      if (pinned) sidebarOpen = true;
      else showPeek();
      queueMicrotask(() => sidebar?.focusSearch());
    } else if (mod && e.key.toLowerCase() === "b") {
      toggleSidebar();
    } else if (mod && e.key === "Tab") {
      const i = app.tabs.findIndex((t) => t.key === app.active);
      const next = app.tabs[(i + (e.shiftKey ? -1 : 1) + app.tabs.length) % app.tabs.length];
      if (next) app.active = next.key;
    } else if (mod && e.shiftKey && e.key.toLowerCase() === "w") {
      app.closeTab(app.active);
    } else return;
    e.preventDefault();
  }

  function startResize(e: PointerEvent) {
    const startX = e.clientX;
    const start = sidebarWidth;
    const move = (ev: PointerEvent) => (sidebarWidth = Math.min(560, Math.max(220, start + ev.clientX - startX)));
    const up = () => {
      localStorage.setItem("remotish-sidebar", String(sidebarWidth));
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
  }

  const activeSession = $derived.by(() => {
    const t = app.tabs.find((t) => t.key === app.active);
    return t?.session !== undefined ? app.sessions[t.session] : null;
  });
</script>

<svelte:window onkeydown={keydown} />

{#if sessionWindowId !== null}
  <!-- "Anslut i eget fönster": bara sessionen, utan träd och flikar. -->
  <div class="session-window" data-testid="session-window" data-session={sessionWindowId}>
    {#each app.tabs.filter((t) => t.session === sessionWindowId) as tab (tab.key)}
      {@const View = views[tab.view]}
      <div class="pane">{#if View}<View {tab} active={true} {...tab.props ?? {}} />{/if}</div>
    {:else}
      <div class="missing" data-testid="session-window-empty">{activeSession?.status ?? "Sessionen är stängd."}</div>
    {/each}
  </div>
{:else}
<div class="shell" style:--sidebar="{pinned && sidebarOpen ? sidebarWidth : 0}px" style:--sidebar-w="{sidebarWidth}px">
  <nav class="rail" aria-label="Huvudmeny">
    <div class="logo" title="Remotish">
      <img src={logo} width="28" height="28" alt="" />
    </div>
    <button class="rail-btn rail-nav" class:on={sideVisible} title="Anslutningar (Ctrl+B)" aria-label="Anslutningar" data-testid="rail-connections" onclick={toggleSidebar} onmouseenter={showPeek} onmouseleave={leavePeek}><Network size={20} /></button>
    <button class="rail-btn" title="Sök och anslut (Ctrl+K)" aria-label="Sök och anslut" onclick={() => (app.paletteOpen = true)}><Command size={20} /></button>
    <button class="rail-btn" class:on={app.tabs.find((t) => t.key === app.active)?.view === "transfer"} title="Filöverföring" aria-label="Filöverföring" onclick={() => app.openTab({ key: "transfer", view: "transfer", title: "Filöverföring" })}><ArrowRightLeft size={20} /></button>
    <button class="rail-btn" class:on={app.tabs.find((t) => t.key === app.active)?.view === "scripts"} title="Skript" aria-label="Skript" onclick={() => app.openTab({ key: "scripts", view: "scripts", title: "Skript" })}><ScrollText size={20} />{#if term.scripts.running.length}<span class="rail-badge">{term.scripts.running.length}</span>{/if}</button>
    <button class="rail-btn" title="Synkronisering" aria-label="Synkronisering" onclick={(e) => data.showMenu(e, data.syncMenu(), "right")}><RefreshCw size={20} /></button>
    {#if app.info?.backend === "rocket-sql"}
      <button class="rail-btn" class:on={app.tabs.find((t) => t.key === app.active)?.view === "logs"} title={app.rights?.logs === false ? "Loggar – kräver behörighet, t.ex. ConnectionHistoryRead" : "Loggar"} aria-label="Loggar" data-testid="rail-logs" disabled={app.rights?.logs === false} onclick={() => data.openLogs()}><History size={20} /></button>
    {/if}
    <div class="spacer"></div>
    <button class="rail-btn" title={app.theme === "dark" ? "Ljust tema" : "Mörkt tema"} aria-label="Byt tema" onclick={() => app.setTheme(app.theme === "dark" ? "light" : "dark")}>
      {#if app.theme === "dark"}<Sun size={19} />{:else}<Moon size={19} />{/if}
    </button>
    <button class="rail-btn" class:on={app.tabs.find((t) => t.key === app.active)?.view === "settings"} title="Inställningar" aria-label="Inställningar" onclick={() => data.openSettings()}><Settings2 size={20} /></button>
  </nav>

  {#if pinned ? sidebarOpen : true}
    <!-- I läget Dölj automatiskt finns panelen kvar (menyer och dialoger behålls) men visas bara vid behov. -->
    <div class="side" class:overlay={!pinned} class:shown={!pinned && peek} data-testid="sidebar" data-autohide={!pinned} data-visible={sideVisible} role="presentation" onmouseenter={showPeek} onmouseleave={leavePeek}>
      <Sidebar bind:this={sidebar} {pinned} ontogglepin={togglePin} />
      <div class="resizer" role="separator" aria-orientation="vertical" onpointerdown={startResize}></div>
    </div>
  {/if}

  <!-- Klick i flikytan döljer en automatiskt visad panel. -->
  <main class="main" bind:this={mainEl} onpointerdown={() => !pinned && (peek = false)}>
    <!-- Flikar, flikgrupper och sida vid sida (TabArea.svelte). -->
    <TabArea />
  </main>

  <footer class="status" class:offline={app.info?.offline}>
    <span class="st-env"><span class="pip"></span>{app.info?.environment ?? ""}{#if app.info?.offline}<span class="st-offline" data-testid="status-offline">Offline</span>{/if}{#if app.info?.portable}<span class="st-portable" title="Portabel version: data sparas bredvid programmet">Portabel</span>{/if}</span>
    <span class="st-msg" data-testid="status">{app.status}</span>
    {#if activeSession}
      <span class="st-session">{activeSession.title} · {activeSession.status}</span>
    {/if}
    <span class="st-ver">Remotish {app.info?.version ?? ""}</span>
  </footer>
</div>
{/if}

{#if app.passwordRequest}
  {#key app.passwordRequest.requestId}<PasswordDialog />{/key}
{/if}
{#if app.paletteOpen}<CommandPalette />{/if}
<ScriptDialogs />
<SshPrompts />
{#if sessionWindowId === null}<DataLayer /><UpdatePrompt />{/if}
<Tooltip />

<div class="toasts" aria-live="polite">
  {#each app.toasts as t (t.id)}
    <div class="toast {t.tone}" data-testid="toast">{t.text}</div>
  {/each}
</div>

<style>
  .session-window {
    position: relative;
    height: 100%;
    background: var(--bg);
  }
  .shell {
    position: relative;
    display: grid;
    grid-template-columns: 52px var(--sidebar) 1fr;
    grid-template-rows: minmax(0, 1fr) 26px;
    height: 100%;
  }
  .rail {
    grid-row: 1 / 3;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 12px 0;
    background: var(--bg-sunken);
    border-right: 1px solid var(--border);
  }
  .logo {
    margin-bottom: 12px;
    display: grid;
    place-items: center;
  }
  .rail-btn:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .rail-btn {
    position: relative;
    display: grid;
    place-items: center;
    width: 38px;
    height: 38px;
    border: 0;
    border-radius: var(--radius-md);
    background: none;
    color: var(--text-faint);
    cursor: pointer;
    transition: color var(--fast) var(--ease), background var(--fast) var(--ease);
  }
  .rail-btn:hover {
    color: var(--text);
    background: var(--surface-hover);
  }
  .rail-btn.on {
    color: var(--accent);
  }
  .rail-badge {
    position: absolute;
    top: 3px;
    right: 3px;
    min-width: 15px;
    height: 15px;
    padding: 0 4px;
    border-radius: 8px;
    background: var(--accent);
    color: var(--accent-text);
    font-size: 9.5px;
    font-weight: 700;
    line-height: 15px;
  }
  .rail-btn.on::before {
    content: "";
    position: absolute;
    left: -7px;
    top: 9px;
    bottom: 9px;
    width: 3px;
    border-radius: 3px;
    background: var(--accent);
  }
  .spacer {
    flex: 1;
  }
  .side {
    position: relative;
    min-width: 0;
    min-height: 0;
  }
  /* Dölj automatiskt: ovanpå flikarna, utan transform (menyerna är position: fixed). */
  .side.overlay {
    position: absolute;
    top: 0;
    bottom: 26px;
    left: 52px;
    width: var(--sidebar-w);
    z-index: 30;
    visibility: hidden;
    opacity: 0;
    box-shadow: var(--shadow-lg);
    transition: opacity var(--fast) var(--ease), visibility 0s linear var(--fast);
  }
  .side.overlay.shown {
    visibility: visible;
    opacity: 1;
    transition: opacity var(--fast) var(--ease);
  }
  .resizer {
    position: absolute;
    top: 0;
    right: -3px;
    width: 6px;
    height: 100%;
    cursor: col-resize;
    z-index: 5;
  }
  .resizer:hover {
    background: var(--accent-soft);
  }
  .main {
    grid-column: 3;
    grid-row: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .pane {
    position: absolute;
    inset: 0;
  }
  .missing {
    padding: 24px;
    color: var(--text-muted);
  }
  .status {
    grid-column: 2 / 4;
    display: flex;
    align-items: center;
    gap: 16px;
    padding: 0 12px;
    font-size: var(--text-xs);
    color: var(--text-muted);
    background: var(--bg-sunken);
    border-top: 1px solid var(--border);
    white-space: nowrap;
    overflow: hidden;
  }
  /* Statusraden är röd i offlineläge. */
  .status.offline {
    background: color-mix(in srgb, var(--danger, #e5484d) 22%, var(--bg-sunken));
    color: var(--text);
  }
  .st-offline,
  .st-portable {
    margin-left: 8px;
    padding: 0 6px;
    border-radius: 999px;
    font-weight: 600;
    background: var(--danger, #e5484d);
    color: #fff;
  }
  .st-portable {
    background: var(--accent);
  }
  .st-env {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
  }
  .pip {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--success);
  }
  .st-msg {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .st-ver {
    color: var(--text-faint);
  }
  .toasts {
    position: fixed;
    right: 16px;
    bottom: 40px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    z-index: 70;
  }
  .toast {
    max-width: 420px;
    padding: 10px 14px;
    border-radius: var(--radius-md);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    border-left: 3px solid var(--info);
    box-shadow: var(--shadow-lg);
    font-size: var(--text-sm);
    user-select: text;
    animation: slide 160ms var(--ease);
  }
  .toast.error {
    border-left-color: var(--danger);
  }
  .toast.success {
    border-left-color: var(--success);
  }
  @keyframes slide {
    from {
      opacity: 0;
      transform: translateX(12px);
    }
  }
</style>
