// Typade anrop för miljöer, import, redigering, synk och inställningar (se src/envs.rs,
// src/editor.rs, src/extapps.rs, src/sync.rs och src/prefs.rs i backenden).

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ItemRights, NodeKind, Protocol } from "./api";

// ---------- miljöer ----------

/** Vad starten ska göra med senast använda miljö (src/last_env.rs). */
export type RestoreOutcome =
  | { kind: "none" }
  | { kind: "opened"; environment: string }
  | { kind: "sql"; form: SqlForm; remember: boolean; error: string | null }
  | { kind: "rocketFile"; path: string; error: string | null };

export interface SqlForm {
  server: string;
  instance: string;
  port: string;
  database: string;
  /** SqlAuthTypes: 0 = Windows, 1 = SQL-inloggning … */
  auth: number;
  username: string;
  password: string;
  token: string;
  trustCert: boolean;
}

export interface RocketEnv {
  name: string;
  kind: "file" | "database" | "http";
  protection: string;
  path: string | null;
  sql: SqlForm | null;
  protected: boolean;
}

export interface RocketEnvList {
  path: string;
  exists: boolean;
  environments: RocketEnv[];
}

export type PickMode = "open" | "open-many" | "save" | "folder";
export interface PickOptions {
  title?: string;
  filters?: [string, string[]][];
  mode?: PickMode;
  directory?: string;
  fileName?: string;
}

// ---------- objekt ----------

export type Parity = "None" | "Odd" | "Even" | "Mark" | "Space";
export type FlowControl = "None" | "Software" | "Hardware";
export type PortForward =
  | { Local: { bind_port: number; host: string; port: number } }
  | { Remote: { bind_port: number; host: string; port: number } }
  | { Dynamic: { bind_port: number } };

/** Remotish ConnectionSettings som backenden serialiserar dem (snake_case). */
export interface ConnectionSettings {
  protocol: Protocol;
  host: string;
  port: number | null;
  username: string | null;
  domain: string | null;
  credential_id: string | null;
  /** Windows-inloggning för RDP (CredAssignment.SSO). */
  sso: boolean;
  identity_file: string | null;
  jump_host: string | null;
  port_forwards: PortForward[];
  terminal: {
    emulation: string;
    cols: number;
    rows: number;
    scrollback: number;
    log_file: string | null;
    log_timestamps: boolean;
    font_size: number;
    keymap: [string, string][];
  } & SecureCrtTerminal;
  serial: { port: string; baud_rate: number; data_bits: number; parity: Parity; stop_bits: number; flow_control: FlowControl };
  shell_path: string | null;
  shell_args: string[];
  rdp: {
    width: number | null;
    height: number | null;
    fullscreen: boolean;
    multimon: boolean;
    admin_console: boolean;
    redirect_clipboard: boolean;
    redirect_drives: boolean;
    redirect_printers: boolean;
    external_client: boolean;
    gateway: string | null;
    color_depth: number | null;
  };
  /** SSH_Connection/OpenSSH_Connection/SFTP_Connection-fält. */
  ssh: {
    compression: boolean;
    remote_command: string | null;
    pseudo_terminal: boolean;
    putty_session: string | null;
    key_file_id: string | null;
    additional_args: string | null;
    default_username: string | null;
    initial_path: string | null;
  } & SecureCrtSsh;
  url: string | null;
  /** ConnectionProperties.IpAddress / MacAddress / Custom1–3 (%IpAddress%, %MacAddress%, %Custom1–3%). */
  ip_address: string | null;
  mac_address: string | null;
  custom1: string | null;
  custom2: string | null;
  custom3: string | null;
  pre_start_app: string | null;
  post_start_app: string | null;
  logon_actions: [string, string][];
  /** Brandvägg: proxy för anslutningen. */
  proxy?: ProxySettings | null;
  /** Telnet/TLS: certifikatkontroll (null = standard, "manual", "disabled"). */
  tls_validation?: string | null;
  /** Telnet "Will LFLOW" (null = på). */
  telnet_lflow?: boolean | null;
  /** Telnet "Enable NTLM authentication" (MS-TNAP; null = på). */
  telnet_ntlm?: boolean | null;
  /** Inloggningsåtgärder utöver Expect/Send (remotish_core::settings::LogonOptions). */
  logon?: LogonOptions;
}

export interface LogonOptions {
  initial_cr?: boolean;
  /** "Hide" per rad i logon_actions. */
  hide?: boolean[];
  script?: string | null;
  script_args?: string | null;
}

/** Terminalalternativ (remotish_core::settings::TerminalSettings, valfria i äldre data). */
export interface SecureCrtTerminal {
  color_scheme?: string | null;
  font_family?: string | null;
  cursor_style?: string | null;
  cursor_blink?: boolean | null;
  encoding?: string | null;
  answerback?: string | null;
  backspace_sends_bs?: boolean;
  new_line_mode?: boolean;
  local_echo?: boolean;
  line_wrap?: boolean;
  keywords?: { text: string; regex: boolean; color: string | null }[];
  keywords_match_case?: boolean;
  log_overwrite?: boolean;
  log_raw?: boolean;
  log_new_at_midnight?: boolean;
  log_on_connect?: string | null;
  log_on_disconnect?: string | null;
  log_each_line?: string | null;
  log_only_custom?: boolean;
  auto_reconnect?: boolean;
  reconnect_interval?: number;
  anti_idle?: string | null;
  anti_idle_interval?: number;
  close_on_disconnect?: boolean;
  clear_on_disconnect?: boolean;
  /** "Audio bell" (på som standard) och "Visual bell". */
  bell_audible?: boolean;
  bell_visual?: boolean;
  /** "Display tab as" och "Strip 8th bit". */
  tab_display?: string | null;
  strip_8th_bit?: boolean;
  /** Emulation/Modes "Mode switching". */
  mode_switch?: { columns_132: boolean; cursor_keys: boolean; keypad: boolean; line_wrap: boolean; alt_screen: boolean };
}

/** SSH2-alternativ (remotish_core::settings::SshSettings). */
export interface SecureCrtSsh {
  x11_forwarding?: boolean;
  x11_display?: string | null;
  agent_auth?: boolean;
  agent_forwarding?: boolean;
  ciphers?: string[];
  macs?: string[];
  kex?: string[];
  host_key_algorithms?: string[];
  forward_bind_address?: string | null;
  no_shell?: boolean;
  keepalive_interval?: number;
  /** "Port Forward Filter" och "Reverse Forward Filter" (allow|deny,adress[/mask],port …). */
  forward_filter?: string | null;
  reverse_forward_filter?: string | null;
  /** Program som startas när en lokal forward lyssnar ("Application"). */
  forward_applications?: { port: number; application: string; arguments: string | null }[];
  /** PKCS #11-leverantörens DLL ("PKCS #11 provider DLL"). */
  pkcs11_provider?: string | null;
  /** Windows personliga certifikatarkiv (CAPI) och val av en enda nyckel/ett certifikat. */
  capi_store?: boolean;
  key_selector?: string | null;
  /** X.509-inloggning ("Use certificate as raw SSH2 key" urkryssat). */
  x509?: boolean;
  /** CA (PEM) för serverns X.509-värdcertifikat. */
  host_ca_file?: string | null;
  /** GSSAPI/Kerberos (gssapi-with-mic): metod (null = auto, "sspi", "builtin"), delegering (null = ingen,
   * "limited", "full"), SPN (null = host@$(HOST)), principal för uttryckliga uppgifter och KDC-adress. */
  gssapi?: boolean;
  gssapi_method?: string | null;
  gssapi_delegation?: string | null;
  gssapi_spn?: string | null;
  gssapi_principal?: string | null;
  gssapi_kdc?: string | null;
  /** Kerberos-nyckelutbyte (gss-*-toWM5Slw5Ew8Mqkay+al2g==) och inloggningen gssapi-keyex. */
  gssapi_keyex?: boolean;
}

export interface ProxySettings {
  kind: string;
  host: string;
  port: number;
  username: string | null;
  protected_password: string | null;
}

/** ExtAppSettings (PascalCase som i miljöns block). */
export interface ExtAppSettings {
  Filename: string;
  WorkingDir: string;
  Arguments: string;
  StdIn: string;
  WaitForExit: boolean;
  TryToIntegrate: boolean;
  StartAsShellProcess: boolean;
  MaxWaitTimeExit: number;
  MinWaitTimeIntegrate: number;
  MaxWaitTimeIntegrate: number;
  Title: string;
}

export interface ItemDetails {
  id: string;
  parentId: string;
  kind: NodeKind;
  name: string;
  description: string;
  externalId: string;
  path: string;
  connection: ConnectionSettings | null;
  credential: { username: string; domain: string | null; hasPassword: boolean; alwaysPrompt: boolean; custom: [string, string, string] } | null;
  /** Nyckelfil (KeyFileProperties); lösenfrasen skickas inte hit. */
  keyFile: { filename: string; username: string; privateKey: string; publicKey: string; hasPassphrase: boolean } | null;
  application: ExtAppSettings | null;
  private: boolean;
  rights: ItemRights;
  /** Behörigheterna är aktiverade i miljön. */
  restricted: boolean;
  /** Anslutningsmapp: `connection` är mappens standardvärden som anslutningar under den kan ärva. */
  folder: boolean;
  /** Var varje del av inställningarna kommer ifrån (standard, ärvd, personlig). */
  usage: SectionUsage[];
  /** Personliga värden finns (Rocket-databas där du har ett användar-id). */
  personalAvailable: boolean;
}

/** En del av anslutningsinställningarna och egenskapsblocket vars användning den följer. */
export type Section = "connection" | "credentials" | "protocol" | "apps";

export interface SectionUsage {
  section: Section;
  label: string;
  role: string;
  /** Effektiv användning: 0 standard, 1 ärvd, 2 personlig; null = ingen rad (blockets standard). */
  usage: number | null;
  sharedUsage: number | null;
  personalUsage: number | null;
  /** PropertiesAllowedUsageTypes: 0 standard, 1 +ärvd, 2 +ärvd+personlig, 3 +personlig, 4 personlig. */
  allowed: number;
  personal: boolean;
  inheritedFrom: string | null;
  defaults: boolean;
  fromName: string | null;
  parentName: string | null;
}

export interface UsageChoice {
  section: Section;
  usage: number;
  forAll?: number | null;
}

/** Rättigheter för ett nytt objekt i en mapp (NewItemClick/LoadData/SetValues). */
export interface NewItemOptions {
  privateAvailable: boolean;
  restricted: boolean;
  rights: { allowed: boolean; privateDefault: boolean; privateChoosable: boolean; credentials: boolean };
}

export interface LogKind {
  logType: number;
  label: string;
  ident: string;
  allowed: boolean;
}

export interface LogEntry {
  id: string;
  logType: number;
  timestamp: string;
  username: string;
  itemName: string;
  itemId: string;
  computer: string;
  details: string;
}

export type SaveRequest =
  | { kind: "connection"; id: string | null; parent: string | null; name: string; description: string; externalId: string | null; settings: ConnectionSettings; private?: boolean | null; usage?: UsageChoice[] }
  | { kind: "folder"; id: string; name: string; description: string; settings: ConnectionSettings; usage?: UsageChoice[] }
  | {
      kind: "credential";
      id: string | null;
      parent: string | null;
      name: string;
      description: string;
      username: string;
      domain: string | null;
      alwaysPrompt: boolean;
      password: string | null;
      clearPassword: boolean;
      /** Egna fält Custom1–3 (%CustomCred1–3%); utelämnat = oförändrade. */
      custom?: string[];
      private?: boolean | null;
    }
  | { kind: "application"; id: string | null; parent: string | null; name: string; description: string; settings: ExtAppSettings; private?: boolean | null }
  | {
      kind: "keyfile";
      id: string | null;
      parent: string | null;
      name: string;
      description: string;
      filename: string;
      username: string;
      privateKey: string;
      publicKey: string;
      passphrase: string | null;
      clearPassphrase: boolean;
      private?: boolean | null;
    };

export interface Choice {
  id: string;
  name: string;
  path: string;
}

export interface EditorOptions {
  protocols: { value: Protocol; label: string; defaultPort: number | null }[];
  credentials: Choice[];
  /** Nyckelfiler (KeyFile). */
  keyFiles: Choice[];
  jumpHosts: Choice[];
  applications: Choice[];
  serialPorts: string[];
  defaultShell: string;
  variables: string[];
}

export interface ItemInfo {
  id: string;
  kind: NodeKind;
  path: string;
  shared: boolean;
  private: boolean;
  externalId: string | null;
  children: number;
  favorite: boolean;
  security: {
    direct: { group: string; idents: string[] }[];
    me: string;
    effective: "admin" | "unrestricted" | "granted";
    idents: string[];
    inheritedFrom: string | null;
  } | null;
  blocks: { role: string; label: string; size: number; personal: boolean }[];
}

// ---------- synk och inställningar ----------

export interface AdForm {
  url: string;
  user: string;
  password: string;
  baseDn: string;
  includeDisabled: boolean;
  noTlsVerify: boolean;
  ouSubfolders: boolean;
  folder: string;
  protocol: Protocol;
}

export interface KeePassForm {
  path: string;
  password: string;
  keyfile: string;
  folder: string;
}

export interface SyncOutcome {
  /** AD-synken behöver lösenordet för inloggningsuppgiften (namnet); inget har synkats. */
  passwordFor: string | null;
  folder: string;
  found: number;
  added: number;
  updated: number;
  removed: number;
  /** CSV: rader som hoppades över (fel antal fält). */
  skipped: number[];
}

/** Synkinställningar på en mapp (blocken Sync_Folder_ActiveDirectory/_Csv, VMware_Folder_Sync, HyperV_Folder_Sync). */
export type RocketSync =
  | { kind: "csv"; sourceFile: string; deleteOption: DeleteOption; delimiter: string; importOnly: boolean; messageImport: boolean; lastSync: string }
  | {
      kind: "ad";
      syncType: number;
      ou: string;
      excludeOu: string;
      credentialsId: string | null;
      deleteOption: DeleteOption;
      includeStructure: boolean;
      importOnly: boolean;
      syncDeactivatedObjects: boolean;
      flatSync: boolean;
      noDescription: boolean;
      noDestination: boolean;
      singleOu: boolean;
      syncOnlyOsType: number;
      ignoreDestination: boolean;
      protocol: string;
      useSsl: boolean;
      lastSync: string;
      nameMapping: number;
      createRootNode: boolean;
      custom: [string, string, string];
    }
  | { kind: "vmware"; host: string; credId: string | null; syncType: number; deleteOption: DeleteOption; flatSync: boolean; lastSync: string }
  | { kind: "hyperV"; host: string; credId: string | null; deleteOption: DeleteOption; ignoreDestination: boolean; flatSync: boolean; lastSync: string };
export type DeleteOption = "delete" | "showIcon" | "nothing";
export interface RocketSyncInfo {
  sync: RocketSync;
  credentialName: string | null;
  requires: string | null;
}
export type RocketSyncForm =
  | { kind: "csv"; sourceFile: string; delimiter: string; deleteOption: number; importOnly: boolean; messageImport: boolean }
  | {
      kind: "ad";
      syncType: number;
      ou: string;
      excludeOu: string;
      credentialsId: string | null;
      useSsl: boolean;
      protocol: string;
      includeStructure: boolean;
      syncDeactivatedObjects: boolean;
      deleteOption: number;
      syncOnlyOsType: number;
      nameMapping: number;
      flatSync: boolean;
      noDescription: boolean;
      noDestination: boolean;
      createRootNode: boolean;
      ignoreDestination: boolean;
      custom: [string, string, string];
    }
  | { kind: "vmware"; host: string; credId: string | null; syncType: number; deleteOption: number; flatSync: boolean }
  | { kind: "hyperV"; host: string; credId: string | null; deleteOption: number; ignoreDestination: boolean; flatSync: boolean };
/** En roll på ett objekt (ItemRoles). */
export interface RoleView {
  id: string;
  name: string;
  rocketName: string;
  /** "ad", "csv", "vmware", "hyperV" eller tomt för roller Remotish inte känner till. */
  kind: string;
}

export interface SettingsInfo {
  version: string;
  dataDir: string;
  environment: string;
  backend: "local" | "rocket-sql" | "rocket-file";
  environmentPath: string | null;
  knownHosts: string;
  knownHostsEntries: number;
  downloadDir: string;
  downloadDirCustom: string | null;
  downloadDirFromEnv: boolean;
  rocketEnvironments: string | null;
}

// ---------- flera objekt, portabel version och offline ----------

export type MultiEditKind = "connection" | "credential" | "application" | "folder";

export interface MultiEditInfo {
  kind: MultiEditKind;
  count: number;
  /** Fältnamn (MultiEdit-taggar) som går att ändra för sorten. */
  tags: string[];
  /** Värden som är lika i alla markerade objekt. */
  common: Record<string, unknown>;
  names: string[];
}

export interface MultiEditOutcome {
  updated: number;
  skipped: string[];
}

export type PortableEnvironment =
  | { kind: "local"; file: string }
  | { kind: "rocketFile"; file: string; protection: string }
  | { kind: "sql"; form: SqlForm };

export interface PortableInfo {
  portable: boolean;
  root: string | null;
  dataDir: string;
  environment: PortableEnvironment | null;
  current: "local" | "rocket-file" | "sql";
  recommended: boolean;
  advice: string;
}

export interface PortableOutcome {
  destination: string;
  executable: string | null;
  files: string[];
  environment: "local" | "rocket-file" | "sql";
}

export interface OfflineInfo {
  name: string;
  savedAt: string;
  objects: number;
  allowed: boolean;
  /** Ändringar gjorda offline som väntar på synk. */
  pending: number;
}

/** Användningsåtgärder i Multi-Edit. */
export interface MultiUsage {
  removeDefault: Section[];
  removePersonal: Section[];
  setUsage: [Section, number][];
  useForAll: [Section, number][];
}

export interface SyncEntry {
  index: number;
  timestamp: string;
  action: string;
  destination: string;
  details: string;
  status: "ok" | "changed" | "deleted";
}

/** NetworkSettings: WOLMethod (Standard = multicast port 9, Subnet = målets adress) och WOLPort. */
export interface WolSettings {
  method: "Standard" | "Subnet";
  port: number;
  /** Läst ur miljöns NetworkSettings i stället för Remotish inställningar. */
  fromEnvironment?: boolean;
}

export const dataApi = {
  multiEditInfo: (ids: string[]) => invoke<MultiEditInfo>("items_multi_edit_info", { ids }),
  multiEdit: (ids: string[], fields: Record<string, unknown>, usage?: MultiUsage) => invoke<MultiEditOutcome>("items_multi_edit", { ids, fields, usage: usage ?? null }),
  descendants: (ids: string[], filter: string) => invoke<string[]>("items_descendants", { ids, filter }),
  deleteMany: (ids: string[]) => invoke<number>("items_delete", { ids }),
  moveMany: (ids: string[], parent: string) => invoke<number>("items_move", { ids, parent }),
  favoritesMany: (ids: string[]) => invoke<number>("items_add_favorites", { ids }),
  connectMany: (ids: string[]) => invoke<import("./api").PasswordRequest[]>("items_connect", { ids }),
  portableInfo: () => invoke<PortableInfo>("portable_info"),
  portableCreate: (destination: string, copyProgram: boolean) => invoke<PortableOutcome>("portable_create", { request: { destination, copyProgram } }),
  offlineInfo: (form: SqlForm) => invoke<OfflineInfo | null>("env_offline_info", { form }),
  openSqlOffline: (form: SqlForm) => invoke<number>("env_open_sql_offline", { form }),
  switchOffline: () => invoke<void>("env_switch_offline"),
  reconnect: () => invoke<boolean>("env_reconnect"),
  syncGet: () => invoke<{ environment: string; entries: SyncEntry[] } | null>("offline_sync_get"),
  syncApply: (selected: number[]) => invoke<{ applied: number; skipped: number }>("offline_sync_apply", { selected }),
  syncDiscard: () => invoke<number>("offline_sync_discard"),

  openLocal: (path: string, create: boolean) => invoke<void>("env_open_local", { path, create }),
  openDefault: () => invoke<void>("env_open_default"),
  openRocketFile: (path: string, password: string, remember = false) => invoke<void>("env_open_rocket_file", { path, password, remember }),
  openSql: (form: SqlForm, remember = false) => invoke<number>("env_open_sql", { form, remember }),
  /** Öppnar senast använda databas/Rocket-filmiljö igen vid start (se src/last_env.rs). */
  restore: () => invoke<RestoreOutcome>("env_restore"),
  lastSql: () => invoke<{ form: SqlForm; remember: boolean } | null>("env_last_sql"),
  lastRocketFile: () => invoke<{ path: string; password: string; remember: boolean } | null>("env_last_rocket_file"),
  sqlAuthTypes: () => invoke<{ code: number; label: string }[]>("env_sql_auth_types"),
  rocketEnvironments: (path?: string) => invoke<RocketEnvList>("env_rocket_list", { path: path ?? null }),

  importDefaults: () => invoke<{ securecrtDir: string | null }>("import_defaults"),
  importSecureCrt: (dir: string, folder?: string) => invoke<number>("import_securecrt", { dir, folder: folder ?? null }),
  importRdp: (files: string[], folder?: string) => invoke<number>("import_rdp", { files, folder: folder ?? null }),
  pick: (options: PickOptions) => invoke<string[]>("pick_path", { options: { mode: "open", filters: [], ...options } }),

  itemGet: (id: string) => invoke<ItemDetails>("item_get", { id }),
  usagePreview: (id: string, usage: UsageChoice[]) => invoke<{ connection: ConnectionSettings | null; usage: SectionUsage[] }>("item_usage_preview", { id, usage }),
  itemSave: (request: SaveRequest) => invoke<string>("item_save", { request }),
  newItemOptions: (parent: string, kind: "connection" | "credential" | "application" | "keyfile" | "folder") => invoke<NewItemOptions>("item_new_options", { parent, kind }),
  makePublic: (id: string) => invoke<number>("item_make_public", { id }),
  revealPassword: (id: string) => invoke<string>("credential_reveal_password", { id }),
  copyPassword: (id: string) => invoke<void>("credential_copy_password", { id }),
  /** "Kopiera mål/IP-adress/användarnamn": texten läggs i Windows urklipp och returneras. */
  copyField: (id: string, field: "destination" | "ip" | "username") => invoke<string>("item_copy_field", { id, field }),
  /** "Anslut med alternativ": IP-adress, port, konsol och visning (0 helskärm, 1 fönster, 2 flik). */
  connectWithOptions: (id: string, useIp: boolean, port: number | null, console = false, place: number | null = null, withoutPlugin = false) =>
    invoke<import("./api").PasswordRequest | null>("connect_with_options", { id, useIp, port, console, place, withoutPlugin }),
  /** "Connect with multiple options" (dialogen ConnectMultipleOptions); `saveAs` sparar valen som profil. */
  connectMultipleOptions: (ids: string[], options: MultipleOptions, saveAs: string | null = null) =>
    invoke<import("./api").PasswordRequest[]>("connect_multiple_options", { ids, options, saveAs }),
  multiOptionsProfiles: () => invoke<MultiProfile[]>("multi_options_profiles"),
  multiOptionsProfileDelete: (index: number) => invoke<MultiProfile[]>("multi_options_profile_delete", { index }),
  /** Programmen under Ext. Applications ("Ext. Applications…"-meny). */
  extAppMenu: () => invoke<ExtAppEntry[]>("ext_app_menu"),
  connectExtApp: (ids: string[], app: string) => invoke<string[]>("connect_ext_app", { ids, app }),
  /** ContextMenuSettings för kopieringsvalen ("Copy content from…"). */
  copyMenuSettings: () => invoke<CopyMenuSettings>("copy_menu_settings"),
  /** Objektstatus (ItemState): läs om raderna; svarar om spårningen är på. */
  itemStatesRefresh: () => invoke<boolean>("item_states_refresh"),
  checkoutInfo: (id: string) => invoke<CheckoutInfo>("item_checkout_info", { id }),
  checkToggle: (id: string, comment: string | null = null, autoCheckin = false) => invoke<string>("item_check_toggle", { id, comment, autoCheckin }),
  itemStateReset: (id: string) => invoke<void>("item_state_reset", { id }),
  itemStateAccept: (id: string) => invoke<void>("item_state_accept", { id }),
  /** Sessionsvyn (WTS) på anslutningens server. */
  serverSessions: (id: string) => invoke<ServerSession[]>("server_sessions", { id }),
  serverSessionLogoff: (id: string, session: number) => invoke<{ done: string[]; errors: string[] }>("server_session_logoff", { id, session }),
  serverSessionMessage: (id: string, session: number, title: string | null, message: string) =>
    invoke<{ done: string[]; errors: string[] }>("server_session_message", { id, session, title, message }),
  serverSessionShadow: (id: string, session: number) => invoke<string>("server_session_shadow", { id, session }),
  /** "Show Session Info" (SessionInfoDialog). */
  serverSessionInfo: (id: string, session: number) => invoke<string>("server_session_info", { id, session }),
  rocketSyncGet: (id: string) => invoke<RocketSyncInfo | null>("rocket_sync_get", { id }),
  rocketSyncSet: (id: string, form: RocketSyncForm) => invoke<void>("rocket_sync_set", { id, form }),
  rocketSyncFolderCreate: (parent: string, name: string, form: RocketSyncForm) => invoke<string>("rocket_sync_folder_create", { parent, name, form }),
  itemRoles: (id: string) => invoke<RoleView[]>("item_roles_get", { id }),
  itemRoleAdd: (id: string, kind: string) => invoke<void>("item_role_add", { id, kind }),
  itemRoleRemove: (id: string, role: string) => invoke<void>("item_role_remove", { id, role }),
  sessionRefreshInterval: () => invoke<number>("session_refresh_interval"),
  /** RefreshInterval i ms (null = ingen timer). */
  itemStateRefreshInterval: () => invoke<number | null>("item_state_refresh_interval"),
  /** "Sync now" på en synkmapp. */
  syncNow: (id: string, password: string | null = null) => invoke<SyncOutcome>("sync_now", { id, password }),
  sessionWindows: () => invoke<{ label: string; session: number | null; x: number; y: number; visible: boolean; focused: boolean }[]>("session_windows"),
  connectAsOptions: (id: string) => invoke<ConnectAsOptions>("connect_as_options", { id }),
  /** "Anslut som": ingen inloggning, en inloggningsuppgift eller en tillfällig. */
  /** "Anslut som" för flera markerade: samma inloggning för alla. */
  connectManyAs: (ids: string[], connectAs: ConnectAs) => invoke<import("./api").PasswordRequest[]>("connect_many_as", { ids, connectAs }),
  connectAs: (id: string, connectAs: ConnectAs, protocol: import("./api").Protocol | null = null) =>
    invoke<import("./api").PasswordRequest | null>("connect_as", { id, connectAs, protocol }),
  connectWithProtocol: (id: string, protocol: string) => invoke<import("./api").PasswordRequest | null>("connect_with_protocol", { id, protocol }),
  connectDefaultBrowser: (id: string) => invoke<string>("connect_default_browser", { id }),
  connectViaLaps: (id: string) => invoke<import("./api").PasswordRequest | null>("connect_via_laps", { id }),
  disconnectItems: (ids: string[]) => invoke<number>("items_disconnect", { ids }),
  reconnectItems: (ids: string[], connectAs: ConnectAs | null = null) => invoke<import("./api").PasswordRequest[]>("items_reconnect", { ids, connectAs }),
  /** Lösenordet i anslutningens inloggningsuppgift till urklipp (skickas inte till webbvyn). */
  connectionCopyPassword: (id: string) => invoke<void>("connection_copy_password", { id }),
  ping: (ids: string[]) => invoke<PingResult[]>("items_ping", { ids }),
  history: (id: string) => invoke<LogEntry[]>("item_history", { id }),
  createShortcut: (ids: string[]) => invoke<string[]>("items_create_shortcut", { ids }),
  startupConnect: () => invoke<import("./api").PasswordRequest | null>("startup_connect"),
  setFolderSort: (id: string, sort: boolean) => invoke<void>("folder_set_sort", { id, sort }),
  folderSort: (id: string) => invoke<boolean>("folder_sort_get", { id }),
  moveStep: (id: string, direction: "up" | "down") => invoke<boolean>("item_move_step", { id, direction }),
  undoInfo: () => invoke<{ count: number; label: string | null }>("undo_info"),
  undo: () => invoke<string>("undo_last"),
  admin: (ids: string[], op: AdminOp, title: string | null = null, message: string | null = null) =>
    invoke<{ done: string[]; errors: string[] }>("items_admin", { ids, op, title, message }),
  /** "Wake On LAN" (MAC-adressen i anslutningens egenskaper). */
  wakeOnLan: (ids: string[]) => invoke<{ sent: string[]; errors: string[] }>("items_wake_on_lan", { ids }),
  wolSettings: () => invoke<WolSettings>("settings_wake_on_lan"),
  setWolSettings: (settings: WolSettings) => invoke<void>("settings_set_wake_on_lan", { settings }),
  logsInfo: () => invoke<{ available: boolean; kinds: LogKind[] }>("logs_info"),
  logs: (logType: number) => invoke<LogEntry[]>("logs_get", { logType }),
  editorOptions: () => invoke<EditorOptions>("editor_options"),
  /** Läser en nyckelfil (sökväg, privat eller publik nyckel). */
  keyFileImport: (path: string) => invoke<{ filename: string; privateKey: string | null; publicKey: string | null }>("key_file_import", { path }),
  keymapImport: (path: string) => invoke<{ keymap: [string, string][]; skipped: number }>("keymap_import", { path }),
  moveTo: (id: string, parent: string) => invoke<void>("item_move_to", { id, parent }),
  itemInfo: (id: string) => invoke<ItemInfo>("item_info_get", { id }),
  variables: () => invoke<[string, string][]>("variables_get"),
  setVariables: (variables: [string, string][]) => invoke<number>("variables_set", { variables }),
  runApp: (id: string) => invoke<string>("app_run", { id }),

  syncAd: (form: AdForm) => invoke<SyncOutcome>("sync_ad", { form }),
  syncKeePass: (form: KeePassForm) => invoke<SyncOutcome>("sync_keepass", { form }),

  settingsInfo: () => invoke<SettingsInfo>("settings_info"),
  setDownloadDir: (path: string | null) => invoke<void>("settings_set_download_dir", { path }),
  reveal: (path: string) => invoke<void>("reveal_path", { path }),
  openExternal: (url: string) => invoke<void>("open_external", { url }),
};

export type ConnectAs = { kind: "none" } | { kind: "credential"; id: string } | { kind: "custom"; username: string; password?: string | null };
export interface ConnectAsOptions {
  credentials: { id: string; name: string; folder: string }[];
  lastUsed: { label: string; connectAs: ConnectAs }[];
}
export interface PingResult {
  id: string;
  name: string;
  host: string;
  ok: boolean;
  address: string | null;
  roundTripMs: number | null;
  error: string | null;
}
export type AdminOp = "shutdown" | "reboot" | "logOffAll" | "sendMessageAll";

/** Valen i "Anslut med flera alternativ" (bara ikryssade har ett värde). */
export interface MultipleOptions {
  protocol: string | null;
  connectAs: ConnectAs | null;
  /** 0 helskärm, 1 eget fönster, 2 flik. */
  place: number | null;
  console: boolean;
  viaIp: boolean;
}
export interface MultiProfile {
  name: string;
  options: MultipleOptions;
}
export interface ExtAppEntry {
  id: string;
  name: string;
  folder: boolean;
  children: ExtAppEntry[];
}
export interface CopyMenuSettings {
  submenu: boolean;
  password: boolean;
  username: boolean;
  destination: boolean;
  ip: boolean;
  connectAsBrowse: boolean;
  multipleOptions: boolean;
}
export interface CheckoutInfo {
  name: string;
  action: "checkOut" | "checkIn" | "adminReset" | "denied";
  owner: string;
  start: string;
  requireComment: boolean;
  message: string | null;
}
export interface ServerSession {
  id: number;
  user: string;
  client: string;
  protocol: number;
  active: boolean;
  text: string;
}

export const dataEvents = {
  environmentChanged: (f: () => void): Promise<UnlistenFn> => listen("environment-changed", () => f()),
  /** Ändringar från offlinetiden väntar på synk (OfflineSync). */
  offlineSync: (f: () => void): Promise<UnlistenFn> => listen("offline-sync", () => f()),
};

/** Standardinställningar för en ny anslutning (samma som Rust-sidans Default). */
export function defaultConnection(protocol: Protocol = "Ssh"): ConnectionSettings {
  return {
    protocol,
    host: "",
    port: null,
    username: null,
    domain: null,
    credential_id: null,
    sso: false,
    identity_file: null,
    jump_host: null,
    port_forwards: [],
    terminal: { emulation: "xterm-256color", cols: 80, rows: 24, scrollback: 10000, log_file: null, log_timestamps: true, font_size: 14, keymap: [] },
    serial: { port: "COM1", baud_rate: 9600, data_bits: 8, parity: "None", stop_bits: 1, flow_control: "None" },
    shell_path: null,
    shell_args: [],
    rdp: {
      width: null,
      height: null,
      fullscreen: false,
      multimon: false,
      admin_console: false,
      redirect_clipboard: true,
      redirect_drives: false,
      redirect_printers: false,
      external_client: false,
      gateway: null,
      color_depth: null,
    },
    ssh: {
      compression: false,
      remote_command: null,
      pseudo_terminal: false,
      putty_session: null,
      key_file_id: null,
      additional_args: null,
      default_username: null,
      initial_path: null,
    },
    url: null,
    ip_address: null,
    mac_address: null,
    custom1: null,
    custom2: null,
    custom3: null,
    pre_start_app: null,
    post_start_app: null,
    logon_actions: [],
  };
}

export function defaultApp(): ExtAppSettings {
  return {
    Filename: "",
    WorkingDir: "",
    Arguments: "",
    StdIn: "",
    WaitForExit: false,
    TryToIntegrate: false,
    StartAsShellProcess: false,
    MaxWaitTimeExit: 15,
    MinWaitTimeIntegrate: 0,
    MaxWaitTimeIntegrate: 15,
    Title: "",
  };
}

// ---------- uppdateringar (src/updater.rs) ----------

export interface UpdateAvailable {
  version: string;
  notes: string;
  page: string;
  asset: string;
  size: number;
  /** Installationsprogrammet är nedladdat och kontrollerat. */
  downloaded: boolean;
}

export interface UpdateState {
  current: string;
  auto: boolean;
  portable: boolean;
  /** Installerat för hela datorn utan skrivrätt: uppdateringen kräver administratör. */
  managed: boolean;
  /** Användaren kan installera: installerat för bara användaren, eller lokal administratör (UAC). */
  canInstall: boolean;
  checking: boolean;
  downloading: boolean;
  received: number;
  checked: boolean;
  available: UpdateAvailable | null;
  error: string | null;
}

export const updateApi = {
  state: () => invoke<UpdateState>("update_state"),
  setAuto: (auto: boolean) => invoke<UpdateState>("update_set_auto", { auto }),
  check: () => invoke<UpdateState>("update_check"),
  download: () => invoke<UpdateState>("update_download"),
  postpone: () => invoke<void>("update_postpone"),
  install: () => invoke<void>("update_install"),
  onState: (f: (s: UpdateState) => void): Promise<UnlistenFn> => listen("update-state", (e) => f(e.payload as UpdateState)),
  /** Automatisk uppdatering: en ny version är nedladdad och kan installeras. */
  onReady: (f: (a: UpdateAvailable) => void): Promise<UnlistenFn> => listen("update-ready", (e) => f(e.payload as UpdateAvailable)),
};
