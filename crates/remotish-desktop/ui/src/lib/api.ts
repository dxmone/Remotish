// Typade anrop till Rust-backenden (Tauri-kommandon) och händelser från den.

import { invoke, Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Protocol =
  | "Rdp" | "Ica" | "Vnc" | "Ssh" | "Telnet" | "Http" | "ExtApp" | "FreeRdp" | "Default" | "VMware"
  | "Explorer" | "OpenSsh" | "Sftp" | "Serial" | "LocalShell" | "Rlogin" | "Raw" | "TelnetTls" | "Ssh1";

export type NodeKind =
  | "settings" | "folder-connections" | "connection" | "session" | "folder-applications" | "application"
  | "folder-credentials" | "credential" | "keyfile" | "folder-favorites" | "favorite" | "folder-link"
  | "folder-layouts" | "layout" | "folder-views" | "view" | "unknown";

export interface TreeNode {
  id: string;
  parentId: string;
  kind: NodeKind;
  text: string;
  description: string | null;
  protocol: Protocol | null;
  host: string | null;
  port: number | null;
  username: string | null;
  shared: boolean;
  /** Privat objekt: syns bara för ägaren. */
  private: boolean;
  /** Vad användaren får göra (behörigheter; allt sant när de är avstängda). */
  rights: ItemRights;
  /** Mappar: sorteras alfabetiskt (BaseItem.Sort); false = egen ordning (Flytta upp/ned). */
  sort?: boolean;
  /** Objektstatus (utcheckad/ansluten av …). */
  itemState?: {
    state: "connected" | "checkout" | "checkoutAndConnected";
    mine: boolean;
    owner: string;
    text: string;
    comment: string;
    start: string;
    /** Statusbild för objektstatusen. */
    image: "connected" | "forbidden" | "checkedOut" | "otherUser" | "custom";
    /** LockStatusSettings.OverrideNavigationImage: statusbilden ersätter nodens bild. */
    overrideImage: boolean;
  };
  /** Menyvalen Checka ut/in när spårning är på. */
  check?: { label: "checkOut" | "checkIn" | "resetCheckOut"; enabled: boolean; resetVisible: boolean };
  /** Synkmappens källa ("Synka nu"): Remotish egna (ad, keepass) eller synkroller. */
  syncSource?: "ad" | "keepass" | "rocket-ad" | "rocket-csv" | "rocket-vmware" | "rocket-hyperv";
  children: TreeNode[];
}

export interface ItemRights {
  read: boolean;
  edit: boolean;
  delete: boolean;
  create: boolean;
  createPrivate: boolean;
  dropTarget: boolean;
  /** Namn och beskrivning i redigeraren (_Edit_, för privata objekt _Private_). */
  properties: boolean;
  /** Övriga inställningar (_Edit_; privata objekt alltid). */
  settings: boolean;
  /** Inloggningskopplingen (_Edit_ + ChangeOfCreds + ChangeOfDefaultCreds; privata alltid). */
  credentials: boolean;
  /** Personliga värden (_EditPer_). */
  editPersonal: boolean;
  /** Personlig inloggningskoppling (_EditPer_ + ChangeOfCreds + ChangeOfPersonalCreds). */
  personalCredentials: boolean;
  /** Användning för alla användare (SetUseForAll). */
  setUseForAll: boolean;
  /** Privat objekt får göras delat (global AllowPrivateToPublic). */
  makePublic: boolean;
  /** Visa sparat lösenord (privat, eller global ShowHidePublicPwd). */
  revealPassword: boolean;
  /** Kopiera sparat lösenord (privat, eller AllowParsingPublicPwd + AllowCopyPublicPwd). */
  copyPassword: boolean;
  /** Snabbmenyns val (ConnectAs, ConnectWithOptions, ConnectWithProtocols, AdministrationMenu, RebootAll). */
  connectAs: boolean;
  connectWithOptions: boolean;
  connectWithProtocols: boolean;
  administration: boolean;
  rebootAll: boolean;
  /** "Anslut med flera alternativ" (ConnectWithMultipleOptions), "Externa program" (ConnectExtApp), "Synka nu" (SyncRun). */
  connectMultipleOptions: boolean;
  connectExtApp: boolean;
  syncRun: boolean;
}

/** Globala rättigheter i miljön (globala säkerhetsobjekt). */
export interface GlobalRights {
  active: boolean;
  admin: boolean;
  idents: Record<string, boolean>;
  quickConnect: boolean;
  moveItems: boolean;
  copyItems: boolean;
  exportImport: boolean;
  recordVideos: boolean;
  /** Någon av miljöns loggar får läsas (bara Rocket-databaser). */
  logs: boolean;
  /** Miljöhanteraren (EnvironmentManagerRead). */
  environmentManager: boolean;
  /** Privata objekt finns i miljön (Rocket-databas). */
  privateItems: boolean;
  /** Redigera flera objekt samtidigt (AllowMultiEdit). */
  multiEdit: boolean;
  /** Skapa portabel version (PortableVersion). */
  portableVersion: boolean;
  /** Växla till offline (OfflineMode). */
  offlineMode: boolean;
  /** Miljön är skrivskyddad (offlineändringar väntar på synk). */
  readOnly: boolean;
  user: string;
}

export interface AppInfo {
  environment: string;
  backend: "local" | "rocket-sql" | "rocket-file";
  status: string;
  version: string;
  user: string;
  computer: string;
  /** Rocket-databasen är öppen offline (skrivskyddad lokal kopia). */
  offline: boolean;
  /** Appen körs som portabel version. */
  portable: boolean;
}

export interface SessionInfo {
  id: number;
  kind: "terminal" | "remote" | "sftp";
  title: string;
  status: string;
  connected: boolean;
  closed: boolean;
  protocol: Protocol;
  connection: string | null;
  fontSize: number;
  /** Sessionen visas i ett eget fönster ("Connect in Separate Window"). */
  window?: string;
}

export interface PasswordRequest {
  requestId: number;
  title: string;
  username: string | null;
  host: string;
  protocol: Protocol;
}

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  tree: () => invoke<TreeNode[]>("tree_get"),
  rightsGlobal: () => invoke<GlobalRights>("rights_global"),
  createFolder: (parent: string, name: string, priv?: boolean) => invoke<string>("item_create_folder", { parent, name, private: priv ?? null }),
  rename: (id: string, name: string) => invoke<void>("item_rename", { id, name }),
  move: (id: string, parent: string) => invoke<void>("item_move", { id, parent }),
  remove: (id: string) => invoke<number>("item_delete", { id }),
  addFavorite: (id: string) => invoke<string>("item_add_favorite", { id }),

  connect: (id: string, protocol?: Protocol) => invoke<PasswordRequest | null>("connect", { id, protocol: protocol ?? null }),
  quickConnect: (text: string) => invoke<PasswordRequest | null>("quick_connect", { text }),
  connectWithPassword: (requestId: number, username: string | null, password: string) =>
    invoke<void>("connect_with_password", { requestId, username, password }),
  cancelPassword: (requestId: number) => invoke<void>("cancel_password", { requestId }),

  sessions: () => invoke<SessionInfo[]>("sessions_list"),
  termAttach: (id: number, onData: (data: Uint8Array) => void) => {
    const ch = new Channel<ArrayBuffer>();
    ch.onmessage = (msg) => onData(new Uint8Array(msg));
    return invoke<void>("term_attach", { id, channel: ch });
  },
  termInput: (id: number, data: string) => invoke<void>("term_input", { id, data }),
  termResize: (id: number, cols: number, rows: number) => invoke<void>("term_resize", { id, cols, rows }),
  closeSession: (id: number) => invoke<void>("session_close", { id }),
};

export const events = {
  status: (f: (s: string) => void): Promise<UnlistenFn> => listen<string>("status", (e) => f(e.payload)),
  treeChanged: (f: () => void): Promise<UnlistenFn> => listen("tree-changed", () => f()),
  session: (f: (s: SessionInfo) => void): Promise<UnlistenFn> => listen<SessionInfo>("session", (e) => f(e.payload)),
  /** Backenden behöver ett lösenord (t.ex. när ett skript ansluter till en sparad anslutning). */
  passwordRequest: (f: (r: PasswordRequest) => void): Promise<UnlistenFn> => listen<PasswordRequest>("password-request", (e) => f(e.payload)),
  /** En session stängdes av backenden (t.ex. när dess egna fönster stängdes). */
  sessionClosed: (f: (id: number) => void): Promise<UnlistenFn> => listen<number>("session-closed", (e) => f(e.payload)),
};

/** Felmeddelande från ett avvisat kommando. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}
