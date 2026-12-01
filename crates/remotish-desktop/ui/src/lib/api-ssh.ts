// SSH-dialoger och -verktyg (backend: ssh_ui.rs): värdnyckel- och keyboard-interactive-
// dialogerna, certifikatdialogen för Telnet/TLS, värdnyckelhanteraren, spårning och sessionsinformation.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface SshPrompt {
  id: number;
  kind: "host-key" | "keyboard-interactive" | "certificate";
  session: string;
  host: string;
  port: number;
  keyType: string;
  fingerprint: string;
  changed: boolean;
  savedFingerprint: string | null;
  user: string;
  name: string;
  instructions: string;
  prompts: { text: string; echo: boolean }[];
  problem: string;
}

export type PromptAnswer = "cancel" | "once" | "save" | "responses";

export interface HostKey {
  host: string;
  port: number;
  keyType: string;
  fingerprint: string;
  key: string;
}

export interface ConnInfo {
  title: string;
  protocol: string;
  remoteAddress: string;
  connected: boolean;
  serverIdent: string | null;
  kex: string | null;
  hostKeyAlgorithm: string | null;
  hostKeyFingerprint: string | null;
  cipher: string | null;
  macClient: string | null;
  macServer: string | null;
  compression: string | null;
  authMethod: string | null;
  tlsVersion: string | null;
  tlsCipher: string | null;
  certificateFingerprint: string | null;
  connectedSeconds: number | null;
  bytesSent: number;
  bytesReceived: number;
  terminalType: string;
  cols: number;
  rows: number;
}

export const sshApi = {
  prompts: () => invoke<SshPrompt[]>("ssh_prompts"),
  reply: (id: number, answer: PromptAnswer, responses: string[] | null = null) => invoke<void>("ssh_prompt_reply", { id, answer, responses }),
  hostKeys: () => invoke<HostKey[]>("host_keys_list"),
  deleteHostKey: (k: HostKey) => invoke<void>("host_key_delete", { host: k.host, port: k.port, keyType: k.keyType }),
  importHostKeys: (path: string, host: string | null, port: number | null) => invoke<{ imported: number; skipped: number }>("host_keys_import", { path, host, port }),
  exportHostKey: (k: HostKey, path: string | null) => invoke<string>("host_key_export", { host: k.host, port: k.port, keyType: k.keyType, path }),
  exportHostKeys: (path: string | null) => invoke<string>("host_keys_export", { path }),
  hostCaGet: () => invoke<string | null>("ssh_host_ca_get"),
  hostCaSet: (path: string | null) => invoke<void>("ssh_host_ca_set", { path }),
  traceGet: () => invoke<boolean>("term_trace_get"),
  traceSet: (on: boolean) => invoke<void>("term_trace_set", { on }),
  connInfo: (id: number) => invoke<ConnInfo>("term_conn_info", { id }),
  onPrompt: (f: (p: SshPrompt) => void): Promise<UnlistenFn> => listen<SshPrompt>("ssh-prompt", (e) => f(e.payload)),
  onPromptClosed: (f: (id: number) => void): Promise<UnlistenFn> => listen<number>("ssh-prompt-closed", (e) => f(e.payload)),
  onTrace: (f: (on: boolean) => void): Promise<UnlistenFn> => listen<boolean>("term-trace", (e) => f(e.payload)),
};
