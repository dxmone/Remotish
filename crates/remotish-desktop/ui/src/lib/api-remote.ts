// Anrop för grafiska sessioner (VNC och inbäddad RDP), se src/remote.rs i backenden.

import { invoke, Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** Det som bara grafiska sessioner har. */
export interface RemoteInfo {
  id: number;
  width: number;
  height: number;
  recording: boolean;
  /** När inspelningen startade (RFC 3339). */
  recordingSince: string | null;
  lastRecording: string | null;
  /** RDP kan ansluta om med en ny upplösning. */
  canResize: boolean;
  /** Anslutningen har fast upplösning (följer inte flikens storlek). */
  fixedSize: boolean;
}

export interface RemoteSettings {
  autoRecord: boolean;
  recordDir: string | null;
  /** Dela urklipp (text) med fjärrdatorn åt båda hållen. */
  clipboard: boolean;
}

/** Mätvärden för bildflödet. */
export interface StreamStats {
  messages: number;
  rects: number;
  bytes: number;
  rawRects: number;
  pngRects: number;
  jpegRects: number;
  encodeUs: number;
  maxEncodeUs: number;
  throttled: number;
  acked: number;
  inputs: number;
  clipboardIn: number;
  clipboardOut: number;
  resizes: number;
  resizeReconnects: number;
}

/** Inmatning till fjärrsidan. Tangentnamn: Enter, Tab, Up, F1 … F12, Shift, Ctrl, Alt, Meta m.fl. */
export type RemoteInput =
  | { t: "text"; text: string }
  | { t: "key"; key: string; down: boolean }
  | { t: "move"; x: number; y: number }
  | { t: "button"; button: number; down: boolean }
  | { t: "wheel"; delta: number }
  | { t: "clipboard"; text: string }
  | { t: "ctrlAltDel" }
  /** Fysisk tangent som PC/AT set 1-scancode (RDP). */
  | { t: "scancode"; code: number; ext: boolean; down: boolean };

export const remoteApi = {
  /** Kopplar canvasens bildflöde; `onFrame` får binära bildmeddelanden. */
  attach: (id: number, onFrame: (data: ArrayBuffer) => void) => {
    const ch = new Channel<ArrayBuffer>();
    ch.onmessage = onFrame;
    return invoke<void>("remote_attach", { id, channel: ch });
  },
  detach: (id: number) => invoke<void>("remote_detach", { id }),
  ack: (id: number, seq: number) => invoke<void>("remote_ack", { id, seq }),
  input: (id: number, events: RemoteInput[]) => invoke<void>("remote_input", { id, events }),
  info: (id: number) => invoke<RemoteInfo>("remote_get_info", { id }),
  stats: (id: number) => invoke<StreamStats>("remote_stats", { id }),
  /** Ansluter igen i samma flik; valfritt ny upplösning (RDP) eller nytt lösenord. */
  reconnect: (id: number, opts: { width?: number; height?: number; password?: string } = {}) =>
    invoke<void>("remote_reconnect", { id, width: opts.width ?? null, height: opts.height ?? null, password: opts.password ?? null }),
  /** Startar/stoppar inspelning; returnerar filen när en inspelning stoppats. */
  record: (id: number) => invoke<string | null>("remote_record", { id }),
  screenshot: (id: number) => invoke<string>("remote_screenshot", { id }),
  settings: () => invoke<RemoteSettings>("remote_settings_get"),
  setSettings: (settings: RemoteSettings) => invoke<void>("remote_settings_set", { settings }),
  fullscreen: (on: boolean) => invoke<void>("window_fullscreen", { on }),
  /** Canvasen fick/tappade fokus (urklipp erbjuds sessionen med fokus). */
  focus: (id: number, focused: boolean) => invoke<void>("remote_focus", { id, focused }),
  /** Ny skrivbordsstorlek när fliken ändrar storlek i läget "Anpassa". */
  resize: (id: number, width: number, height: number, scale: number) => invoke<void>("remote_resize", { id, width, height, scale }),
};

export const remoteEvents = {
  info: (f: (i: RemoteInfo) => void): Promise<UnlistenFn> => listen<RemoteInfo>("remote-info", (e) => f(e.payload)),
};
