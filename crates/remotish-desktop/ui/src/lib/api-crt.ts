// Backendanrop för terminalfunktionerna i gränssnittet (crt_ui.rs): kloning, kommandofönster,
// citerad inklistring, Default-session, XML-export/import och utskrift.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ConnectionSettings } from "./api-data";

export type CommandWindowState = { text: string; visible: boolean; sendToAllSessions: boolean; sendCharactersImmediately: boolean };
export type PrintInfo = { printers: string[]; default: string | null; active: string | null; output: string | null };
export type XmlImportResult = { count: number; skipped: string[] };

export const crtApi = {
  clone: (id: number) => invoke<number>("term_clone", { id }),
  commandWindowGet: () => invoke<CommandWindowState>("command_window_get"),
  commandWindowSet: (ui: { visible: boolean; sendToAllSessions: boolean; sendCharactersImmediately: boolean }) => invoke<void>("command_window_set", { ui }),
  pasteQuoted: (id: number, text: string) => invoke<void>("term_paste_quoted", { id, text }),
  defaultSessionGet: () => invoke<ConnectionSettings | null>("default_session_get"),
  defaultSessionSet: (settings: ConnectionSettings | null) => invoke<void>("default_session_set", { settings }),
  defaultSessionFromItem: (id: string) => invoke<void>("default_session_from_item", { id }),
  xmlExport: (ids: string[], path: string) => invoke<number>("securecrt_xml_export", { ids, path }),
  xmlImport: (path: string, folder: string | null) => invoke<XmlImportResult>("securecrt_xml_import", { path, folder }),
  printInfo: () => invoke<PrintInfo>("print_info"),
  print: (id: number, text: string | null, printer: string | null, output: string | null) => invoke<number>("term_print", { id, text, printer, output }),
};

export const crtEvents = {
  /** `crt.CommandWindow` ändrades av ett skript. */
  commandWindow: (f: (s: CommandWindowState) => void): Promise<UnlistenFn> => listen<CommandWindowState>("command-window", (e) => f(e.payload)),
};
