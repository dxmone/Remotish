// Appens tillstånd i webbvyn (Svelte 5-runes). Sanningen ligger i Rust; detta är en spegel.

import { api, events, errorText, type AppInfo, type GlobalRights, type PasswordRequest, type SessionInfo, type TreeNode } from "./api";

/** En flik: vilken vy (se lib/views.ts) och dess egenskaper. Sessionsflikar har `session`. */
export type Tab = {
  key: string;
  view: string;
  title?: string;
  session?: number;
  props?: Record<string, unknown>;
};

export type Toast = { id: number; text: string; tone: "info" | "success" | "error" };

/** Prefix i backendens fel när objektstatus kräver ett ja (se checkout.rs). */
const LOCK_WARNING = "LÅST-VARNING:";

/** Sessionen som det här fönstret visar ("Connect in Separate Window"); null i huvudfönstret. */
export const sessionWindowId: number | null = ((window as unknown as { __REMOTISH_SESSION__?: number }).__REMOTISH_SESSION__ ?? null);

class AppState {
  info = $state<AppInfo | null>(null);
  tree = $state<TreeNode[]>([]);
  /** Globala rättigheter; null innan de lästs (behandlas som tillåtet). */
  rights = $state<GlobalRights | null>(null);
  sessions = $state<Record<number, SessionInfo>>({});
  tabs = $state<Tab[]>([{ key: "home", view: "home", title: "Start" }]);
  active = $state<string>("home");
  /** Objektet med fokus i trädet (och ankaret för Skift-markering). */
  private focused = $state<string | null>(null);
  /** Flera markerade objekt (Ctrl/Skift); tom när bara `selected` är markerad. */
  multi = $state<string[]>([]);
  expanded = $state<Record<string, boolean>>({});
  filter = $state("");
  status = $state("");
  private pwRequest = $state<PasswordRequest | null>(null);
  /** Lösenordsfrågor som väntar (t.ex. efter "Anslut alla"). */
  private pwQueue: PasswordRequest[] = [];
  paletteOpen = $state(false);
  theme = $state<"dark" | "light">((localStorage.getItem("remotish-theme") as "dark" | "light") ?? "dark");
  toasts = $state<Toast[]>([]);
  /** Senast öppnade anslutningar (id, senaste först), sparas på datorn. Visas på startsidan. */
  recent = $state<string[]>(readRecent());
  /** Ctrl+K öppnar sökningen även när ett fjärrskrivbord har tangentbordet. */
  paletteInRemote = $state(localStorage.getItem("remotish-palette-in-remote") !== "0");
  private toastSeq = 0;

  /** Markerat objekt; att sätta det markerar bara det objektet. */
  get selected(): string | null {
    return this.focused;
  }
  set selected(id: string | null) {
    this.focused = id;
    this.multi = [];
  }

  /** Alla markerade objekt (minst det med fokus). */
  get selection(): string[] {
    return this.multi.length ? this.multi : this.focused ? [this.focused] : [];
  }

  isSelected(id: string): boolean {
    return this.multi.length ? this.multi.includes(id) : this.focused === id;
  }

  /** Ctrl+klick: lägg till eller ta bort objektet ur markeringen. */
  toggleSelect(id: string) {
    const cur = this.selection;
    const next = cur.includes(id) ? cur.filter((x) => x !== id) : [...cur, id];
    this.focused = id;
    this.multi = next.length > 1 ? next : [];
    if (next.length === 1) this.focused = next[0];
    if (next.length === 0) this.focused = null;
  }

  /** Skift+klick eller Skift+pil: markera allt mellan ankaret och objektet i synlig ordning. */
  selectRange(id: string, order: string[]) {
    const anchor = this.focused ?? id;
    const a = order.indexOf(anchor);
    const b = order.indexOf(id);
    if (a < 0 || b < 0) {
      this.selected = id;
      return;
    }
    const range = order.slice(Math.min(a, b), Math.max(a, b) + 1);
    // Ankaret ligger kvar; fokus följer med visuellt genom markeringen.
    this.multi = range.length > 1 ? range : [];
    if (range.length === 1) this.focused = id;
  }

  get passwordRequest(): PasswordRequest | null {
    return this.pwRequest;
  }
  /** Att stänga en lösenordsfråga (null) visar nästa i kön. */
  set passwordRequest(r: PasswordRequest | null) {
    this.pwRequest = r ?? this.pwQueue.shift() ?? null;
  }

  /** Antal lösenordsfrågor som väntar efter den som visas. */
  get passwordsQueued(): number {
    return this.pwQueue.length;
  }

  /** Avbryt i lösenordsfrågan avbryter hela flödet: den visade frågan och alla som väntar i kön. */
  cancelPasswords() {
    const all = [this.pwRequest, ...this.pwQueue.splice(0)].filter((r): r is PasswordRequest => !!r);
    this.pwRequest = null;
    for (const r of all) void api.cancelPassword(r.requestId);
  }

  /** Tar ut alla väntande lösenordsfrågor (för "Använd för alla"); den som visas stängs. */
  takeQueuedPasswords(): PasswordRequest[] {
    const rest = this.pwQueue.splice(0);
    this.pwRequest = null;
    return rest;
  }

  /** Visar flera lösenordsfrågor efter varandra. */
  queuePasswords(reqs: PasswordRequest[]) {
    this.pwQueue.push(...reqs);
    if (!this.pwRequest) this.pwRequest = this.pwQueue.shift() ?? null;
  }

  async init() {
    document.documentElement.dataset.theme = this.theme;
    await Promise.all([this.refreshInfo(), this.refreshTree(), this.refreshSessions()]);
    if (this.info?.portable) this.onPortableStart();
    events.status((s) => (this.status = s));
    events.treeChanged(() => this.refreshTree());
    events.session((s) => this.onSession(s));
    events.passwordRequest((r) => (this.passwordRequest = r));
    events.sessionClosed((id) => this.onSessionClosed(id));
  }

  /** Backenden stängde sessionen (t.ex. när dess egna fönster stängdes): fliken tas bort. */
  onSessionClosed(id: number) {
    delete this.sessions[id];
    const i = this.tabs.findIndex((t) => t.session === id);
    if (i < 0) return;
    const key = this.tabs[i].key;
    this.tabs.splice(i, 1);
    if (this.active === key) this.active = this.tabs[Math.max(0, i - 1)]?.key ?? "home";
    if (this.tabs.length === 0) {
      this.tabs.push({ key: "home", view: "home", title: "Start" });
      this.active = "home";
    }
  }

  /**
   * Portabel version som pekar på en Rocket-filmiljö eller databas (portable.json med
   * SettingsFile/DCS): öppna dialogen förifylld, lösenordet anges av användaren.
   */
  private async onPortableStart() {
    const { dataApi } = await import("./api-data");
    const { data } = await import("./data.svelte");
    const info = await dataApi.portableInfo().catch(() => null);
    const env = info?.environment;
    if (env?.kind === "rocketFile") data.open({ kind: "rocket-file", path: env.file });
    else if (env?.kind === "sql") data.open({ kind: "sql", prefill: env.form, name: "portabel version" });
  }

  async refreshInfo() {
    this.info = await api.appInfo();
    this.status = this.info.status;
  }

  async refreshTree() {
    const [tree, rights] = await Promise.all([api.tree(), api.rightsGlobal()]);
    this.tree = tree;
    this.rights = rights;
    // Rotmapparna är utfällda från början.
    for (const n of this.tree) if (this.expanded[n.id] === undefined) this.expanded[n.id] = true;
  }

  async refreshSessions() {
    for (const s of await api.sessions()) this.onSession(s);
  }

  onSession(s: SessionInfo) {
    // Ett sessionsfönster visar bara sin egen session.
    if (sessionWindowId !== null && s.id !== sessionWindowId) return;
    const isNew = !this.sessions[s.id];
    this.sessions[s.id] = s;
    if (isNew && s.connection) this.rememberRecent(s.connection);
    if (sessionWindowId === null && s.window) {
      // Sessionen visas i ett eget fönster: ingen flik i huvudfönstret (en redan öppnad tas bort).
      const i = this.tabs.findIndex((t) => t.session === s.id);
      if (i >= 0) {
        const key = this.tabs[i].key;
        this.tabs.splice(i, 1);
        if (this.active === key) this.active = this.tabs[Math.max(0, i - 1)]?.key ?? "home";
      }
      return;
    }
    if (isNew) this.openTab({ key: `s${s.id}`, view: s.kind, session: s.id });
  }

  openTab(tab: Tab) {
    if (!this.tabs.some((t) => t.key === tab.key)) this.tabs.push(tab);
    this.active = tab.key;
  }

  closeTab(key: string) {
    const i = this.tabs.findIndex((t) => t.key === key);
    if (i < 0) return;
    const tab = this.tabs[i];
    if (tab.session !== undefined) {
      api.closeSession(tab.session);
      delete this.sessions[tab.session];
    }
    this.tabs.splice(i, 1);
    if (this.active === key) this.active = this.tabs[Math.max(0, i - 1)]?.key ?? "home";
    if (this.tabs.length === 0) {
      this.tabs.push({ key: "home", view: "home", title: "Start" });
      this.active = "home";
    }
  }

  setTheme(t: "dark" | "light") {
    this.theme = t;
    localStorage.setItem("remotish-theme", t);
    document.documentElement.dataset.theme = t;
  }

  rememberRecent(id: string) {
    this.recent = [id, ...this.recent.filter((x) => x !== id)].slice(0, RECENT_MAX);
    localStorage.setItem("remotish-recent", JSON.stringify(this.recent));
  }

  setPaletteInRemote(on: boolean) {
    this.paletteInRemote = on;
    localStorage.setItem("remotish-palette-in-remote", on ? "1" : "0");
  }

  toast(text: string, tone: Toast["tone"] = "info") {
    const id = ++this.toastSeq;
    this.toasts.push({ id, text, tone });
    setTimeout(() => (this.toasts = this.toasts.filter((t) => t.id !== id)), tone === "error" ? 6000 : 3500);
  }

  /**
   * Kör ett backend-anrop och visar fel som notis. Kräver objektstatus ett ja ("redan
   * ansluten/utcheckad av … – vill du verkligen ansluta?") frågas användaren, och anropet görs om.
   */
  async run<T>(f: () => Promise<T>): Promise<T | undefined> {
    try {
      return await f();
    } catch (e) {
      const text = errorText(e);
      if (text.startsWith(LOCK_WARNING)) return this.confirmLocked(text.slice(LOCK_WARNING.length), f);
      this.toast(text, "error");
      return undefined;
    }
  }

  private async confirmLocked<T>(rest: string, f: () => Promise<T>): Promise<T | undefined> {
    const sep = rest.indexOf("|");
    const id = rest.slice(0, sep);
    const message = rest.slice(sep + 1);
    const { data } = await import("./data.svelte");
    const { dataApi } = await import("./api-data");
    return new Promise((resolve) => {
      data.treeDialog = {
        kind: "confirm",
        title: "Anslut",
        message,
        confirm: "Anslut ändå",
        run: async () => {
          await dataApi.itemStateAccept(id);
          resolve(await this.run(f));
        },
        cancel: () => resolve(undefined),
      };
    });
  }

  async connect(id: string) {
    const req = await this.run(() => api.connect(id));
    if (req) this.passwordRequest = req;
  }

  async quickConnect(text: string) {
    const req = await this.run(() => api.quickConnect(text));
    if (req) this.passwordRequest = req;
  }

  /** Får användaren snabbansluta? (den globala QuickConnect) */
  get canQuickConnect(): boolean {
    return this.rights?.quickConnect ?? true;
  }

  /** Hittar en nod i trädet. */
  find(id: string, nodes: TreeNode[] = this.tree): TreeNode | null {
    for (const n of nodes) {
      if (n.id === id) return n;
      const f = this.find(id, n.children);
      if (f) return f;
    }
    return null;
  }

  /** Alla anslutningar (platt), för kommandopaletten. */
  connections(nodes: TreeNode[] = this.tree, path: string[] = [], out: { node: TreeNode; path: string }[] = []) {
    for (const n of nodes) {
      if (n.kind === "connection" || n.kind === "favorite") out.push({ node: n, path: path.join(" / ") });
      this.connections(n.children, n.kind.startsWith("folder") ? [...path, n.text] : path, out);
    }
    return out;
  }
}

const RECENT_MAX = 12;

function readRecent(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem("remotish-recent") ?? "[]");
    return Array.isArray(v) ? v.filter((x) => typeof x === "string").slice(0, RECENT_MAX) : [];
  } catch {
    return [];
  }
}

export const app = new AppState();
