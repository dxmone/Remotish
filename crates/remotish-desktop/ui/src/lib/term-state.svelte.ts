// Tillstånd för terminaltillägg, filöverföring och skript (Svelte 5-runes). Sanningen ligger i
// Rust; detta är en spegel som uppdateras av händelser från backenden.

import { app } from "./state.svelte";
import { crtApi, crtEvents } from "./api-crt";
import { termApi, termEvents, type CommandButton, type ScriptDialog, type ScriptsView, type TermInfo, type Target, type TftpView, type ZmodemProgress, type LogLine, type TerminalPrefs } from "./api-term";

function stored<T>(key: string, fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return v === null ? fallback : (JSON.parse(v) as T);
  } catch {
    return fallback;
  }
}

class TermState {
  buttons = $state<CommandButton[]>([]);
  info = $state<Record<number, TermInfo>>({});
  zmodem = $state<Record<number, ZmodemProgress>>({});
  scripts = $state<ScriptsView>({ running: [], log: [], dialogs: [], recent: [], vbscript: false, jscript: false });
  tftp = $state<TftpView | null>(null);
  /** Kommandofönstret (chatt / skicka till alla) under terminalerna. */
  commandWindow = $state<boolean>(stored("remotish-command-window", false));
  /** Knappfältet under terminalerna. */
  buttonBar = $state<boolean>(stored("remotish-button-bar", true));
  /** Teckenstorlek per session (Ctrl+= / Ctrl+-). */
  fontSize = $state<Record<number, number>>({});
  /** Kommandofönstrets mål: aktiv, alla eller valda sessioner. */
  sendMode = $state<"active" | "all" | "some">(stored("remotish-send-mode", "active"));
  sendSome = $state<number[]>([]);
  /** Skicka tecken direkt (chattläge): varje tangent skickas direkt. */
  chat = $state<boolean>(stored("remotish-command-chat", false));
  buttonEditor = $state(false);
  /** Globala terminalinställningar (kopiera vid markering, inklistring). */
  prefs = $state<TerminalPrefs>({ copyOnSelect: false, pasteOnRightClick: false, pasteLineDelayMs: 0, pasteCharDelayMs: 0, multilinePasteConfirm: null });
  private started = false;

  async init() {
    if (this.started) return;
    this.started = true;
    termEvents.buttons((b) => (this.buttons = b));
    termEvents.termInfo((i) => (this.info[i.id] = i));
    termEvents.zmodem((z) => (this.zmodem[z.id] = z));
    termEvents.scripts((v) => (this.scripts = { ...v, log: this.scripts.log.length > v.log.length ? this.scripts.log : v.log }));
    termEvents.scriptLog((l) => this.pushLog(l));
    termEvents.dialog((d) => {
      if (!this.scripts.dialogs.some((x) => x.id === d.id)) this.scripts.dialogs.push(d);
    });
    termEvents.dialogClosed((id) => (this.scripts.dialogs = this.scripts.dialogs.filter((d) => d.id !== id)));
    termEvents.tftp((v) => (this.tftp = v));
    termEvents.prefs((p) => (this.prefs = p));
    // Ett skript ändrade crt.CommandWindow (Visible, SendToAllSessions, SendCharactersImmediately).
    crtEvents.commandWindow((c) => {
      if (c.visible !== this.commandWindow) this.setCommandWindow(c.visible, false);
      if (c.sendCharactersImmediately !== this.chat) this.setChat(c.sendCharactersImmediately, false);
      if (c.sendToAllSessions !== (this.sendMode === "all")) this.setSendMode(c.sendToAllSessions ? "all" : "active", false);
    });
    this.syncCommandWindow();
    termEvents.activate((id) => {
      const tab = app.tabs.find((t) => t.session === id);
      if (tab) app.active = tab.key;
    });
    termEvents.clipboard((t) => navigator.clipboard.writeText(t).catch(() => {}));
    // Återanslutning i samma flik: byt sessionen innan den nya sessionen meddelas.
    termEvents.replaced(({ old, info }) => {
      const tab = app.tabs.find((t) => t.session === old);
      app.sessions[info.id] = info;
      if (tab) tab.session = info.id;
      if (this.fontSize[old]) this.fontSize[info.id] = this.fontSize[old];
      delete app.sessions[old];
      delete this.info[old];
      delete this.zmodem[old];
    });
    const [buttons, scripts] = await Promise.all([termApi.buttons(), termApi.scripts()]);
    this.buttons = buttons;
    this.scripts = scripts;
    this.prefs = await termApi.prefs().catch(() => this.prefs);
  }

  private pushLog(l: LogLine) {
    this.scripts.log.push(l);
    if (this.scripts.log.length > 1000) this.scripts.log.splice(0, this.scripts.log.length - 1000);
  }

  async loadInfo(id: number) {
    const i = await termApi.info(id).catch(() => null);
    if (i) this.info[id] = i;
    const z = await termApi.zmodem(id).catch(() => null);
    if (z) this.zmodem[id] = z;
  }

  setCommandWindow(on: boolean, sync = true) {
    this.commandWindow = on;
    localStorage.setItem("remotish-command-window", JSON.stringify(on));
    if (sync) this.syncCommandWindow();
  }

  setChat(on: boolean, sync = true) {
    this.chat = on;
    localStorage.setItem("remotish-command-chat", JSON.stringify(on));
    if (sync) this.syncCommandWindow();
  }

  /** Skript ser gränssnittets kommandofönster i crt.CommandWindow (crt_ui.rs). */
  syncCommandWindow() {
    crtApi.commandWindowSet({ visible: this.commandWindow, sendToAllSessions: this.sendMode === "all", sendCharactersImmediately: this.chat }).catch(() => {});
  }

  setButtonBar(on: boolean) {
    this.buttonBar = on;
    localStorage.setItem("remotish-button-bar", JSON.stringify(on));
  }

  setSendMode(m: "active" | "all" | "some", sync = true) {
    this.sendMode = m;
    localStorage.setItem("remotish-send-mode", JSON.stringify(m));
    if (sync) this.syncCommandWindow();
  }

  /** Terminalsessioner (inte SFTP/grafiska) i flikordning. */
  terminals() {
    return app.tabs.map((t) => (t.session !== undefined ? app.sessions[t.session] : undefined)).filter((s) => s && s.kind === "terminal") as NonNullable<(typeof app.sessions)[number]>[];
  }

  /** Kommandofönstrets mål. */
  target(): Target {
    if (this.sendMode === "all") return { kind: "all" };
    if (this.sendMode === "some") return { kind: "some", ids: this.sendSome };
    return { kind: "active" };
  }

  async send(text: string, target: Target = this.target(), escaped = false) {
    const n = await app.run(() => termApi.send(target, text, escaped));
    if (n === 0) app.toast("Ingen ansluten session tog emot texten", "info");
    return n ?? 0;
  }

  async pressButton(index: number, target?: Target) {
    return app.run(() => termApi.pressButton(index, target));
  }

  zoom(id: number, delta: number | null, base: number) {
    const cur = this.fontSize[id] ?? base;
    this.fontSize[id] = delta === null ? base : Math.min(32, Math.max(8, cur + delta));
  }

  async runScriptFile(path: string) {
    const id = await app.run(() => termApi.runScriptFile(path));
    if (id !== undefined) this.scripts = await termApi.scripts();
    return id;
  }

  answer(d: ScriptDialog, button: number | null, text: string | null) {
    this.scripts.dialogs = this.scripts.dialogs.filter((x) => x.id !== d.id);
    app.run(() => termApi.replyDialog(d.id, button, text));
  }

  async loadTftp() {
    this.tftp = await termApi.tftp();
  }
}

export const term = new TermState();
