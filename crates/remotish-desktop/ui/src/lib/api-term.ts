// Typade anrop för terminaltillägg, filöverföring och skript (backend: term_commands.rs).

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { SessionInfo } from "./api";

export type Target = { kind: "active" } | { kind: "all" } | { kind: "some"; ids: number[] } | { kind: "one"; id: number };

export interface CommandButton {
  label: string;
  text: string;
  toAll: boolean;
  color?: string | null;
}

export interface KeyBinding {
  combo: string;
  data: string;
}

export interface TermInfo {
  id: number;
  keymap: KeyBinding[];
  logPath: string | null;
  host: string;
  canReconnect: boolean;
  // Utseende och nyckelordsmarkering (term_options.rs)
  colorScheme: string | null;
  fontFamily: string | null;
  cursorStyle: string | null;
  cursorBlink: boolean | null;
  scrollback: number;
  keywords: { text: string; regex: boolean; color: string | null }[];
  keywordsMatchCase: boolean;
  locked: boolean;
  caption: string | null;
  statusText: string | null;
  recording: boolean;
  encoding: string;
  /** Emuleringen (emulation.rs): "xterm", "vt220", "scoansi", "wy50", "tvi925", "tn3270" … */
  emulation?: string;
  /** "Audio bell" och "Visual bell". */
  bellAudible?: boolean;
  bellVisual?: boolean;
  /** Helhetstester i bakgrunden: klockan räknas men låter inte. */
  bellQuiet?: boolean;
}

/** Globala terminalinställningar (term_options.rs). */
export interface TerminalPrefs {
  copyOnSelect: boolean;
  pasteOnRightClick: boolean;
  pasteLineDelayMs: number;
  pasteCharDelayMs: number;
  multilinePasteConfirm: number | null;
  /** "Klistra in som citat" (Quotation character(s)); null = ". */
  quoteChars?: string | null;
  /** Texten mellan citattecknen (Insert pasted text between); null = på. */
  quoteBetween?: boolean | null;
}

export interface XferState {
  active: boolean;
  label: string;
  message: string;
  filesDone: number;
  last: string | null;
  saved: string[];
}

export interface ZmodemProgress {
  id: number;
  state: "idle" | "receiving" | "sending" | "picking";
  file: string;
  bytes: number;
  total: number | null;
  filesDone: number;
  message: string;
  folder: string;
  saved: string[];
}

export interface SftpEntry {
  name: string;
  isDir: boolean;
  size: number;
  modified: number | null;
}

export interface SftpTransfer {
  id: number;
  upload: boolean;
  name: string;
  bytes: number;
  total: number | null;
  done: boolean;
  error: string | null;
}

export interface SftpView {
  id: number;
  path: string;
  entries: SftpEntry[];
  status: string;
  busy: boolean;
  connected: boolean;
  transfers: SftpTransfer[];
  /** "SFTP", "FTP" eller "FTPS". */
  protocol: string;
}

/** En mapp på den här datorn (den lokala panelen i filöverföringen). */
export interface LocalListing {
  path: string;
  parent: string | null;
  entries: SftpEntry[];
  roots: string[];
}

export interface FtpRequest {
  /** "ftp", "ftps" (explicit TLS) eller "ftps-implicit". */
  protocol: "ftp" | "ftps" | "ftps-implicit";
  host: string;
  port: number | null;
  username: string;
  password: string;
  acceptInvalidCert: boolean;
  path?: string | null;
}

export interface TftpSettings {
  root: string;
  port: number;
  allowWrite: boolean;
  singlePort: boolean;
}

export interface LogLine {
  time: string;
  text: string;
  tone: "info" | "success" | "error";
  script?: string;
}

export interface TftpView {
  settings: TftpSettings;
  running: string | null;
  log: LogLine[];
  transfers: number;
}

export interface DialogButton {
  label: string;
  value: number;
}

export interface ScriptDialog {
  id: number;
  script: string;
  kind: "message" | "prompt";
  title: string;
  message: string;
  buttons: DialogButton[];
  icon: "none" | "error" | "question" | "warning" | "info";
  defaultValue: string;
  password: boolean;
}

export interface RunningScript {
  id: number;
  name: string;
  language: "python" | "vbscript" | "jscript" | "rhai";
  started: string;
}

export interface ScriptsView {
  running: RunningScript[];
  log: LogLine[];
  dialogs: ScriptDialog[];
  recent: string[];
  vbscript: boolean;
  jscript: boolean;
}

export type PickMode = "open" | "open-many" | "save" | "folder";

export const termApi = {
  start: (title: string, settings: Record<string, unknown>, password?: string) =>
    invoke<number | null>("term_start", { title, settings, password: password ?? null }),
  info: (id: number) => invoke<TermInfo | null>("term_info", { id }),
  reconnect: (id: number) => invoke<number>("term_reconnect", { id }),
  disconnect: (id: number) => invoke<void>("term_disconnect", { id }),
  focus: (id: number | null) => invoke<void>("term_focus", { id }),
  send: (target: Target, text: string, escaped = false) => invoke<number>("term_send", { target, text, escaped }),
  logStart: (id: number, path: string, timestamps: boolean) => invoke<string | null>("term_log_start", { id, path, timestamps }),
  logStop: (id: number) => invoke<void>("term_log_stop", { id }),
  logDefault: (id: number) => invoke<string>("term_log_default", { id }),
  setKeymap: (id: number, keymap: [string, string][]) => invoke<void>("term_set_keymap", { id, keymap }),
  /** Funktions-, redigerings- och numeriska tangenter i en emulering som inte är xterm; svarar med
   *  en lokal åtgärd (t.ex. "scrollPageUp") eller null. */
  key: (id: number, key: string, mods: { shift: boolean; ctrl: boolean; alt: boolean }) =>
    invoke<string | null>("term_key", { id, key, ...mods }),
  keymapImport: (path: string) => invoke<{ keymap: [string, string][]; skipped: number }>("keymap_import", { path }),

  buttons: () => invoke<CommandButton[]>("buttons_get"),
  saveButtons: (buttons: CommandButton[]) => invoke<void>("buttons_save", { buttons }),
  pressButton: (index: number, target?: Target) => invoke<number>("buttons_press", { index, target: target ?? null }),

  zmodem: (id: number) => invoke<ZmodemProgress>("zmodem_state", { id }),
  zmodemSend: (id: number, paths: string[]) => invoke<void>("zmodem_send_files", { id, paths }),
  zmodemCancel: (id: number) => invoke<void>("zmodem_cancel", { id }),

  sftp: (id: number) => invoke<SftpView>("sftp_view", { id }),
  sftpNavigate: (id: number, path: string) => invoke<void>("sftp_navigate", { id, path }),
  ftpConnect: (request: FtpRequest) => invoke<number>("ftp_connect", { request }),
  localList: (path: string | null) => invoke<LocalListing>("local_list", { path }),
  localMkdir: (dir: string, name: string) => invoke<string>("local_mkdir", { dir, name }),
  sftpUp: (id: number) => invoke<void>("sftp_up", { id }),
  sftpMkdir: (id: number, name: string) => invoke<void>("sftp_mkdir", { id, name }),
  sftpRename: (id: number, from: string, to: string) => invoke<void>("sftp_rename", { id, from, to }),
  sftpDelete: (id: number, names: string[]) => invoke<void>("sftp_delete", { id, names }),
  sftpUpload: (id: number, paths: string[]) => invoke<void>("sftp_upload", { id, paths }),
  sftpUploadData: (id: number, name: string, data: Uint8Array) =>
    invoke<void>("sftp_upload_data", data, { headers: { "x-sftp-id": String(id), "x-file-name": encodeURIComponent(name) } }),
  sftpDownload: (id: number, names: string[], dir?: string) => invoke<void>("sftp_download", { id, names, dir: dir ?? null }),

  tftp: () => invoke<TftpView>("tftp_view"),
  tftpStart: (settings: TftpSettings) => invoke<TftpView>("tftp_start", { settings }),
  tftpStop: () => invoke<TftpView>("tftp_stop"),
  tftpClearLog: () => invoke<TftpView>("tftp_clear_log"),

  scripts: () => invoke<ScriptsView>("scripts_view"),
  runScriptFile: (path: string, args?: string[]) => invoke<number>("script_run_file", { path, args: args ?? null }),
  runScriptSource: (name: string, source: string, language: string) => invoke<number>("script_run_source", { name, source, language }),
  stopScript: (id?: number) => invoke<void>("script_stop", { id: id ?? null }),
  replyDialog: (id: number, button: number | null, text: string | null) => invoke<void>("script_dialog_reply", { id, button, text }),
  clearScriptLog: () => invoke<void>("script_clear_log"),

  /** Windows egen fil-/mappväljare (envs.rs). */
  pick: (mode: PickMode, title: string, filters: [string, string[]][] = [], fileName?: string) =>
    invoke<string[]>("pick_path", { options: { mode, title, filters, fileName: fileName ?? null } }),
  reveal: (path: string) => invoke<void>("reveal_path", { path }),
  downloadDir: () => invoke<{ downloadDir: string }>("settings_info").then((s) => s.downloadDir),

  // Terminalalternativ och filöverföring (term_options.rs, xfer.rs)
  prefs: () => invoke<TerminalPrefs>("term_prefs_get"),
  setPrefs: (prefs: TerminalPrefs) => invoke<void>("term_prefs_set", { prefs }),
  lock: (id: number, password: string, all = false) => invoke<void>("term_lock", { id, password, all }),
  unlock: (id: number, password: string) => invoke<void>("term_unlock", { id, password }),
  paste: (id: number, text: string) => invoke<void>("term_paste", { id, text }),
  clipboardSet: (text: string) => invoke<void>("term_clipboard_set", { text }),
  clipboardGet: () => invoke<string>("term_clipboard_get"),
  recordStart: (id: number) => invoke<void>("script_record_start", { id }),
  recordStop: (id: number, path: string | null) => invoke<string>("script_record_stop", { id, path }),
  xferSend: (id: number, protocol: string, paths: string[]) => invoke<void>("xfer_send", { id, protocol, paths }),
  xferReceive: (id: number, protocol: string, target: string | null) => invoke<void>("xfer_receive", { id, protocol, target }),
  xferState: (id: number) => invoke<XferState>("xfer_state", { id }),
  xferCancel: (id: number) => invoke<void>("xfer_cancel", { id }),
};

export const termEvents = {
  termInfo: (f: (i: TermInfo) => void): Promise<UnlistenFn> => listen<TermInfo>("term-info", (e) => f(e.payload)),
  replaced: (f: (r: { old: number; info: SessionInfo }) => void): Promise<UnlistenFn> => listen("session-replaced", (e) => f(e.payload as { old: number; info: SessionInfo })),
  buttons: (f: (b: CommandButton[]) => void): Promise<UnlistenFn> => listen<CommandButton[]>("buttons", (e) => f(e.payload)),
  zmodem: (f: (z: ZmodemProgress) => void): Promise<UnlistenFn> => listen<ZmodemProgress>("zmodem", (e) => f(e.payload)),
  sftp: (f: (v: SftpView) => void): Promise<UnlistenFn> => listen<SftpView>("sftp", (e) => f(e.payload)),
  tftp: (f: (v: TftpView) => void): Promise<UnlistenFn> => listen<TftpView>("tftp", (e) => f(e.payload)),
  scripts: (f: (v: ScriptsView) => void): Promise<UnlistenFn> => listen<ScriptsView>("scripts", (e) => f(e.payload)),
  scriptLog: (f: (l: LogLine) => void): Promise<UnlistenFn> => listen<LogLine>("script-log", (e) => f(e.payload)),
  dialog: (f: (d: ScriptDialog) => void): Promise<UnlistenFn> => listen<ScriptDialog>("script-dialog", (e) => f(e.payload)),
  dialogClosed: (f: (id: number) => void): Promise<UnlistenFn> => listen<number>("script-dialog-closed", (e) => f(e.payload)),
  activate: (f: (id: number) => void): Promise<UnlistenFn> => listen<number>("activate-session", (e) => f(e.payload)),
  clipboard: (f: (text: string) => void): Promise<UnlistenFn> => listen<string>("clipboard", (e) => f(e.payload)),
  prefs: (f: (p: TerminalPrefs) => void): Promise<UnlistenFn> => listen<TerminalPrefs>("term-prefs", (e) => f(e.payload)),
};

/** Läsbar storlek (som backendens human_size). */
export function humanSize(n: number): string {
  if (n >= 1 << 30) return `${(n / (1 << 30)).toFixed(1)} GB`;
  if (n >= 1 << 20) return `${(n / (1 << 20)).toFixed(1)} MB`;
  if (n >= 1 << 10) return `${(n / 1024).toFixed(1)} kB`;
  return `${n} B`;
}
