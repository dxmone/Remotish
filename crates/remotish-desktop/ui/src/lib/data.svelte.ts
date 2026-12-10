// Tillstånd för miljöer och datahantering i webbvyn: vilka dialoger som är öppna, redigerarens
// flikar, klipp ut/klistra in och menyerna för miljöbyte, import och synk.

import {
  FolderOpen, FilePlus2, HardDrive, FileLock2, Database, List, FolderInput, MonitorDown, Variable, Network, KeyRound, FileKey,
  SlidersHorizontal, Scissors, ClipboardPaste, Play, Plus, AppWindow, Copy, ScrollText, Usb, WifiOff, Wifi, Plug, Star, Trash2, ListTree,
  Power, Hash, Globe, UserRound, RotateCw, Unplug, Radar, History, ArrowUp, ArrowDown, ArrowDownAZ, ChevronsDown, ChevronsUp,
  Undo2, ShieldAlert, PowerOff, LogOut, MessageSquare, Monitor, Maximize, PanelTop, Layers, FileSymlink,
  AppWindowMac, ShieldOff, ListChecks, Bookmark, LockKeyhole, LockKeyholeOpen, Eraser, Users, FolderTree, RefreshCcw, ClipboardCopy, Info, Settings2,
} from "@lucide/svelte";
import type { MenuItem } from "../components/ContextMenu.svelte";
import { app } from "./state.svelte";
import { crtTreeItems } from "./crt-menu";
import { dataApi, dataEvents, type ConnectAs, type AdminOp, type LogEntry, type CheckoutInfo, type ServerSession, type CopyMenuSettings, type ExtAppEntry, type RocketSyncInfo, type RoleView, type MultipleOptions } from "./api-data";
import type { TreeNode } from "./api";

export type DataDialog =
  | { kind: "local"; create: boolean }
  | { kind: "rocket-file"; path?: string; error?: string }
  | { kind: "sql"; prefill?: import("./api-data").SqlForm; name?: string; remember?: boolean; error?: string }
  | { kind: "rocket-envs" }
  | { kind: "import-securecrt" }
  | { kind: "import-securecrt-xml" }
  | { kind: "import-rdp" }
  | { kind: "variables" }
  | { kind: "sync-ad" }
  | { kind: "sync-keepass" }
  | { kind: "multi-edit"; ids: string[] }
  | { kind: "multi-children"; ids: string[] }
  | { kind: "portable" }
  | { kind: "offline-sync" };

/** Dialoger för trädets anslutningsåtgärder (UsernamePwdDialog, SendMessageDialog, bekräftelser, historik). */
export type TreeDialog =
  | { kind: "login"; title: string; submit: (username: string, password: string) => void }
  | { kind: "message"; ids: string[] }
  | { kind: "confirm"; title: string; message: string; confirm: string; run: () => void; cancel?: () => void }
  | { kind: "history"; title: string; rows: LogEntry[] }
  /** ConnectionCheckOutDialog (ägare, start, anledning, checka in automatiskt). */
  | { kind: "checkout"; title: string; id: string; info: CheckoutInfo }
  /** BrowseNavigationObjectsDialog över inloggningsuppgifterna ("Anslut som → Bläddra"). */
  | { kind: "browse"; title: string; run: (ca: ConnectAs) => void }
  /** ConnectMultipleOptions för de markerade objekten. */
  | { kind: "multi-options"; title: string; ids: string[]; names: string }
  /** Sessionsvyn (WTS) för en anslutning. */
  | { kind: "sessions"; title: string; id: string; sessions: ServerSession[] }
  | { kind: "session-message"; title: string; id: string; session: number }
  /** "Show Session Info" (SessionInfoDialog). */
  | { kind: "session-info"; title: string; text: string }
  /** Synkinställningar på en mapp; med `parent` en ny synkmapp ("New folder" med rollen). */
  | { kind: "rocket-sync"; title: string; id: string; info: RocketSyncInfo; parent?: string }
  /** Mappens roller (ItemRoles; sidan "Roles" i egenskapsdialogen). */
  | { kind: "roles"; title: string; id: string; roles: RoleView[] }
  /** PasswordDialog för AD-synkens inloggningsuppgift ("Password for credential: {0}"). */
  | { kind: "sync-password"; title: string; id: string; text: string; credential: string };

/** Vad redigeraren öppnas för: ett befintligt objekt eller ett nytt i en mapp. */
/** Objekt som kan skapas i redigeraren (`keyfile` = nyckelfil). */
export type NewKind = "connection" | "credential" | "application" | "keyfile";
export type EditTarget = { id: string } | { create: NewKind; parent: string | null };

const NIL = "00000000-0000-0000-0000-000000000000";

class DataState {
  dialog = $state<DataDialog | null>(null);
  /** Objekt som klippts ut och väntar på Klistra in. */
  cut = $state<string[]>([]);
  /** Objekt som dras i trädet. */
  dragging = $state<string | null>(null);
  /** Mappen som ett släpp just nu skulle hamna i, och pekarens position under dragningen. */
  dropTarget = $state<string | null>(null);
  dragPos = $state<{ x: number; y: number } | null>(null);
  /** En meny (miljöbyte, synk) som visas vid en knapp. */
  menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  /** Dialog för trädets anslutningsåtgärder. */
  treeDialog = $state<TreeDialog | null>(null);
  /** Senaste Ping per objekt (statusbild i trädet, `ShowStatusImageIds`). */
  ping = $state<Record<string, { ok: boolean; ms: number | null; error: string | null }>>({});
  /** Antal åtgärder att ångra (UndoAccessor). */
  undoCount = $state(0);
  /** ContextMenuSettings (kopieringsvalen i en undermeny, Bläddra, flera alternativ). */
  copyMenu = $state<CopyMenuSettings>({ submenu: true, password: true, username: true, destination: true, ip: true, connectAsBrowse: true, multipleOptions: true });
  /** Sessionerna under anslutningarna i trädet (SessionWatcher-noder), per anslutning. */
  sessionNodes = $state<Record<string, ServerSession[]>>({});
  /** RefreshInterval för objektstatusen i ms (null = ingen timer). */
  stateRefreshMs = $state<number | null>(null);
  /** SessionWatcher: anslutningarna som bevakas (efter "Uppdatera sessioner"), intervallet
   *  (`ConnectionSettings.SessionRefreshInterval`, ms; 0 = av) och antalet automatiska uppdateringar. */
  sessionWatch = $state<Record<string, number>>({});
  sessionRefreshMs = $state(0);
  private started = false;
  private stateTimer: ReturnType<typeof setInterval> | undefined;
  private sessionTimer: ReturnType<typeof setTimeout> | undefined;

  init() {
    if (this.started) return;
    this.started = true;
    this.refreshEnvironmentExtras();
    dataEvents.environmentChanged(() => this.onEnvironmentChanged());
    dataEvents.offlineSync(() => this.open({ kind: "offline-sync" }));
    // Senast använda miljö först, sedan genvägens argument (`-connect:<id>`), som kan peka på ett
    // objekt i den miljön.
    this.restoreEnvironment().finally(() =>
      dataApi.startupConnect().then(
        (req) => {
          if (req) app.passwordRequest = req;
        },
        (e) => app.toast(String(e), "error"),
      ),
    );
  }

  /** Öppnar senast använda Rocket-databas eller Rocket-filmiljö igen (lokala filer öppnas redan av backenden). */
  private async restoreEnvironment() {
    let r: import("./api-data").RestoreOutcome;
    try {
      r = await dataApi.restore();
    } catch (e) {
      app.toast(String(e), "error");
      return;
    }
    if (r.kind === "opened") {
      await this.checkSync();
    } else if (r.kind === "sql") {
      this.open({ kind: "sql", prefill: r.form, remember: r.remember, error: r.error ?? undefined, name: `${r.form.server} / ${r.form.database}` });
    } else if (r.kind === "rocketFile") {
      this.open({ kind: "rocket-file", path: r.path, error: r.error ?? undefined });
    }
  }

  async refreshUndo() {
    this.undoCount = (await dataApi.undoInfo().catch(() => ({ count: 0 }))).count;
  }

  /** Miljön byttes: sessionerna är stängda i backenden; stäng deras flikar och redigerare. */
  async onEnvironmentChanged() {
    app.tabs = app.tabs.filter((t) => t.session === undefined && t.view !== "item");
    if (!app.tabs.some((t) => t.view === "home")) app.tabs.unshift({ key: "home", view: "home", title: "Start" });
    if (!app.tabs.some((t) => t.key === app.active)) app.active = "home";
    app.sessions = {};
    this.sessionNodes = {};
    this.sessionWatch = {};
    app.selected = null;
    app.expanded = {};
    this.cut = [];
    await Promise.all([app.refreshInfo(), app.refreshTree()]);
    await this.refreshEnvironmentExtras();
  }

  /** Miljöns menyinställningar och objektstatus (läses när miljön öppnas). */
  async refreshEnvironmentExtras() {
    const [menu] = await Promise.all([dataApi.copyMenuSettings().catch(() => null), dataApi.itemStatesRefresh().catch(() => false)]);
    if (menu) this.copyMenu = menu;
    await this.startStateTimer();
    await this.startSessionWatcher();
  }

  /** SessionWatcher-timer (`ChangeSessionRefreshInterval`): med SessionRefreshInterval > 0 uppdateras
   *  de bevakade anslutningarnas sessioner; timern stoppas under uppdateringen (`OnWatchTimedEvent`) och
   *  startar igen när den är klar (`RunWorkerCompleted`). Fel visas inte (bakgrundsarbetet). */
  async startSessionWatcher() {
    if (this.sessionTimer) clearTimeout(this.sessionTimer);
    this.sessionTimer = undefined;
    this.sessionRefreshMs = await dataApi.sessionRefreshInterval().catch(() => 0);
    if (!this.sessionRefreshMs) return;
    const tick = async () => {
      for (const id of Object.keys(this.sessionWatch)) {
        const sessions = await dataApi.serverSessions(id).catch(() => null);
        this.sessionWatch[id] = (this.sessionWatch[id] ?? 0) + 1;
        if (sessions) this.sessionNodes[id] = sessions;
      }
      this.sessionTimer = setTimeout(tick, this.sessionRefreshMs);
    };
    this.sessionTimer = setTimeout(tick, this.sessionRefreshMs);
  }

  /** Timer för objektstatusen: bara med ActivateTracking och
   *  RefreshInterval > 0 (minuter); hoppar över när en dialog är öppen (AnyModalOpen). */
  async startStateTimer() {
    if (this.stateTimer) clearInterval(this.stateTimer);
    this.stateTimer = undefined;
    this.stateRefreshMs = await dataApi.itemStateRefreshInterval().catch(() => null);
    if (!this.stateRefreshMs) return;
    this.stateTimer = setInterval(() => {
      if (this.dialog || this.treeDialog) return;
      dataApi.itemStatesRefresh().catch(() => false);
    }, this.stateRefreshMs);
  }

  open(d: DataDialog) {
    this.dialog = d;
  }

  /** Stänger dialogen. Synkdialogen för offlinedata stängs bara av sig själv (den är modal),
   *  så att en dialog den ersatte inte råkar stänga den. */
  close() {
    if (this.dialog?.kind === "offline-sync") return;
    this.dialog = null;
  }

  closeSync() {
    this.dialog = null;
  }

  /** Väntar ändringar från offlinetiden på synk? Visa då dialogen (även om händelsen missades). */
  async checkSync() {
    const v = await dataApi.syncGet().catch(() => null);
    if (v && v.entries.length) this.open({ kind: "offline-sync" });
  }

  /** Visar en meny under (eller bredvid) knappen som klickades. */
  showMenu(e: MouseEvent, items: MenuItem[], side: "below" | "right" = "below") {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    this.menu = side === "below" ? { x: r.left, y: r.bottom + 4, items } : { x: r.right + 6, y: r.top, items };
  }

  /** Öppnar redigeraren som flik. */
  edit(target: EditTarget, title?: string) {
    // Ett objekt som redan är öppet (även ett nyss skapat) visas i sin befintliga flik.
    const open = "id" in target ? app.tabs.find((t) => t.view === "item" && (t.props?.target as EditTarget | undefined) && "id" in (t.props!.target as object) && (t.props!.target as { id: string }).id === target.id) : null;
    if (open) {
      app.active = open.key;
      return;
    }
    const key = "id" in target ? `item:${target.id}` : `item:new:${target.create}:${Date.now()}`;
    const fallback = "id" in target ? "Egenskaper" : { connection: "Ny anslutning", credential: "Ny inloggningsuppgift", application: "Nytt program", keyfile: "Ny nyckelfil" }[target.create];
    app.openTab({ key, view: "item", title: title ?? fallback, props: { target } });
  }

  openSettings() {
    app.openTab({ key: "settings", view: "settings", title: "Inställningar" });
  }

  /** Rotmappen (sorten) en nod hör till: folder-connections, folder-credentials … */
  rootKind(id: string): string | null {
    let n = app.find(id);
    while (n && n.parentId !== NIL) n = app.find(n.parentId);
    return n?.kind ?? null;
  }

  /** Mappen där nya objekt av en sort hamnar utifrån markeringen. */
  folderFor(kind: NewKind, from: TreeNode | null): string | null {
    const root = { connection: "folder-connections", credential: "folder-credentials", keyfile: "folder-credentials", application: "folder-applications" }[kind];
    if (from) {
      const folder = from.kind.startsWith("folder") ? from : app.find(from.parentId);
      if (folder && this.rootKind(folder.id) === root) return folder.id;
    }
    return app.tree.find((r) => r.kind === root)?.id ?? null;
  }

  /**
   * Får `id` flyttas till mappen `target`? (samma rotmapp, inte in i sig själv; objektet ska få
   * redigeras och målet ta emot objekt enligt behörigheterna)
   */
  canMove(id: string, target: TreeNode): boolean {
    if (!target.kind.startsWith("folder") || id === target.id) return false;
    const item = app.find(id);
    if (!item || item.parentId === NIL || item.parentId === target.id) return false;
    if (!item.rights.edit || !target.rights.dropTarget) return false;
    if (this.rootKind(id) !== this.rootKind(target.id)) return false;
    // Inte in i en egen undermapp.
    for (let n: TreeNode | null = target; n; n = n.parentId === NIL ? null : app.find(n.parentId)) if (n.id === id) return false;
    return true;
  }

  async move(id: string, parent: string) {
    const ok = await app.run(() => dataApi.moveTo(id, parent));
    if (ok !== undefined) {
      app.expanded[parent] = true;
      app.selected = id;
    }
  }

  /** Flyttar flera objekt i en sparning (backenden kontrollerar alla först). */
  async moveMany(ids: string[], parent: string) {
    if (ids.length === 1) return this.move(ids[0], parent);
    const n = await app.run(() => dataApi.moveMany(ids, parent));
    if (n !== undefined) {
      app.expanded[parent] = true;
      app.toast(`Flyttade ${n} objekt`, "success");
    }
  }

  /** Får alla objekten flyttas till mappen? */
  canMoveAll(ids: string[], target: TreeNode): boolean {
    return ids.length > 0 && ids.every((id) => this.canMove(id, target) || app.find(id)?.parentId === target.id) && ids.some((id) => this.canMove(id, target));
  }

  /** Trädets synliga rader i visningsordning (för Skift-markering och piltangenter). */
  visibleOrder(): string[] {
    return [...document.querySelectorAll<HTMLElement>("[data-testid=tree-item]")].map((e) => e.dataset.id!).filter(Boolean);
  }

  /** Slutet på en Skift-markering med piltangenterna (ankaret är objektet med fokus). */
  private rangeEnd: string | null = null;

  /** Klick på en rad: Ctrl växlar, Skift markerar ett intervall, annars bara raden. */
  clickRow(e: MouseEvent, id: string) {
    if (e.ctrlKey || e.metaKey) app.toggleSelect(id);
    else if (e.shiftKey) {
      app.selectRange(id, this.visibleOrder());
      this.rangeEnd = id;
      return;
    } else app.selected = id;
    this.rangeEnd = null;
  }

  /** Piltangenter i trädet: flytta fokus, med Skift utöka markeringen. Ctrl+A markerar alla synliga. */
  navigate(e: KeyboardEvent, id: string): boolean {
    const order = this.visibleOrder();
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      app.multi = order.length > 1 ? order : [];
      return true;
    }
    if ((e.ctrlKey || e.metaKey) && e.key === " ") {
      app.toggleSelect(id);
      return true;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return false;
    const from = e.shiftKey ? (this.rangeEnd ?? id) : id;
    const i = order.indexOf(from);
    const next = order[Math.max(0, Math.min(order.length - 1, i + (e.key === "ArrowDown" ? 1 : -1)))];
    if (!next) return true;
    if (e.shiftKey) {
      app.selectRange(next, order);
      this.rangeEnd = next;
    } else {
      app.selected = next;
      this.rangeEnd = null;
    }
    document.querySelector<HTMLElement>(`[data-testid=tree-item][data-id="${next}"]`)?.focus();
    return true;
  }

  /** Markerade noder som finns i trädet. */
  selectedNodes(): TreeNode[] {
    return app.selection.map((id) => app.find(id)).filter((n): n is TreeNode => !!n);
  }

  /**
   * Dra och släpp i trädet med pekarhändelser (WebView2:s inbyggda HTML-dra-och-släpp krockar med
   * Tauris filsläpp). Startar efter 5 px rörelse; en stängd mapp under pekaren fälls ut efter en stund.
   */
  startDrag(e: PointerEvent, n: TreeNode) {
    if (e.button !== 0 || e.ctrlKey || e.shiftKey || n.parentId === NIL || !n.rights.edit) return;
    // Dras ett av flera markerade objekt flyttas hela markeringen.
    const ids = app.isSelected(n.id) && app.selection.length > 1 ? app.selection.filter((id) => app.find(id)?.parentId !== NIL) : [n.id];
    const sx = e.clientX;
    const sy = e.clientY;
    let started = false;
    let hover: string | null = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const move = (ev: PointerEvent) => {
      if (!started) {
        if (Math.hypot(ev.clientX - sx, ev.clientY - sy) < 5) return;
        started = true;
        this.dragging = n.id;
      }
      this.dragPos = { x: ev.clientX, y: ev.clientY };
      const el = (document.elementFromPoint(ev.clientX, ev.clientY) as HTMLElement | null)?.closest<HTMLElement>("[data-testid=tree-item]");
      const t = el?.dataset.id ? app.find(el.dataset.id) : null;
      this.dropTarget = t && this.canMoveAll(ids, t) ? t.id : null;
      if ((t?.id ?? null) !== hover) {
        hover = t?.id ?? null;
        clearTimeout(timer);
        if (t && this.dropTarget && !app.expanded[t.id]) timer = setTimeout(() => (app.expanded[t.id] = true), 700);
      }
    };
    const up = () => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
      removeEventListener("pointercancel", up);
      clearTimeout(timer);
      if (!started) return;
      const target = this.dropTarget;
      this.dragging = null;
      this.dropTarget = null;
      this.dragPos = null;
      if (target) this.moveMany(ids, target);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
    addEventListener("pointercancel", up);
  }

  async paste(folder: TreeNode) {
    if (!this.cut.length) return;
    const ids = this.cut;
    this.cut = [];
    await this.moveMany(ids, folder.id);
  }

  async runApp(id: string) {
    const msg = await app.run(() => dataApi.runApp(id));
    if (msg) app.toast(msg, "success");
  }

  /** Vad som kan skapas i en nods rotmapp. */
  creatable(n: TreeNode | null): NewKind[] {
    const root = n ? this.rootKind(n.id) : "folder-connections";
    if (root === "folder-credentials") return ["credential", "keyfile"];
    if (root === "folder-applications") return ["application"];
    if (root === "folder-connections") return ["connection"];
    return [];
  }

  newItem(kind: NewKind, from: TreeNode | null) {
    this.edit({ create: kind, parent: this.folderFor(kind, from) });
  }

  /** Extra rader i trädets snabbmeny: kör, redigera, nytt objekt, klipp ut och klistra in. */
  treeMenuItems(n: TreeNode): MenuItem[] {
    const isRoot = n.parentId === NIL;
    const editable = ["connection", "credential", "application", "keyfile"].includes(n.kind);
    const label = { connection: "Ny anslutning", credential: "Ny inloggningsuppgift", application: "Nytt program", keyfile: "Ny nyckelfil" };
    const icon = { connection: Plus, credential: KeyRound, application: AppWindow, keyfile: FileKey };
    const items: MenuItem[] = [];
    if (n.kind === "application") items.push({ label: "Kör", icon: Play, shortcut: "Enter", action: () => this.runApp(n.id) });
    // "Kopiera lösenord" (privat uppgift, eller AllowParsingPublicPwd + AllowCopyPublicPwd).
    if (n.kind === "credential")
      items.push({ label: "Kopiera lösenord", icon: Copy, disabled: !n.rights.copyPassword, action: () => this.copyPassword(n.id) });
    if (editable || n.kind === "favorite" || !isRoot)
      items.push({ label: editable && n.rights.edit ? "Redigera…" : "Egenskaper", icon: SlidersHorizontal, shortcut: "Alt+Enter", action: () => this.editNode(n) });
    for (const k of this.creatable(n)) {
      const folder = this.folderFor(k, n);
      const fr = folder ? app.find(folder)?.rights : null;
      const allowed = !fr || fr.create || fr.createPrivate;
      items.push({ label: `${label[k]}…`, icon: icon[k], disabled: !allowed, action: () => this.newItem(k, n) });
    }
    items.push("separator");
    items.push({ label: "Klipp ut", icon: Scissors, shortcut: "Ctrl+X", disabled: !this.canCut(n), action: () => this.cutNode(n) });
    const target = n.kind.startsWith("folder") ? n : app.find(n.parentId);
    items.push({
      label: "Klistra in",
      icon: ClipboardPaste,
      shortcut: "Ctrl+V",
      disabled: !this.cut.length || !target || !this.canMoveAll(this.cut, target),
      action: () => target && this.paste(target),
    });
    if (n.kind.startsWith("folder") && !isRoot && n.kind !== "folder-favorites")
      items.push("separator", { label: "Redigera underobjekt…", icon: ListTree, disabled: !(app.rights?.multiEdit ?? true), action: () => this.open({ kind: "multi-children", ids: [n.id] }) });
    // Export som XML och Default-session (crt-menu.ts).
    items.push(...crtTreeItems(n));
    items.push("separator", ...this.orderMenuItems(n));
    items.push({ label: "Ångra", icon: Undo2, shortcut: "Ctrl+Z", testid: "menu-undo", disabled: !!app.rights?.readOnly, action: () => this.undo() });
    return items;
  }

  /** Flytta upp/ned (bara när mappen inte sorteras alfabetiskt), Sortera alfabetiskt och Fäll ut/ihop. */
  orderMenuItems(n: TreeNode): MenuItem[] {
    const isRoot = n.parentId === NIL;
    const parent = isRoot ? null : app.find(n.parentId);
    const manual = !!parent && parent.sort === false;
    const items: MenuItem[] = [];
    if (!isRoot) {
      items.push({ label: "Flytta upp", icon: ArrowUp, disabled: !manual || !n.rights.edit, testid: "menu-move-up", action: () => this.moveStep(n.id, "up") });
      items.push({ label: "Flytta ned", icon: ArrowDown, disabled: !manual || !n.rights.edit, testid: "menu-move-down", action: () => this.moveStep(n.id, "down") });
    }
    if (n.kind.startsWith("folder")) {
      if (n.kind !== "folder-link")
        items.push({ label: "Sortera alfabetiskt", icon: ArrowDownAZ, checked: n.sort !== false, disabled: !n.rights.edit, testid: "menu-sort-alpha", action: () => this.setSort(n.id, n.sort === false) });
      items.push({
        label: "Fäll ut",
        icon: ChevronsDown,
        testid: "menu-expand",
        children: [
          { label: "Hela grenen", testid: "menu-expand-branch", action: () => this.expandBranch(n, true) },
          { label: "Alla", testid: "menu-expand-all", action: () => this.expandAll(true) },
        ],
      });
      items.push({
        label: "Fäll ihop",
        icon: ChevronsUp,
        testid: "menu-collapse",
        children: [
          { label: "Hela grenen", testid: "menu-collapse-branch", action: () => this.expandBranch(n, false) },
          { label: "Alla", testid: "menu-collapse-all", action: () => this.expandAll(false) },
        ],
      });
    }
    return items;
  }

  /** Expand/Collapse "hela grenen": mappen och alla undermappar. */
  expandBranch(n: TreeNode, open: boolean) {
    const walk = (x: TreeNode) => {
      if (x.kind.startsWith("folder")) app.expanded[x.id] = open;
      x.children.forEach(walk);
    };
    walk(n);
  }

  /** Expand all/Collapse all (rotmapparna förblir utfällda när allt fälls ihop). */
  expandAll(open: boolean) {
    for (const r of app.tree) {
      this.expandBranch(r, open);
      if (!open) app.expanded[r.id] = true;
    }
  }

  async setSort(id: string, sort: boolean) {
    await app.run(() => dataApi.setFolderSort(id, sort));
  }

  async moveStep(id: string, direction: "up" | "down") {
    await app.run(() => dataApi.moveStep(id, direction));
  }

  async undo() {
    // Ett meddelande när listan är tom.
    if (!this.undoCount) await this.refreshUndo();
    if (!this.undoCount) {
      app.toast("Ingen ångra-åtgärd i kön", "info");
      return;
    }
    const label = await app.run(() => dataApi.undo());
    if (label !== undefined) app.toast(`Ångra: ${label}`, "success");
    await this.refreshUndo();
  }

  /**
   * Anslutningsåtgärder utöver Anslut (snabbmenyn i trädet): "Anslut med alternativ" →
   * IP-adress och Port, "Kopiera mål/IP-adress/användarnamn" och "Administration → Wake On LAN".
   * `askPort` frågar efter porten (`DialogConnectPort`).
   */
  connectionMenuItems(n: TreeNode, askPort: (submit: (port: number) => void) => void): MenuItem[] {
    const read = n.rights.read;
    const open = this.openSessions(n).length > 0;
    const rdp = n.protocol === "Rdp" || n.protocol === "FreeRdp";
    const items: MenuItem[] = [
      { label: "Anslut som", icon: UserRound, disabled: !read || !n.rights.connectAs, testid: "menu-connect-as", children: () => this.connectAsItems(n.id, (ca) => this.connectAs(n.id, ca)) },
      {
        label: "Anslut med alternativ",
        icon: Layers,
        disabled: !read || !n.rights.connectWithOptions,
        testid: "menu-connect-options",
        children: [
          { label: "Anslut till IP-adress", icon: Globe, action: () => this.connectWith(n.id, true, null) },
          { label: "Anslut med port…", icon: Hash, action: () => askPort((port) => this.connectWith(n.id, false, port)) },
          { label: "Konsol", icon: Monitor, action: () => this.connectWith(n.id, false, null, true) },
          { label: "Helskärm", icon: Maximize, action: () => this.connectWith(n.id, false, null, false, 0) },
          { label: "Eget fönster", icon: AppWindowMac, testid: "menu-connect-separate", action: () => this.connectWith(n.id, false, null, false, 1) },
          { label: "Flik", icon: PanelTop, action: () => this.connectWith(n.id, false, null, false, 2) },
          { label: "Utan PAM", icon: ShieldOff, testid: "menu-connect-without-plugin", action: () => this.connectWith(n.id, false, null, false, null, true) },
          { label: "Standardwebbläsare", icon: Globe, testid: "menu-default-browser", action: () => this.defaultBrowser(n.id) },
        ],
      },
      ...(this.copyMenu.multipleOptions
        ? [{ label: "Anslut med flera alternativ", icon: ListChecks, disabled: !read || !n.rights.connectMultipleOptions, testid: "menu-connect-multiple", children: () => this.multipleOptionsItems([n]) } satisfies MenuItem]
        : []),
      {
        label: "Anslut med protokoll",
        icon: Plug,
        disabled: !read || !n.rights.connectWithProtocols,
        testid: "menu-connect-protocol",
        children: async () =>
          (await dataApi.editorOptions()).protocols.map((p) => ({ label: p.label, checked: p.value === n.protocol, action: () => this.connectProtocol(n.id, p.value) }) satisfies MenuItem),
      },
    ];
    if (rdp) items.push({ label: "Anslut via LAPS", icon: KeyRound, disabled: !read, testid: "menu-connect-laps", action: () => this.connectLaps(n.id) });
    items.push({ label: "Externa program", icon: AppWindow, disabled: !read || !n.rights.connectExtApp, testid: "menu-ext-apps", children: () => this.extAppItems([n.id]) });
    items.push(
      { label: "Anslut igen", icon: RotateCw, disabled: !read, testid: "menu-reconnect", action: () => this.reconnectItems([n.id], null) },
      { label: "Anslut igen som", icon: UserRound, disabled: !read || !n.rights.connectAs, testid: "menu-reconnect-as", children: () => this.connectAsItems(n.id, (ca) => this.reconnectItems([n.id], ca)) },
      { label: "Koppla från", icon: Unplug, disabled: !open, testid: "menu-disconnect", action: () => this.disconnect([n.id]) },
    );
    // Check-Out/Check-In (bara när miljöns LockStatusSettings.ActivateTracking är satt).
    if (n.check) {
      const c = n.check;
      const label = { checkOut: "Checka ut…", checkIn: "Checka in", resetCheckOut: "Återställ utcheckning…" }[c.label];
      items.push({ label, icon: c.label === "checkIn" ? LockKeyholeOpen : LockKeyhole, disabled: !c.enabled || !read, testid: "menu-check", action: () => this.checkToggle(n) });
      if (c.resetVisible) items.push({ label: "Återställ ansluten", icon: Eraser, testid: "menu-check-reset", action: () => this.resetItemState(n) });
    }
    items.push("separator", ...this.copyItems(n));
    items.push(
      "separator",
      { label: "Ping", icon: Radar, disabled: !read, testid: "menu-ping", action: () => this.pingItems([n.id]) },
      { label: "Administration", icon: ShieldAlert, disabled: !read, testid: "menu-administration", children: this.adminItems([n.id], n.rights.administration, false) },
    );
    if (app.info?.backend === "rocket-sql")
      items.push({ label: "Anslutningshistorik…", icon: History, disabled: !(app.rights?.idents?.ConnectionHistoryRead ?? true), testid: "menu-history", action: () => this.showHistory(n) });
    items.push({ label: "Skapa genväg", icon: FileSymlink, disabled: !read, testid: "menu-shortcut", action: () => this.createShortcut([n.id]) });
    return items;
  }

  /** "Copy content from…" (ContextMenuSettings.ShowCopyDetailsFor): kopieringsvalen i en undermeny eller direkt i menyn. */
  copyItems(n: TreeNode, forceSubmenu = false): MenuItem[] {
    const read = n.rights.read;
    const m = this.copyMenu;
    const sub = m.submenu || forceSubmenu;
    const list: MenuItem[] = [];
    if (m.password) list.push({ label: sub ? "Lösenord" : "Kopiera lösenord", icon: Copy, disabled: !read || !n.rights.copyPassword, testid: "menu-copy-connection-password", action: () => this.copyConnectionPassword(n.id) });
    if (m.username) list.push({ label: sub ? "Användarnamn" : "Kopiera användarnamn", icon: Copy, disabled: !read, testid: "menu-copy-username", action: () => this.copyField(n.id, "username") });
    if (m.destination) list.push({ label: sub ? "Mål" : "Kopiera mål", icon: Copy, disabled: !read, testid: "menu-copy-destination", action: () => this.copyField(n.id, "destination") });
    if (m.ip) list.push({ label: sub ? "IP-adress" : "Kopiera IP-adress", icon: Copy, disabled: !read, testid: "menu-copy-ip", action: () => this.copyField(n.id, "ip") });
    if (!sub || !list.length) return list;
    return [{ label: "Kopiera innehåll från", icon: ClipboardCopy, disabled: !read, testid: "menu-copy-content", children: list }];
  }

  /** Mappens åtgärder (mappmeny): Ping, Koppla från alla, Administration → Starta om/Stäng av alla, Synka nu. */
  folderMenuItems(n: TreeNode): MenuItem[] {
    const sync: MenuItem[] = n.syncSource ? [{ label: "Synka nu", icon: RefreshCcw, disabled: !n.rights.syncRun || !!app.rights?.readOnly, testid: "menu-sync-now", action: () => this.syncNow(n) }] : [];
    if (n.syncSource?.startsWith("rocket-")) sync.push({ label: "Synkinställningar…", icon: Settings2, testid: "menu-rocket-sync", action: () => this.showRocketSync(n) });
    if (sync.length) sync.push("separator");
    if (n.kind !== "folder-connections" && n.kind !== "folder-link") return sync;
    // "New folder" med en synkroll och sidan "Roles" i egenskapsdialogen.
    const roles: MenuItem[] =
      n.kind === "folder-connections"
        ? [
            { label: "Ny synkmapp…", icon: RefreshCcw, disabled: !n.rights.create || !!app.rights?.readOnly, testid: "menu-new-sync-folder", action: () => this.newSyncFolder(n) },
            { label: "Roller…", icon: Settings2, disabled: !n.rights.read, testid: "menu-roles", action: () => this.showRoles(n.id) },
            "separator",
          ]
        : [];
    const items: MenuItem[] = [
      ...sync,
      ...roles,
      { label: "Ping", icon: Radar, testid: "menu-ping", action: () => this.pingItems([n.id]) },
      { label: "Koppla från alla", icon: Unplug, action: () => this.disconnect([n.id]) },
      { label: "Externa program", icon: AppWindow, disabled: !n.rights.connectExtApp, testid: "menu-ext-apps", children: () => this.extAppItems([n.id]) },
      { label: "Administration", icon: ShieldAlert, testid: "menu-administration", children: this.adminItems([n.id], n.rights.rebootAll, true) },
    ];
    if (app.info?.backend === "rocket-sql")
      items.push({ label: "Anslutningshistorik…", icon: History, disabled: !(app.rights?.idents?.ConnectionHistoryRead ?? true), testid: "menu-history", action: () => this.showHistory(n) });
    items.push("separator");
    return items;
  }

  /** Administration (Wake On LAN, Starta om, Stäng av, Logga ut alla, Skicka meddelande till alla). */
  adminItems(ids: string[], allowed: boolean, folder: boolean): MenuItem[] {
    const confirm = (op: AdminOp, title: string, message: string, label: string) =>
      (this.treeDialog = { kind: "confirm", title, message, confirm: label, run: () => this.admin(ids, op) });
    const items: MenuItem[] = [
      { label: "Wake-on-LAN", icon: Power, action: () => this.wakeOnLan(ids) },
      { label: folder ? "Starta om alla…" : "Starta om…", icon: RotateCw, disabled: !allowed, testid: "menu-admin-reboot", action: () => confirm("reboot", "Starta om", "Datorn startas om direkt. Inloggade användare kopplas från.", "Starta om") },
      { label: folder ? "Stäng av alla…" : "Stäng av…", icon: PowerOff, disabled: !allowed, testid: "menu-admin-shutdown", action: () => confirm("shutdown", "Stäng av", "Datorn stängs av direkt. Inloggade användare kopplas från.", "Stäng av") },
    ];
    if (!folder) {
      items.push({ label: "Logga ut alla…", icon: LogOut, disabled: !allowed, testid: "menu-admin-logoff", action: () => confirm("logOffAll", "Logga ut alla", "Alla användare på datorn loggas ut.", "Logga ut") });
      items.push({ label: "Skicka meddelande till alla…", icon: MessageSquare, disabled: !allowed, testid: "menu-admin-message", action: () => (this.treeDialog = { kind: "message", ids }) });
      // "Refresh Sessions": sessionerna blir noder under anslutningen (SessionWatcher).
      items.push({ label: "Uppdatera sessioner", icon: Users, disabled: !allowed, testid: "menu-admin-sessions", action: () => this.refreshSessions(ids[0]) });
      items.push({ label: "Sessioner…", icon: Users, disabled: !allowed, testid: "menu-admin-sessions-dialog", action: () => this.showSessions(ids[0]) });
    }
    return items;
  }

  /** Sessionsvyn: sessionerna på anslutningens server (WTS). */
  async showSessions(id: string) {
    const n = app.find(id);
    const sessions = await app.run(() => dataApi.serverSessions(id));
    if (sessions) this.treeDialog = { kind: "sessions", title: `Sessioner – ${n?.text ?? ""}`, id, sessions };
  }

  /** "Refresh Sessions": sessionerna på servern blir noder under anslutningen i trädet, och
   *  anslutningen bevakas (SessionWatcher.SetConnection) med miljöns SessionRefreshInterval. */
  async refreshSessions(id: string) {
    if (!(id in this.sessionWatch)) this.sessionWatch[id] = 0;
    const sessions = await app.run(() => dataApi.serverSessions(id));
    if (!sessions) return;
    this.sessionNodes[id] = sessions;
    app.expanded[id] = true;
    if (!sessions.length) app.toast(`${app.find(id)?.text ?? ""}: inga sessioner på servern`, "info");
  }

  /** Snabbmenyn på en sessionsnod (Log Off, Send Message, Shadow session, Show Session Info). */
  sessionMenu(e: MouseEvent, id: string, s: ServerSession) {
    this.menu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "Logga ut", icon: LogOut, testid: "menu-session-logoff", action: () => this.sessionLogoff(id, s.id) },
        { label: "Skicka meddelande…", icon: MessageSquare, testid: "menu-session-message", action: () => (this.treeDialog = { kind: "session-message", title: `Skicka meddelande – ${s.user}`, id, session: s.id }) },
        { label: "Skugga sessionen", icon: Monitor, testid: "menu-session-shadow", action: () => this.sessionShadow(id, s.id) },
        "separator",
        { label: "Visa sessionsinformation", icon: Info, testid: "menu-session-info", action: () => this.sessionInfo(id, s) },
      ],
    };
  }

  /** "Show Session Info": detaljerna i en dialog. */
  async sessionInfo(id: string, s: ServerSession) {
    const text = await app.run(() => dataApi.serverSessionInfo(id, s.id));
    if (text !== undefined) this.treeDialog = { kind: "session-info", title: `Sessionsinformation – ${s.text}`, text };
  }

  async sessionLogoff(id: string, session: number) {
    const r = await app.run(() => dataApi.serverSessionLogoff(id, session));
    if (!r) return;
    if (r.errors.length) app.toast(r.errors.join("\n"), "error");
    if (r.done.length) {
      app.toast(r.done.join("\n"), "success");
      if (this.sessionNodes[id]) await this.refreshSessions(id);
      if (this.treeDialog?.kind === "sessions") await this.showSessions(id);
    }
  }

  /** "New folder" med en synkroll: namn, roll och rollens inställningar (standardvärdena). */
  newSyncFolder(n: TreeNode) {
    const info: RocketSyncInfo = { sync: { kind: "csv", sourceFile: "", deleteOption: "delete", delimiter: ";", importOnly: false, messageImport: false, lastSync: "" }, credentialName: null, requires: null };
    this.treeDialog = { kind: "rocket-sync", title: "Ny synkmapp", id: "", info, parent: n.id };
  }

  /** Mappens roller (ItemRoles). */
  async showRoles(id: string) {
    const n = app.find(id);
    const roles = await app.run(() => dataApi.itemRoles(id));
    if (roles) this.treeDialog = { kind: "roles", title: `Roller – ${n?.text ?? ""}`, id, roles };
  }

  async roleAdd(id: string, kind: string) {
    if ((await app.run(() => dataApi.itemRoleAdd(id, kind))) === undefined) return;
    await app.refreshTree();
    await this.showRoles(id);
  }

  async roleRemove(id: string, role: string) {
    if ((await app.run(() => dataApi.itemRoleRemove(id, role))) === undefined) return;
    await app.refreshTree();
    await this.showRoles(id);
  }

  /** Synkinställningar för en synkmapp med miljöns synkroll. */
  async showRocketSync(n: TreeNode) {
    const info = await app.run(() => dataApi.rocketSyncGet(n.id));
    if (info) this.treeDialog = { kind: "rocket-sync", title: `Synkinställningar – ${n.text}`, id: n.id, info };
  }

  async sessionMessage(id: string, session: number, title: string, message: string) {
    const r = await app.run(() => dataApi.serverSessionMessage(id, session, title, message));
    if (!r) return;
    if (r.errors.length) app.toast(r.errors.join("\n"), "error");
    if (r.done.length) app.toast(r.done.join("\n"), "success");
  }

  async sessionShadow(id: string, session: number) {
    const line = await app.run(() => dataApi.serverSessionShadow(id, session));
    if (line) app.toast(`Startade ${line}`, "success");
  }

  /** Undermenyn "Externa program" (BuildConnectExtAppMenu): mappar som undermenyer. */
  async extAppItems(ids: string[]): Promise<MenuItem[]> {
    const list = await app.run(() => dataApi.extAppMenu());
    if (!list) return [];
    const build = (es: ExtAppEntry[]): MenuItem[] =>
      es.map((e) => (e.folder ? { label: e.name, icon: FolderTree, children: build(e.children) } : { label: e.name, icon: AppWindow, testid: "ext-app-item", action: () => this.connectExtApp(ids, e.id) }));
    return build(list);
  }

  async connectExtApp(ids: string[], app_: string) {
    const r = await app.run(() => dataApi.connectExtApp(ids, app_));
    if (r) app.toast(r.join("\n"), "success");
  }

  /**
   * "Anslut med flera alternativ" som undermeny med färdiga val, utan dialogruta: sparade profiler,
   * var/hur (flik, konsol, IP-adress, eget fönster, helskärm) och "Som <inloggningsuppgift>" med
   * samma val, t.ex. Som Anna → Till konsolen. "Anpassa…" öppnar dialogen för övriga kombinationer
   * (protokoll, spara som profil).
   */
  async multipleOptionsItems(nodes: TreeNode[]): Promise<MenuItem[]> {
    const ids = nodes.map((n) => n.id);
    const run = async (o: Partial<MultipleOptions>) => {
      const options: MultipleOptions = { protocol: null, connectAs: null, place: null, console: false, viaIp: false, ...o };
      const reqs = await app.run(() => dataApi.connectMultipleOptions(ids, options));
      if (reqs?.length) app.queuePasswords(reqs);
    };
    const [o, profiles] = await Promise.all([app.run(() => dataApi.connectAsOptions(ids[0])), app.run(() => dataApi.multiOptionsProfiles())]);
    const ways = (ca: ConnectAs | null, tid: string): MenuItem[] => [
      { label: "I flik", icon: PanelTop, testid: `${tid}-tab`, action: () => run({ connectAs: ca, place: 2 }) },
      { label: "Till konsolen", icon: Monitor, testid: `${tid}-console`, action: () => run({ connectAs: ca, console: true }) },
      { label: "Via IP-adress", icon: Globe, testid: `${tid}-ip`, action: () => run({ connectAs: ca, viaIp: true }) },
      { label: "Konsol via IP-adress", icon: Monitor, testid: `${tid}-console-ip`, action: () => run({ connectAs: ca, console: true, viaIp: true }) },
      { label: "I eget fönster", icon: AppWindowMac, testid: `${tid}-window`, action: () => run({ connectAs: ca, place: 1 }) },
      { label: "I helskärm", icon: Maximize, testid: `${tid}-fullscreen`, action: () => run({ connectAs: ca, place: 0 }) },
    ];
    const items: MenuItem[] = [];
    for (const p of profiles ?? []) items.push({ label: p.name, icon: Bookmark, testid: "multi-profile-item", action: () => run(p.options) });
    if (items.length) items.push("separator");
    items.push(...ways(null, "multi"));
    const creds = o?.credentials ?? [];
    if (creds.length) {
      const credItems: MenuItem[] = creds.map((c) => ({
        label: `Som ${c.folder ? `${c.folder} / ${c.name}` : c.name}`,
        icon: KeyRound,
        testid: "multi-as",
        children: ways({ kind: "credential", id: c.id }, "multi-as"),
      }));
      credItems.push({ label: "Utan inloggningsuppgift", icon: UserRound, testid: "multi-as-none", children: ways({ kind: "none" }, "multi-as-none") });
      // Få uppgifter visas direkt; många samlas under "Som" så att menyn inte blir för lång.
      if (creds.length <= 8) items.push("separator", ...credItems);
      else items.push("separator", { label: "Som", icon: UserRound, testid: "multi-as-list", children: credItems });
    }
    items.push("separator", { label: "Anpassa…", icon: SlidersHorizontal, testid: "multi-custom", action: () => this.openMultipleOptions(nodes) });
    return items;
  }

  /** Dialogen för "Anslut med flera alternativ" (protokoll, kombinationer och spara som profil). */
  openMultipleOptions(nodes: TreeNode[]) {
    this.treeDialog = { kind: "multi-options", title: "Anslut med flera alternativ", ids: nodes.map((n) => n.id), names: nodes.map((n) => n.text).join("; ") };
  }

  /** Check-Out/Check-In/Återställ (ButtonItemCheckoutConnection_Click). */
  async checkToggle(n: TreeNode) {
    const info = await app.run(() => dataApi.checkoutInfo(n.id));
    if (!info) return;
    if (info.action === "checkOut") this.treeDialog = { kind: "checkout", title: `Checka ut – ${n.text}`, id: n.id, info };
    else if (info.action === "checkIn") await this.checkApply(n.id, null, false);
    else if (info.action === "adminReset")
      this.treeDialog = { kind: "confirm", title: "Återställ utcheckning", message: info.message ?? "", confirm: "Återställ", run: () => this.checkApply(n.id, null, false) };
    else app.toast(info.message ?? "Objektet är låst av en annan användare.", "error");
  }

  async checkApply(id: string, comment: string | null, autoCheckin: boolean) {
    const text = await app.run(() => dataApi.checkToggle(id, comment, autoCheckin));
    if (text !== undefined) app.toast(`${app.find(id)?.text ?? ""}: ${text}`, "success");
  }

  /** "Reset Check-Out/Connect" för en kvarglömd egen anslutningsstatus. */
  resetItemState(n: TreeNode) {
    this.treeDialog = {
      kind: "confirm",
      title: "Återställ ansluten",
      message: `”${n.text}” är markerad som ansluten av dig men har ingen öppen session här. Vill du återställa objektets status?`,
      confirm: "Återställ",
      run: async () => {
        const ok = await app.run(() => dataApi.itemStateReset(n.id));
        if (ok !== undefined) app.toast(`${n.text}: status återställd`, "success");
      },
    };
  }

  /** "Sync now": kör synkmappens sparade synk igen. */
  async syncNow(n: TreeNode, password: string | null = null) {
    app.toast(`Synkar ${n.text}…`, "info");
    const r = await app.run(() => dataApi.syncNow(n.id, password));
    // PasswordDialog (SyncEnterPwdForCred) när inloggningsuppgiften saknar sparat lösenord.
    if (r?.passwordFor) {
      this.treeDialog = { kind: "sync-password", title: "Lösenord", id: n.id, text: `Lösenord för inloggningsuppgiften: ${r.passwordFor}`, credential: r.passwordFor };
      return;
    }
    if (r) {
      const skipped = r.skipped?.length ? `, ${r.skipped.length} rader hoppades över` : "";
      app.toast(`${n.text}: ${r.found} hittade, ${r.added} nya, ${r.updated} ändrade, ${r.removed} borttagna${skipped}`, "success");
    }
  }

  async admin(ids: string[], op: AdminOp, title: string | null = null, message: string | null = null) {
    const r = await app.run(() => dataApi.admin(ids, op, title, message));
    if (!r) return;
    if (r.errors.length) app.toast(r.errors.join("\n"), "error");
    if (r.done.length) app.toast(r.done.join("\n"), "success");
  }

  /** Undermenyn "Anslut som": Ingen, Anpassad…, Senast använda och inloggningsuppgifterna (BuildConnectAsMenu). */
  async connectAsItems(id: string, run: (ca: ConnectAs) => void, title = "Anslut som"): Promise<MenuItem[]> {
    const o = await app.run(() => dataApi.connectAsOptions(id));
    if (!o) return [];
    const custom = () => (this.treeDialog = { kind: "login", title, submit: (username, password) => run({ kind: "custom", username, password }) });
    const items: MenuItem[] = [
      { label: "Ingen", testid: "connect-as-none", action: () => run({ kind: "none" }) },
      { label: "Anpassad…", testid: "connect-as-custom", action: custom },
      // "Browse" (BrowseNavigationObjectsDialog över Credentials; ContextMenuSettings.ShowConnectAsBrowse).
      ...(this.copyMenu.connectAsBrowse ? [{ label: "Bläddra…", icon: FolderTree, testid: "connect-as-browse", action: () => (this.treeDialog = { kind: "browse", title: "Välj inloggningsuppgift", run }) } satisfies MenuItem] : []),
      {
        label: "Senast använda",
        icon: History,
        testid: "connect-as-last",
        children: o.lastUsed.map((l) => ({ label: l.label, action: () => run(l.connectAs) }) satisfies MenuItem),
      },
    ];
    if (o.credentials.length) items.push("separator");
    for (const c of o.credentials) items.push({ label: c.folder ? `${c.folder} / ${c.name}` : c.name, icon: KeyRound, action: () => run({ kind: "credential", id: c.id }) });
    return items;
  }

  /** Öppna sessioner för anslutningen. */
  openSessions(n: TreeNode) {
    return Object.values(app.sessions).filter((s) => s.connection === n.id && !s.closed);
  }

  async connectAs(id: string, ca: ConnectAs) {
    const req = await app.run(() => dataApi.connectAs(id, ca));
    if (req) app.passwordRequest = req;
  }

  async reconnectItems(ids: string[], ca: ConnectAs | null) {
    const reqs = await app.run(() => dataApi.reconnectItems(ids, ca));
    if (reqs?.length) app.queuePasswords(reqs);
  }

  async disconnect(ids: string[]) {
    const n = await app.run(() => dataApi.disconnectItems(ids));
    if (n !== undefined) app.toast(n ? `Kopplade från ${n} session${n === 1 ? "" : "er"}` : "Inga öppna sessioner", "info");
  }

  async connectProtocol(id: string, protocol: string) {
    const req = await app.run(() => dataApi.connectWithProtocol(id, protocol));
    if (req) app.passwordRequest = req;
  }

  async connectLaps(id: string) {
    app.toast("Hämtar LAPS-lösenordet…", "info");
    const req = await app.run(() => dataApi.connectViaLaps(id));
    if (req) app.passwordRequest = req;
  }

  async defaultBrowser(id: string) {
    const url = await app.run(() => dataApi.connectDefaultBrowser(id));
    if (url) app.toast(`Öppnade ${url}`, "success");
  }

  async copyConnectionPassword(id: string) {
    const ok = await app.run(() => dataApi.connectionCopyPassword(id));
    if (ok !== undefined) app.toast("Lösenordet kopierades till urklipp", "success");
  }

  /** Ping (statusbild i trädet och resultat i en notis). */
  async pingItems(ids: string[]) {
    const r = await app.run(() => dataApi.ping(ids));
    if (!r) return;
    for (const p of r) this.ping[p.id] = { ok: p.ok, ms: p.roundTripMs, error: p.error };
    const ok = r.filter((p) => p.ok);
    const bad = r.filter((p) => !p.ok);
    if (ok.length) app.toast(`Ping svarade: ${ok.map((p) => `${p.name} (${p.roundTripMs} ms)`).join(", ")}`, "success");
    if (bad.length) app.toast(`Ping svarade inte: ${bad.map((p) => `${p.name}: ${p.error}`).join("; ")}`, "error");
    if (!r.length) app.toast("Inga anslutningar att pinga", "info");
  }

  async showHistory(n: TreeNode) {
    const rows = await app.run(() => dataApi.history(n.id));
    if (rows) this.treeDialog = { kind: "history", title: `Anslutningshistorik – ${n.text}`, rows };
  }

  async createShortcut(ids: string[]) {
    const files = await app.run(() => dataApi.createShortcut(ids));
    if (files) app.toast(`Genväg skapad: ${files.join(", ")}`, "success");
  }

  async connectWith(id: string, useIp: boolean, port: number | null, console = false, place: number | null = null, withoutPlugin = false) {
    const req = await app.run(() => dataApi.connectWithOptions(id, useIp, port, console, place, withoutPlugin));
    if (req) app.passwordRequest = req;
  }

  async copyField(id: string, field: "destination" | "ip" | "username") {
    const text = await app.run(() => dataApi.copyField(id, field));
    if (text !== undefined) app.toast(`Kopierade ${text}`, "success");
  }

  /** Wake On LAN för anslutningarna (mappar ger sina anslutningar). */
  async wakeOnLan(ids: string[]) {
    const r = await app.run(() => dataApi.wakeOnLan(ids));
    if (!r) return;
    if (r.errors.length) app.toast(r.errors.join("\n"), "error");
    if (r.sent.length) app.toast(`Wake-on-LAN skickades till ${r.sent.join(", ")}`, "success");
  }

  /** Får de markerade objekten redigeras samtidigt? (AllowMultiEdit, samma typ, inga favoriter) */
  multiEditBlocker(nodes: TreeNode[]): string | null {
    if (nodes.length > 1 && !(app.rights?.multiEdit ?? true)) return "Kräver behörigheten AllowMultiEdit";
    if (nodes.some((n) => n.kind === "favorite" || n.kind === "folder-link" || n.kind === "folder-favorites")) return "Favoriter kan inte redigeras samtidigt";
    if (nodes.some((n) => n.parentId === NIL)) return "Rotmappar kan inte redigeras";
    const family = (k: string) => (k.startsWith("folder") ? "folder" : k);
    if (new Set(nodes.map((n) => family(n.kind))).size > 1) return "Objekt av olika typ är markerade";
    if (!nodes.every((n) => ["connection", "credential", "application"].includes(n.kind) || n.kind.startsWith("folder"))) return "Objekttypen kan inte redigeras samtidigt";
    return null;
  }

  /** Snabbmenyn när flera objekt är markerade (Egenskaper → Multi-Edit, Ta bort, Klipp ut, Anslut alla). */
  multiMenuItems(nodes: TreeNode[], confirmDelete: (nodes: TreeNode[]) => void): MenuItem[] {
    const ids = nodes.map((n) => n.id);
    const blocker = this.multiEditBlocker(nodes);
    const connectable = nodes.filter((n) => n.kind === "connection" || n.kind === "favorite" || n.kind.startsWith("folder-connections"));
    const conns = nodes.filter((n) => n.kind === "connection");
    const folders = nodes.filter((n) => n.kind.startsWith("folder") && n.parentId !== NIL && n.kind !== "folder-favorites");
    const items: MenuItem[] = [
      { label: `Redigera ${nodes.length} objekt…`, icon: SlidersHorizontal, shortcut: "Alt+Enter", disabled: !!blocker, action: () => this.open({ kind: "multi-edit", ids }) },
    ];
    if (folders.length === nodes.length) items.push({ label: "Redigera underobjekt…", icon: ListTree, disabled: !(app.rights?.multiEdit ?? true), action: () => this.open({ kind: "multi-children", ids }) });
    if (connectable.length) items.push({ label: "Anslut alla", icon: Plug, action: () => this.connectAll(connectable.map((n) => n.id)) });
    // Anslut som: inloggningen (t.ex. användarnamn och lösenord som anges en gång) används för alla markerade.
    if (connectable.length) {
      const first = (conns[0] ?? connectable[0]).id;
      const all = connectable.map((n) => n.id);
      items.push({
        label: "Anslut alla som",
        icon: UserRound,
        disabled: !connectable.every((n) => n.rights.read && n.rights.connectAs),
        testid: "menu-connect-all-as",
        children: () => this.connectAsItems(first, (ca) => this.connectManyAs(all, ca), `Anslut som – ${connectable.length} markerade`),
      });
    }
    if (connectable.length && this.copyMenu.multipleOptions)
      items.push({ label: "Anslut med flera alternativ", icon: ListChecks, disabled: !connectable.every((n) => n.rights.connectMultipleOptions), testid: "menu-connect-multiple", children: () => this.multipleOptionsItems(connectable) });
    if (connectable.length) items.push({ label: "Wake-on-LAN", icon: Power, action: () => this.wakeOnLan(connectable.map((n) => n.id)) });
    if (connectable.length) items.push({ label: "Ping", icon: Radar, testid: "menu-ping", action: () => this.pingItems(connectable.map((n) => n.id)) });
    if (connectable.length) items.push({ label: "Koppla från alla", icon: Unplug, action: () => this.disconnect(connectable.map((n) => n.id)) });
    if (connectable.length) items.push({ label: "Skapa genvägar", icon: FileSymlink, action: () => this.createShortcut(connectable.map((n) => n.id)) });
    if (conns.length) items.push({ label: "Lägg till i favoriter", icon: Star, disabled: !!app.rights?.readOnly, action: () => this.favoritesMany(conns.map((n) => n.id)) });
    items.push("separator");
    items.push({ label: "Klipp ut", icon: Scissors, shortcut: "Ctrl+X", disabled: !nodes.every((n) => this.canCut(n)), action: () => this.cutMany(nodes) });
    items.push({ label: `Ta bort ${nodes.length} objekt`, icon: Trash2, danger: true, shortcut: "Del", disabled: !nodes.every((n) => n.parentId !== NIL && n.rights.delete), action: () => confirmDelete(nodes) });
    return items;
  }

  /** "Anslut alla som": samma inloggning för alla markerade; återstående lösenordsfrågor i tur och ordning. */
  async connectManyAs(ids: string[], ca: ConnectAs) {
    const reqs = await app.run(() => dataApi.connectManyAs(ids, ca));
    if (reqs?.length) app.queuePasswords(reqs);
  }

  /** "Anslut alla": markerade anslutningar och allt i markerade mappar; lösenordsfrågorna visas i tur och ordning. */
  async connectAll(ids: string[]) {
    const reqs = await app.run(() => dataApi.connectMany(ids));
    if (reqs?.length) app.queuePasswords(reqs);
  }

  async favoritesMany(ids: string[]) {
    const n = await app.run(() => dataApi.favoritesMany(ids));
    if (n !== undefined) app.toast(n ? `${n} favoriter lades till` : "Alla är redan favoriter", "success");
  }

  cutMany(nodes: TreeNode[]) {
    if (!nodes.length || !nodes.every((n) => this.canCut(n))) return;
    this.cut = nodes.map((n) => n.id);
    app.toast(nodes.length === 1 ? `Klipp ut ${nodes[0].text} – välj en mapp och Klistra in` : `Klipp ut ${nodes.length} objekt – välj en mapp och Klistra in`, "info");
  }

  async copyPassword(id: string) {
    const ok = await app.run(() => dataApi.copyPassword(id));
    if (ok !== undefined) app.toast("Lösenordet kopierades till urklipp", "success");
  }

  /** Loggvyerna (bara Rocket-databaser). */
  openLogs() {
    app.openTab({ key: "logs", view: "logs", title: "Loggar" });
  }

  /** Redigerar en nod; favoriter redigerar sitt mål. */
  editNode(n: TreeNode) {
    if (n.parentId === NIL) return;
    this.edit({ id: n.id }, n.text);
  }

  /** Klipp ut kräver att objektet får tas bort och den globala rättigheten MoveItems. */
  canCut(n: TreeNode): boolean {
    return n.parentId !== NIL && n.rights.delete && n.rights.edit && (app.rights?.moveItems ?? true);
  }

  cutNode(n: TreeNode) {
    this.cutMany([n]);
  }

  /** Tangenter i trädet: Alt+Enter, Ctrl+X, Ctrl+V. Returnerar true om tangenten hanterades. */
  treeKey(e: KeyboardEvent, n: TreeNode): boolean {
    const mod = e.ctrlKey || e.metaKey;
    const many = app.selection.length > 1 ? this.selectedNodes() : null;
    if (e.altKey && e.key === "Enter") {
      if (many) {
        if (!this.multiEditBlocker(many)) this.open({ kind: "multi-edit", ids: many.map((x) => x.id) });
      } else this.editNode(n);
    } else if (mod && e.key.toLowerCase() === "z") this.undo();
    else if (mod && e.key.toLowerCase() === "x") this.cutMany(many ?? [n]);
    else if (mod && e.key.toLowerCase() === "v") {
      const target = n.kind.startsWith("folder") ? n : app.find(n.parentId);
      if (this.cut.length && target && this.canMoveAll(this.cut, target)) this.paste(target);
    } else return false;
    return true;
  }

  /** Menyn bakom "Byt miljö" i sidopanelen. */
  environmentMenu(): MenuItem[] {
    return [
      { label: "Standardmiljö (lokal)", icon: HardDrive, action: () => app.run(() => dataApi.openDefault()) },
      { label: "Öppna lokal miljöfil…", icon: FolderOpen, action: () => this.open({ kind: "local", create: false }) },
      { label: "Ny lokal miljöfil…", icon: FilePlus2, action: () => this.open({ kind: "local", create: true }) },
      "separator",
      { label: "Rocket-filmiljö…", icon: FileLock2, action: () => this.open({ kind: "rocket-file" }) },
      { label: "Rocket-databas (SQL Server)…", icon: Database, action: () => this.open({ kind: "sql" }) },
      { label: "Rocket-miljöer på datorn…", icon: List, disabled: !this.environmentManager(), action: () => this.open({ kind: "rocket-envs" }) },
      "separator",
      ...(app.info?.backend === "rocket-sql" ? [{ label: "Loggar…", icon: ScrollText, disabled: !(app.rights?.logs ?? true), action: () => this.openLogs() } satisfies MenuItem, "separator" as const] : []),
      // SecureCRT-sessioner (.ini), XML-export och .rdp-filer (inte Rocket-miljöerna, som står ovan).
      ...this.importMenu().filter((_, i) => i !== 2),
      "separator",
      ...this.offlineMenu(),
      { label: "Skapa portabel version…", icon: Usb, disabled: !(app.rights?.portableVersion ?? true), action: () => this.open({ kind: "portable" }) },
      { label: "Miljövariabler…", icon: Variable, action: () => this.open({ kind: "variables" }) },
    ];
  }

  /** Offline-meny: växla till offline (global OfflineMode) eller återanslut. */
  offlineMenu(): MenuItem[] {
    if (app.info?.backend !== "rocket-sql") return [];
    if (app.info.offline) return [{ label: "Återanslut till databasen", icon: Wifi, action: () => this.reconnect(false) }];
    return [{ label: "Växla till offline", icon: WifiOff, disabled: !(app.rights?.offlineMode ?? true), action: () => this.switchOffline() }];
  }

  async switchOffline() {
    const ok = await app.run(() => dataApi.switchOffline());
    if (ok !== undefined) {
      await Promise.all([app.refreshInfo(), app.refreshTree()]);
      app.toast("Offline: du arbetar med den lokala kopian – ändringar sparas lokalt och synkas när databasen nås igen", "info");
    }
  }

  /** Försöker återansluta (TryReconnectFromOffline). `quiet` för det automatiska försöket. */
  async reconnect(quiet: boolean): Promise<boolean> {
    // Ett försök i taget: det automatiska försöket och knappen får inte köras samtidigt.
    if (this.reconnecting) return this.reconnecting;
    this.reconnecting = this.reconnectOnce(quiet).finally(() => (this.reconnecting = null));
    return this.reconnecting;
  }
  private reconnecting: Promise<boolean> | null = null;

  private async reconnectOnce(quiet: boolean): Promise<boolean> {
    const ok = quiet ? await dataApi.reconnect().catch(() => false) : await app.run(() => dataApi.reconnect());
    if (ok) {
      await Promise.all([app.refreshInfo(), app.refreshTree()]);
      app.toast("Databasen är tillgänglig igen – miljön lästes om och offlineläget lämnades", "success");
      await this.checkSync();
    } else if (!quiet && ok === false) {
      app.toast("Databasen kan fortfarande inte nås – du fortsätter offline", "error");
    }
    return !!ok;
  }

  importMenu(): MenuItem[] {
    // Import kräver den globala ExportImport och att nya objekt får skapas i Anslutningar.
    const root = app.tree.find((r) => r.kind === "folder-connections");
    const blocked = !(app.rights?.exportImport ?? true) || !(root?.rights.create ?? true);
    return [
      { label: "Importera SecureCRT-sessioner…", icon: FolderInput, disabled: blocked, action: () => this.open({ kind: "import-securecrt" }) },
      { label: "Importera .rdp-filer…", icon: MonitorDown, disabled: blocked, action: () => this.open({ kind: "import-rdp" }) },
      { label: "Öppna Rocket-miljö…", icon: List, disabled: !this.environmentManager(), action: () => this.open({ kind: "rocket-envs" }) },
      { label: "Importera inställningar från XML-fil (SecureCRT)…", icon: FolderInput, disabled: blocked, testid: "menu-import-xml", action: () => this.open({ kind: "import-securecrt-xml" }) },
    ];
  }

  /** Miljöhanteraren kräver den globala EnvironmentManagerRead i den öppna miljön. */
  environmentManager(): boolean {
    return app.rights?.environmentManager ?? true;
  }

  /** Får nya objekt skapas i rotmappen av sorten `kind`? (synkmappar skapas där) */
  rootCreatable(kind: string): boolean {
    return app.tree.find((r) => r.kind === kind)?.rights.create ?? true;
  }

  /** Menyn bakom Synkronisering i aktivitetsremsan. */
  syncMenu(): MenuItem[] {
    return [
      { label: "Synka från Active Directory…", icon: Network, disabled: !this.rootCreatable("folder-connections"), action: () => this.open({ kind: "sync-ad" }) },
      { label: "Synka från KeePass…", icon: KeyRound, disabled: !this.rootCreatable("folder-credentials"), action: () => this.open({ kind: "sync-keepass" }) },
    ];
  }
}

export const data = new DataState();
