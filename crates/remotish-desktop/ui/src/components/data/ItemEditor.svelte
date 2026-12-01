<script lang="ts">
  // Redigerare för anslutningar, inloggningsuppgifter och externa program, som flik (vyn "item").
  // Objektets egenskaper och sessionsalternativ.
  import { onMount } from "svelte";
  import { Save, Plug, Plus, Trash2, Upload, TriangleAlert, Play, KeyRound, AppWindow, Info, Lock, Eye, EyeOff, Copy, Users, Layers, FileKey } from "@lucide/svelte";
  import "./forms.css";
  import NodeIcon from "../NodeIcon.svelte";
  import PathField from "./PathField.svelte";
  import ItemInfo from "./ItemInfo.svelte";
  import {
    dataApi, defaultApp, defaultConnection,
    type ConnectionSettings, type EditorOptions, type ExtAppSettings, type ItemDetails, type NewItemOptions, type PortForward, type SaveRequest,
    type Section, type SectionUsage, type UsageChoice,
  } from "../../lib/api-data";
  import { errorText, type ItemRights, type NodeKind, type Protocol } from "../../lib/api";
  import { app, type Tab } from "../../lib/state.svelte";
  import { data, type EditTarget } from "../../lib/data.svelte";
  import { SCHEME_NAMES } from "../../lib/term-schemes";
  import { crtApi } from "../../lib/api-crt";

  let { tab, active, target }: { tab: Tab; active: boolean; target: EditTarget } = $props();

  type Kind = "connection" | "credential" | "application" | "keyfile" | "folder";

  let kind = $state<Kind | null>(null);
  let nodeKind = $state<NodeKind>("connection");
  let id = $state<string | null>(null);
  let parent = $state<string | null>(null);
  let path = $state("");
  let name = $state("");
  let description = $state("");
  let externalId = $state("");
  let conn = $state<ConnectionSettings>(defaultConnection());
  let ext = $state<ExtAppSettings>(defaultApp());
  let cred = $state({ username: "", domain: "", alwaysPrompt: false, hasPassword: false, custom: ["", "", ""] as string[] });
  let password = $state("");
  let clearPassword = $state(false);
  // Nyckelfil: filnamn, användare, privat och publik nyckel, lösenfras.
  let keyf = $state({ filename: "", username: "", privateKey: "", publicKey: "", hasPassphrase: false });
  let passphrase = $state("");
  let clearPassphrase = $state(false);
  let shellArgs = $state("");
  let portText = $state("");
  let options = $state<EditorOptions | null>(null);
  let error = $state("");
  let notice = $state("");
  let busy = $state(false);
  let loadError = $state("");
  let saved = $state("");
  let infoKey = $state(0);
  // Behörigheter i egenskapsdialogen, se ItemPermissions i Rust.
  let rights = $state<ItemRights | null>(null);
  let restricted = $state(false);
  let isPrivate = $state(false);
  let newOpts = $state<NewItemOptions | null>(null);
  let makePrivate = $state(false);
  let revealed = $state<string | null>(null);
  // Personliga värden och arv (ItemPropertiesUsage): per del vald användning och "alla användare".
  let usage = $state<SectionUsage[]>([]);
  let personalAvailable = $state(false);
  let choice = $state<Record<string, number>>({});
  let forAll = $state<Record<string, boolean>>({});
  const VARIABLE: Section[] = ["credentials", "protocol", "apps"];
  const USAGE_LABEL: Record<number, string> = { 0: "Standard", 1: "Ärvd", 2: "Personlig" };
  const SECTION_FIELDS: Record<string, (keyof ConnectionSettings)[]> = {
    credentials: ["username", "domain", "credential_id", "sso"],
    protocol: ["identity_file", "jump_host", "port_forwards", "terminal", "serial", "shell_path", "shell_args", "rdp", "ssh", "logon_actions"],
    apps: ["pre_start_app", "post_start_app"],
  };

  const TERMINAL: Protocol[] = ["Ssh", "OpenSsh", "Sftp", "Telnet", "Raw", "Serial", "LocalShell", "Rlogin", "TelnetTls", "Ssh1"];
  const WITH_CREDENTIAL: Protocol[] = ["Ssh", "Telnet", "Rdp", "Vnc", "Raw"];
  // Terminalemuleringar (remotish-term::emulation; Wyse/TVI översätts, TN3270 ansluter med TN3270E).
  const EMULATIONS = ["xterm-256color", "xterm", "vt100", "vt102", "vt220", "vt320", "ansi", "linux", "scoansi", "wy50", "wy60", "tvi910", "tvi925", "tn3270", "tn3270-3", "tn3270-4", "tn3270-5", "dumb"];
  // Lägesväxling i emuleringen (Emulation/Modes).
  const MODES_ON = { columns_132: true, cursor_keys: true, keypad: true, line_wrap: true, alt_screen: true };
  const MODE_SWITCHES = [["columns_132", "80/132 kolumner"], ["cursor_keys", "Piltangentsläge"], ["keypad", "Numeriskt läge"], ["line_wrap", "Radbrytning"], ["alt_screen", "Alternativ skärm"]] as const;
  const BAUDS = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
  const VARIABLES = [
    ["%ComputerName%", "Värd"], ["%Name%", "Namn"], ["%Description%", "Beskrivning"], ["%ExternalId%", "Externt id"],
    ["%Username%", "Användare"], ["%Domain%", "Domän"], ["%Password%", "Lösenord"], ["%Port%", "Port"], ["%Protocol%", "Protokoll"],
    ["%WebUrl%", "URL"], ["%RdpPort%", ""], ["%SshPort%", ""], ["%LocalComputerName%", "Den här datorn"], ["%LocalUsername%", "Du"], ["%LocalDomain%", ""],
  ];

  const p = $derived(conn.protocol);
  const isTerminal = $derived(TERMINAL.includes(p));
  const usesHost = $derived(!["Serial", "LocalShell", "Http"].includes(p));
  const defaultPort = $derived(options?.protocols.find((x) => x.value === p)?.defaultPort ?? null);
  const isNew = $derived(id === null);
  const isFolder = $derived(kind === "folder");
  const withSettings = $derived(kind === "connection" || kind === "folder");
  /** Namn och beskrivning (_Edit_, för privata objekt _Private_). */
  const canProps = $derived(isNew ? true : (rights?.properties ?? true));
  /** Övriga inställningar (_Edit_; privata objekt alltid). */
  const canSettings = $derived(isNew ? true : (rights?.settings ?? true));
  /** Inloggningskopplingen (ChangeOfCreds + ChangeOfDefaultCreds, på mappen för nya objekt). */
  const canCreds = $derived(isNew ? (newOpts?.rights.credentials ?? true) : (rights?.credentials ?? true));
  /** Var värdena för en del sparas enligt vald användning: "shared", "personal" eller null (ärvs, skrivskyddat). */
  function sectionTarget(sec: Section): "shared" | "personal" | null {
    if (isNew || !usage.length) return "shared";
    const c = choice[sec];
    if (c === 1) return null;
    if (c === 2) return "personal";
    const u = usage.find((x) => x.section === sec);
    return u && u.usage === null && u.allowed === 4 && personalAvailable ? "personal" : "shared";
  }
  function sectionEditable(sec: Section): boolean {
    const t = sectionTarget(sec);
    if (t === null) return false;
    if (t === "personal") return sec === "credentials" ? (rights?.personalCredentials ?? true) : (rights?.editPersonal ?? true);
    return sec === "credentials" ? canCreds : canSettings;
  }
  const credsEditable = $derived(sectionEditable("credentials"));
  const protoEditable = $derived(sectionEditable("protocol"));
  const appsEditable = $derived(sectionEditable("apps"));
  /** Inget får ändras: ny i en mapp där inget får skapas, eller befintligt utan någon skrivbar del. */
  const readOnly = $derived(isNew ? !!newOpts && !newOpts.rights.allowed : !canProps && !canSettings && !canCreds && !(rights?.editPersonal ?? false));
  const privIdent = $derived(isPrivate ? "_Private_" : "_Edit_");

  function snapshotState() {
    return JSON.stringify({ name, description, externalId, conn, ext, cred, password, clearPassword, keyf, passphrase, clearPassphrase, shellArgs, portText, makePrivate, choice, forAll });
  }
  const dirty = $derived(kind !== null && snapshotState() !== saved);

  onMount(async () => {
    options = (await app.run(() => dataApi.editorOptions())) ?? null;
    if ("id" in target) await load(target.id);
    else {
      const create = target.create;
      kind = create;
      nodeKind = create;
      parent = target.parent;
      name = { connection: "Ny anslutning", credential: "Ny inloggning", application: "Nytt program", keyfile: "Ny nyckelfil" }[create];
      const ROOTS: Record<string, string> = { "folder-connections": "Anslutningar", "folder-credentials": "Inloggningsuppgifter", "folder-applications": "Program" };
      const pn = parent ? app.find(parent) : null;
      path = pn ? (pn.parentId === "00000000-0000-0000-0000-000000000000" ? (ROOTS[pn.kind] ?? pn.text) : pn.text) : "";
      // Default-session: en ny anslutning utgår från mallen (mappens arv gäller ovanpå).
      if (create === "connection") {
        const tpl = await crtApi.defaultSessionGet().catch(() => null);
        if (tpl) {
          conn = { ...defaultConnection(), ...tpl };
          shellArgs = conn.shell_args.join(" ");
          portText = conn.port?.toString() ?? "";
        }
      }
      if (parent) {
        newOpts = (await app.run(() => dataApi.newItemOptions(parent!, kind!))) ?? null;
        makePrivate = !!newOpts?.privateAvailable && !!newOpts.rights.privateDefault;
        restricted = !!newOpts?.restricted;
      }
      saved = snapshotState();
      queueMicrotask(() => document.querySelector<HTMLInputElement>(`[data-key="${tab.key}"] [data-testid=edit-name]`)?.select());
    }
  });

  // Listorna (inloggningsuppgifter, program …) kan ha ändrats i en annan flik.
  let wasActive = false;
  $effect(() => {
    if (active && !wasActive && options) dataApi.editorOptions().then((o) => (options = o)).catch(() => {});
    wasActive = active;
  });

  async function load(itemId: string) {
    let d: ItemDetails;
    try {
      d = await dataApi.itemGet(itemId);
    } catch (e) {
      loadError = errorText(e);
      return;
    }
    id = d.id;
    parent = d.parentId;
    path = d.path;
    nodeKind = d.kind;
    name = d.name;
    description = d.description;
    externalId = d.externalId;
    rights = d.rights;
    restricted = d.restricted;
    isPrivate = d.private;
    revealed = null;
    usage = d.usage ?? [];
    personalAvailable = d.personalAvailable;
    initUsage();
    if (d.connection) {
      kind = d.folder ? "folder" : "connection";
      conn = d.connection;
      shellArgs = conn.shell_args.join(" ");
      portText = conn.port?.toString() ?? "";
    } else if (d.credential) {
      kind = "credential";
      cred = { username: d.credential.username, domain: d.credential.domain ?? "", alwaysPrompt: d.credential.alwaysPrompt, hasPassword: d.credential.hasPassword, custom: [...(d.credential.custom ?? ["", "", ""])] };
    } else if (d.keyFile) {
      kind = "keyfile";
      keyf = { ...d.keyFile };
    } else if (d.application) {
      kind = "application";
      ext = d.application;
    } else {
      kind = null;
    }
    password = "";
    clearPassword = false;
    passphrase = "";
    clearPassphrase = false;
    saved = snapshotState();
  }

  /** Valen i användningsraden utgår från databasens rader: den gemensamma raden ("alla användare")
   *  går före den egna (PropertiesUsageGet); ingen rad = standard. */
  function initUsage() {
    const c: Record<string, number> = {};
    const a: Record<string, boolean> = {};
    for (const u of usage) {
      a[u.section] = personalAvailable && u.sharedUsage !== null;
      c[u.section] = (a[u.section] ? u.sharedUsage : personalAvailable ? u.personalUsage : u.sharedUsage) ?? (u.allowed === 4 ? 2 : 0);
    }
    choice = c;
    forAll = a;
  }

  /** Valen som erbjuds för blocket. */
  function offered(u: SectionUsage): number[] {
    const out: number[] = [];
    if (u.allowed !== 4) out.push(0);
    if (u.allowed === 1 || u.allowed === 2) out.push(1);
    if ((u.allowed === 2 || u.allowed === 3 || u.allowed === 4) && personalAvailable) out.push(2);
    return out;
  }

  /** Den egna raden kräver _Edit_ eller _EditPer_; den gemensamma SetUseForAll. */
  function usageEditable(u: SectionUsage): boolean {
    if (forAll[u.section]) return rights?.setUseForAll ?? true;
    return (rights?.settings ?? true) || (rights?.editPersonal ?? false);
  }

  function usageChoices(): UsageChoice[] {
    return usage
      .filter((u) => VARIABLE.includes(u.section))
      .map((u) => {
        const c = choice[u.section] ?? 0;
        if (!personalAvailable) return { section: u.section, usage: c };
        if (forAll[u.section]) return { section: u.section, usage: u.personalUsage ?? -1, forAll: c };
        return { section: u.section, usage: c, forAll: u.sharedUsage !== null ? -1 : null };
      });
  }

  function sourceText(u: SectionUsage): string {
    if (u.inheritedFrom) return `Ärvs från mappen ${u.fromName ?? ""}`.trim();
    if (choice[u.section] === 1) return `Ärvs från ${u.parentName ? "mappen " + u.parentName : "mappen"} – inga sparade värden där, standardvärden används`;
    if (u.defaults) return "Inga sparade värden – standardvärden används";
    if (u.personal) return "Dina personliga värden";
    return "Delade värden (gäller alla användare)";
  }

  /** Ny användning: hämta värdena som då gäller (sidan laddas om). Byter man till
   *  Personlig utan sparade personliga värden visas blockets standardvärden
   *  (`PropertiesGet` ger tomt). */
  async function changeUsage(sec: Section) {
    if (!id) return;
    let p;
    try {
      p = await dataApi.usagePreview(id, usageChoices());
    } catch (e) {
      error = errorText(e);
      return;
    }
    usage = p.usage;
    const u = p.usage.find((x) => x.section === sec);
    if (!p.connection || !u) return;
    for (const f of SECTION_FIELDS[sec]) (conn as unknown as Record<string, unknown>)[f] = structuredClone(p.connection[f]);
    if (sec === "protocol") shellArgs = conn.shell_args.join(" ");
  }

  function request(): SaveRequest {
    if (kind === "folder") {
      const settings = $state.snapshot(conn) as ConnectionSettings;
      settings.shell_args = shellArgs.split(/\s+/).filter(Boolean);
      return { kind: "folder", id: id!, name, description, settings, usage: usageChoices() };
    }
    if (kind === "connection") {
      const settings = $state.snapshot(conn) as ConnectionSettings;
      settings.port = portText.trim() ? Number(portText.trim()) : null;
      if (portText.trim() && !(Number.isInteger(settings.port) && settings.port! > 0 && settings.port! < 65536)) throw new Error("Porten ska vara 1–65535");
      settings.shell_args = shellArgs.split(/\s+/).filter(Boolean);
      return { kind, id, parent, name, description, externalId: externalId || null, settings, private: privateChoice(), usage: isNew ? [] : usageChoices() };
    }
    if (kind === "credential") {
      return {
        kind, id, parent, name, description,
        username: cred.username, domain: cred.domain || null, alwaysPrompt: cred.alwaysPrompt,
        password: password || null, clearPassword, custom: [...cred.custom], private: privateChoice(),
      };
    }
    if (kind === "keyfile") {
      return {
        kind, id, parent, name, description,
        filename: keyf.filename, username: keyf.username, privateKey: keyf.privateKey, publicKey: keyf.publicKey,
        passphrase: passphrase || null, clearPassphrase, private: privateChoice(),
      };
    }
    return { kind: "application", id, parent, name, description, settings: $state.snapshot(ext) as ExtAppSettings, private: privateChoice() };
  }

  /** Läser en nyckelfil: sökvägen blir filnamnet, innehållet privat eller publik nyckel. */
  async function importKeyFile() {
    const files = await app.run(() => dataApi.pick({ title: "Välj SSH-nyckel", filters: [["SSH-nycklar", ["ppk", "pem", "key", "pub"]], ["Alla filer", ["*"]]] }));
    if (!files?.length) return;
    const k = await app.run(() => dataApi.keyFileImport(files[0]));
    if (!k) return;
    keyf.filename = k.filename;
    if (k.privateKey !== null) keyf.privateKey = k.privateKey;
    if (k.publicKey !== null) keyf.publicKey = k.publicKey;
    notice = k.publicKey !== null ? "Filen innehöll en publik nyckel." : "Den privata nyckeln lästes in och sparas i miljön.";
  }

  /** Nytt objekt i en Rocket-databas: privat eller delat (backenden kontrollerar mot miljöns behörighetsregler). */
  function privateChoice(): boolean | null {
    return isNew && newOpts?.privateAvailable ? makePrivate : null;
  }

  async function makePublic() {
    if (!id) return;
    const n = await app.run(() => dataApi.makePublic(id!));
    if (n === undefined) return;
    app.toast(n > 1 ? `${name} och ${n - 1} objekt under gjordes delade` : `${name} är nu delat`, "success");
    await app.refreshTree();
    await load(id);
    infoKey++;
  }

  async function reveal() {
    if (!id) return;
    if (revealed !== null) {
      revealed = null;
      return;
    }
    revealed = (await app.run(() => dataApi.revealPassword(id!))) ?? null;
  }

  async function copyPassword() {
    if (!id) return;
    const ok = await app.run(() => dataApi.copyPassword(id!));
    if (ok !== undefined) app.toast("Lösenordet kopierades till urklipp", "success");
  }

  async function save(): Promise<string | null> {
    if (!kind || busy) return null;
    error = "";
    busy = true;
    try {
      const newId = await dataApi.itemSave(request());
      const wasNew = id === null;
      tab.title = name.trim();
      await app.refreshTree();
      if (wasNew && parent) app.expanded[parent] = true;
      app.selected = newId;
      await load(newId);
      infoKey++;
      app.toast(wasNew ? `Skapade ${name.trim()}` : `Sparade ${name.trim()}`, "success");
      if (wasNew) tab.props = { target: { id: newId } };
      return newId;
    } catch (e) {
      error = errorText(e);
      return null;
    } finally {
      busy = false;
    }
  }

  async function connect() {
    const target = dirty || isNew ? await save() : id;
    if (target) await app.connect(target);
  }

  async function runApp() {
    const target = dirty || isNew ? await save() : id;
    if (target) await data.runApp(target);
  }

  function close() {
    app.closeTab(tab.key);
  }

  function keydown(e: KeyboardEvent) {
    if (!active) return;
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      save();
    }
  }

  // ---------- Inloggningsåtgärder (Hide, initial vagnretur, skript) ----------
  function logonOpts() {
    conn.logon ??= { initial_cr: false, hide: [], script: null, script_args: null };
    return conn.logon;
  }
  function setLogonHide(i: number, on: boolean) {
    const o = logonOpts();
    const hide = [...(o.hide ?? [])];
    while (hide.length < conn.logon_actions.length) hide.push(false);
    hide[i] = on;
    o.hide = hide;
  }

  // ---------- portforwards ----------
  type FwRow = { type: "Local" | "Remote" | "Dynamic"; bind: number; host: string; port: number };
  function fwRow(f: PortForward): FwRow {
    if ("Local" in f) return { type: "Local", bind: f.Local.bind_port, host: f.Local.host, port: f.Local.port };
    if ("Remote" in f) return { type: "Remote", bind: f.Remote.bind_port, host: f.Remote.host, port: f.Remote.port };
    return { type: "Dynamic", bind: f.Dynamic.bind_port, host: "", port: 0 };
  }
  function setFw(i: number, r: FwRow) {
    const bind_port = Number(r.bind) || 0;
    const port = Number(r.port) || 0;
    conn.port_forwards[i] =
      r.type === "Dynamic" ? { Dynamic: { bind_port } } : r.type === "Local" ? { Local: { bind_port, host: r.host, port } } : { Remote: { bind_port, host: r.host, port } };
  }

  async function importKeymap() {
    const files = await app.run(() => dataApi.pick({ title: "Importera SecureCRT-tangentfil", filters: [["SecureCRT-tangentfil", ["key"]]] }));
    if (!files?.length) return;
    const r = await app.run(() => dataApi.keymapImport(files[0]));
    if (!r) return;
    conn.terminal.keymap = [...conn.terminal.keymap, ...r.keymap];
    notice = `Importerade ${r.keymap.length} tangenter${r.skipped ? `; ${r.skipped} VT-funktioner kunde inte tas med (bara textmappningar stöds)` : ""}.`;
  }

  function insertVariable(v: string) {
    const el = document.querySelector<HTMLInputElement>(`[data-key="${tab.key}"] [data-testid=app-args]`);
    if (!el) return;
    const start = el.selectionStart ?? ext.Arguments.length;
    const end = el.selectionEnd ?? start;
    ext.Arguments = ext.Arguments.slice(0, start) + v + ext.Arguments.slice(end);
    queueMicrotask(() => {
      el.focus();
      el.setSelectionRange(start + v.length, start + v.length);
    });
  }

  const heading = $derived(isNew ? ({ connection: "Ny anslutning", credential: "Ny inloggningsuppgift", application: "Nytt externt program", keyfile: "Ny nyckelfil", folder: "Mapp" } as Record<Kind, string>)[kind ?? "connection"] : name || "Egenskaper");
</script>

<svelte:window onkeydown={keydown} />

<div class="editor" data-key={tab.key} data-testid="item-editor">
  <header class="top">
    <div class="badge"><NodeIcon kind={nodeKind} protocol={kind === "connection" ? p : null} size={20} /></div>
    <div class="title">
      <h1>{heading}</h1>
      <div class="crumbs">{path || "–"}{#if dirty}<span class="dirty" data-testid="edit-dirty">• ändrad</span>{/if}</div>
    </div>
    <div class="actions">
      {#if kind === "connection"}
        <button class="btn" onclick={connect} disabled={busy} data-testid="edit-connect"><Plug size={15} /> Anslut</button>
      {:else if kind === "application"}
        <button class="btn" onclick={runApp} disabled={busy} data-testid="edit-run"><Play size={15} /> Kör</button>
      {/if}
      <button class="btn" onclick={close}>Stäng</button>
      {#if kind}
        <button class="btn primary" onclick={save} disabled={busy || (!dirty && !isNew) || readOnly} title={readOnly ? "Du saknar behörighet att ändra här" : undefined} data-testid="edit-save"><Save size={15} /> Spara</button>
      {/if}
    </div>
  </header>

  <div class="body">
    <form class="form" onsubmit={(e) => (e.preventDefault(), save())} autocomplete="off">
      {#if loadError}
        <div class="form-error"><TriangleAlert size={15} /> {loadError}</div>
      {:else if kind === null && !isNew}
        <section class="card">
          <h2><Info size={15} /> Egenskaper</h2>
          <p class="muted">Det här objektet har inga redigerbara inställningar. Se informationen till höger.</p>
        </section>
      {/if}

      {#if kind}
        <section class="card">
          <h2>Allmänt</h2>
          <div class="field">
            <label for="{tab.key}-name">Namn</label>
            <input id="{tab.key}-name" class="input" bind:value={name} maxlength="100" disabled={!canProps} data-testid="edit-name" />
          </div>
          <div class="field">
            <label for="{tab.key}-desc">Beskrivning</label>
            <textarea id="{tab.key}-desc" class="input" rows="2" bind:value={description} disabled={!canProps} data-testid="edit-description"></textarea>
          </div>
          {#if !canProps}
            <p class="help denied" data-testid="edit-props-denied"><Lock size={12} /> Namn och beskrivning är skrivskyddade: miljön kräver behörigheten {privIdent} på objektet.</p>
          {/if}
          {#if isNew && newOpts?.privateAvailable}
            <label class="check">
              <input type="checkbox" bind:checked={makePrivate} disabled={!newOpts.rights.privateChoosable} data-testid="edit-private" />
              <Lock size={13} /> Privat – syns och kan användas bara av dig
            </label>
            {#if !newOpts.rights.privateChoosable}
              <p class="help" data-testid="edit-private-forced">
                {newOpts.rights.privateDefault
                  ? "Objektet blir privat: i den här mappen får du bara skapa privata objekt (delade kräver _CreateSubItems_, eller så är mappen privat)."
                  : "Objektet blir delat: privata objekt kräver behörigheten _Private_ i mappen."}
              </p>
            {/if}
          {:else if !isNew && isPrivate}
            <div class="private-row" data-testid="edit-is-private">
              <span class="pill"><Lock size={12} /> Privat – syns bara för dig</span>
              <button type="button" class="btn sm" onclick={makePublic} disabled={!(rights?.makePublic ?? false) || dirty}
                title={rights?.makePublic ? "Gör objektet (och privata objekt under det) synligt för alla med behörighet" : "Kräver den globala behörigheten AllowPrivateToPublic och _CreateSubItems_ i mappen ovanför (som inte får vara privat)"}
                data-testid="edit-make-public"><Users size={13} /> Gör delat</button>
            </div>
          {/if}
          {#if withSettings}
            <div class="field">
              <span class="label">{isFolder ? "Visa standardvärden för protokoll" : "Protokoll"}</span>
              <div class="seg protocols" role="radiogroup" aria-label="Protokoll">
                {#each options?.protocols ?? [] as o (o.value)}
                  <button type="button" role="radio" aria-checked={p === o.value} class:on={p === o.value} disabled={!canSettings} onclick={() => (conn.protocol = o.value)} data-testid="proto-{o.value}">
                    <NodeIcon kind="connection" protocol={o.value} size={14} /> {o.label}
                  </button>
                {/each}
              </div>
            </div>
          {/if}
        </section>
      {/if}

      {#if withSettings && !isNew && usage.length}
        <section class="card" data-testid="edit-usage">
          <h2><Layers size={15} /> Värden: standard, ärvda eller personliga</h2>
          <p class="help">
            {isFolder ? "Anslutningar under mappen som väljer Ärvd använder mappens värden för delen." : "Varje del kan använda de delade värdena, ärva från mappen ovanför eller (i Rocket-databaser) ha dina egna personliga värden."}
            Målet (protokoll, värd, port) är alltid gemensamt.
          </p>
          {#each usage.filter((u) => VARIABLE.includes(u.section)) as u (u.section)}
            <div class="usage-row" data-testid="usage-{u.section}">
              <span class="u-label">{u.label}</span>
              <div class="seg" role="radiogroup" aria-label={u.label}>
                {#each offered(u) as o (o)}
                  <button type="button" role="radio" aria-checked={choice[u.section] === o} class:on={choice[u.section] === o} disabled={!usageEditable(u)}
                    onclick={() => { choice[u.section] = o; changeUsage(u.section); }} data-testid="usage-{u.section}-{o}">{USAGE_LABEL[o]}</button>
                {/each}
              </div>
              {#if personalAvailable}
                <label class="check" title={rights?.setUseForAll ? "Valet gäller alla användare (gemensam rad)" : "Kräver behörigheten SetUseForAll"}>
                  <input type="checkbox" bind:checked={forAll[u.section]} disabled={!(rights?.setUseForAll ?? true)} onchange={() => changeUsage(u.section)} data-testid="usage-{u.section}-all" /> Alla användare
                </label>
              {/if}
              <span class="u-src" class:personal={u.personal} data-testid="usage-{u.section}-source">{sourceText(u)}</span>
            </div>
          {/each}
          {#if forAll && Object.entries(forAll).some(([k, v]) => v && !(rights?.setUseForAll ?? true) && VARIABLE.includes(k as Section))}
            <p class="help denied"><Lock size={12} /> Användningen bestäms för alla användare; att ändra den kräver behörigheten SetUseForAll.</p>
          {/if}
        </section>
      {/if}

      {#if withSettings}
        <fieldset class="fs" disabled={!canSettings && !credsEditable && !protoEditable && !appsEditable} data-testid="edit-settings">
        {#if !canSettings && !isFolder}
          <p class="help denied" data-testid="edit-settings-denied"><Lock size={12} /> Inställningarna är skrivskyddade: miljön kräver behörigheten _Edit_ på objektet{(rights?.editPersonal ?? false) ? " (personliga värden kan ändras med _EditPer_)" : ""}.</p>
        {/if}
        <section class="card">
          <h2>{isFolder ? "Inloggning" : p === "Serial" ? "Serieport" : p === "LocalShell" ? "Lokalt skal" : p === "Http" ? "Webbadress" : "Mål"}</h2>
          {#if isFolder}
            <div class="form-row" style:--cols="2">
              <div class="field">
                <label for="{tab.key}-fuser">Användare</label>
                <input id="{tab.key}-fuser" class="input" bind:value={() => conn.username ?? "", (v) => (conn.username = v || null)} disabled={!credsEditable} data-testid="edit-username" />
              </div>
              <div class="field">
                <label for="{tab.key}-fdom">Domän</label>
                <input id="{tab.key}-fdom" class="input" bind:value={() => conn.domain ?? "", (v) => (conn.domain = v || null)} disabled={!credsEditable} />
              </div>
            </div>
          {:else if p === "Serial"}
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-com">Port</label>
                <input id="{tab.key}-com" class="input mono" list="{tab.key}-ports" bind:value={conn.serial.port} data-testid="edit-serial-port" />
                <datalist id="{tab.key}-ports">{#each options?.serialPorts ?? [] as sp (sp)}<option value={sp}></option>{/each}</datalist>
              </div>
              <div class="field">
                <label for="{tab.key}-baud">Hastighet (baud)</label>
                <input id="{tab.key}-baud" class="input" type="number" list="{tab.key}-bauds" bind:value={conn.serial.baud_rate} />
                <datalist id="{tab.key}-bauds">{#each BAUDS as b (b)}<option value={b}></option>{/each}</datalist>
              </div>
              <div class="field">
                <label for="{tab.key}-flow">Flödeskontroll</label>
                <select id="{tab.key}-flow" class="input" bind:value={conn.serial.flow_control}>
                  <option value="None">Ingen</option><option value="Software">XON/XOFF</option><option value="Hardware">RTS/CTS</option>
                </select>
              </div>
            </div>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-db">Databitar</label>
                <select id="{tab.key}-db" class="input" bind:value={conn.serial.data_bits}>{#each [5, 6, 7, 8] as b (b)}<option value={b}>{b}</option>{/each}</select>
              </div>
              <div class="field">
                <label for="{tab.key}-par">Paritet</label>
                <select id="{tab.key}-par" class="input" bind:value={conn.serial.parity}>
                  <option value="None">Ingen</option><option value="Odd">Udda</option><option value="Even">Jämn</option><option value="Mark">Mark</option><option value="Space">Space</option>
                </select>
              </div>
              <div class="field">
                <label for="{tab.key}-sb">Stoppbitar</label>
                <select id="{tab.key}-sb" class="input" bind:value={conn.serial.stop_bits}><option value={1}>1</option><option value={2}>2</option></select>
              </div>
            </div>
            {#if options && options.serialPorts.length === 0}<p class="help">Inga serieportar hittades på datorn just nu.</p>{/if}
          {:else if p === "LocalShell"}
            <div class="form-row">
              <div class="field">
                <label for="{tab.key}-shell">Program</label>
                <PathField id="{tab.key}-shell" bind:value={() => conn.shell_path ?? "", (v) => (conn.shell_path = v || null)} placeholder={options?.defaultShell ?? "cmd.exe"} testid="edit-shell" pick={{ title: "Välj skal", filters: [["Program", ["exe", "cmd", "bat"]]] }} />
              </div>
              <div class="field">
                <label for="{tab.key}-args">Argument</label>
                <input id="{tab.key}-args" class="input mono" bind:value={shellArgs} placeholder="t.ex. -NoLogo" data-testid="edit-shell-args" />
              </div>
            </div>
            <p class="help">Tomt program startar standardskalet ({options?.defaultShell ?? "cmd.exe"}). Även <span class="mono">powershell</span>, <span class="mono">pwsh</span> och <span class="mono">wsl</span> fungerar.</p>
          {:else if p === "Http"}
            <div class="field">
              <label for="{tab.key}-url">URL</label>
              <input id="{tab.key}-url" class="input mono" bind:value={() => conn.url ?? "", (v) => (conn.url = v || null)} placeholder="https://intranät.local/app" data-testid="edit-url" />
            </div>
            <p class="help">Öppnas i standardwebbläsaren. %CUSTOM_…% ersätts.</p>
          {:else}
            <fieldset class="fs" disabled={!canSettings}>
            <div class="form-row" style:--cols="4">
              <div class="field span3">
                <label for="{tab.key}-host">Värd</label>
                <input id="{tab.key}-host" class="input mono" bind:value={conn.host} placeholder="server.domän.se eller %CUSTOM_VÄRD%" spellcheck="false" data-testid="edit-host" />
              </div>
              <div class="field">
                <label for="{tab.key}-port">Port</label>
                <input id="{tab.key}-port" class="input mono" bind:value={portText} placeholder={defaultPort?.toString() ?? ""} inputmode="numeric" data-testid="edit-port" />
              </div>
            </div>
            </fieldset>
            {#if p !== "Raw"}
              <div class="form-row" style:--cols={p === "Rdp" ? 2 : 1}>
                <div class="field">
                  <label for="{tab.key}-user">Användare</label>
                  <input id="{tab.key}-user" class="input" bind:value={() => conn.username ?? "", (v) => (conn.username = v || null)} placeholder="från inloggningsuppgiften om tomt" disabled={!credsEditable} data-testid="edit-username" />
                </div>
                {#if p === "Rdp"}
                  <div class="field">
                    <label for="{tab.key}-dom">Domän</label>
                    <input id="{tab.key}-dom" class="input" bind:value={() => conn.domain ?? "", (v) => (conn.domain = v || null)} disabled={!credsEditable} />
                  </div>
                {/if}
              </div>
            {/if}
          {/if}
          {#if WITH_CREDENTIAL.includes(p)}
            <div class="field">
              <label for="{tab.key}-cred">Inloggningsuppgift</label>
              <div class="inline">
                <select id="{tab.key}-cred" class="input" bind:value={conn.credential_id} disabled={!credsEditable} data-testid="edit-credential">
                  <option value={null}>(ingen – fråga vid anslutning)</option>
                  {#each options?.credentials ?? [] as c (c.id)}<option value={c.id}>{c.name}{c.path ? ` — ${c.path}` : ""}</option>{/each}
                </select>
                <button type="button" class="btn icon" title="Ny inloggningsuppgift" aria-label="Ny inloggningsuppgift" disabled={!credsEditable} onclick={() => data.edit({ create: "credential", parent: null })}><KeyRound size={15} /></button>
              </div>
            </div>
          {/if}
          {#if p === "Rdp" || p === "FreeRdp"}
            <label class="check"><input type="checkbox" bind:checked={conn.sso} disabled={!credsEditable} data-testid="edit-sso" /> Logga in som den inloggade Windows-användaren <span class="sub">(SSO)</span></label>
          {/if}
          {#if sectionTarget("credentials") === null}
            <p class="help" data-testid="edit-creds-inherited"><Lock size={12} /> Inloggningen ärvs från mappen ovanför. Välj Standard eller Personlig för att ändra här.</p>
          {:else if canSettings && !canCreds && sectionTarget("credentials") === "shared"}
            <p class="help denied" data-testid="edit-creds-denied"><Lock size={12} /> Användare, domän och inloggningsuppgift är låsta: miljön kräver behörigheterna ChangeOfCreds och ChangeOfDefaultCreds{isNew ? " i mappen" : " på objektet"}.</p>
          {/if}
        </section>

        <fieldset class="fs" disabled={!protoEditable} data-testid="edit-protocol">
        {#if sectionTarget("protocol") === null}
          <p class="help" data-testid="edit-protocol-inherited"><Lock size={12} /> Protokollinställningarna (terminal, inloggningsåtgärder, tangenter …) ärvs från mappen ovanför.</p>
        {:else if sectionTarget("protocol") === "personal" && !protoEditable}
          <p class="help denied"><Lock size={12} /> Personliga värden kräver behörigheten _EditPer_.</p>
        {/if}
        {#if p === "Ssh"}
          <section class="card">
            <h2>SSH</h2>
            <div class="form-row">
              <div class="field">
                <label for="{tab.key}-key">Privat nyckel</label>
                <PathField id="{tab.key}-key" bind:value={() => conn.identity_file ?? "", (v) => (conn.identity_file = v || null)} placeholder="~\.ssh\id_ed25519" pick={{ title: "Välj privat nyckel" }} />
              </div>
              <div class="field">
                <label for="{tab.key}-jump">Hopp-värd</label>
                <select id="{tab.key}-jump" class="input" bind:value={conn.jump_host}>
                  <option value={null}>(ingen)</option>
                  {#each (options?.jumpHosts ?? []).filter((j) => j.id !== id) as j (j.id)}<option value={j.id}>{j.name}{j.path ? ` — ${j.path}` : ""}</option>{/each}
                </select>
              </div>
            </div>
            <div class="field">
              <span class="label">Portforwards</span>
              <div class="rows" style:--grid="130px 90px minmax(0, 1fr) 90px 32px">
                {#if conn.port_forwards.length}
                  <div class="row head"><span>Typ</span><span>Lokal port</span><span>Målvärd</span><span>Målport</span><span></span></div>
                {/if}
                {#each conn.port_forwards as f, i (i)}
                  {@const r = fwRow(f)}
                  <div class="row">
                    <select class="input" value={r.type} aria-label="Typ" onchange={(e) => setFw(i, { ...r, type: e.currentTarget.value as FwRow["type"] })}>
                      <option value="Local">Lokal (-L)</option><option value="Remote">Fjärr (-R)</option><option value="Dynamic">SOCKS (-D)</option>
                    </select>
                    <input class="input mono" type="number" value={r.bind || ""} aria-label="Lokal port" oninput={(e) => setFw(i, { ...r, bind: Number(e.currentTarget.value) })} />
                    <input class="input mono" value={r.host} aria-label="Målvärd" disabled={r.type === "Dynamic"} placeholder={r.type === "Dynamic" ? "–" : "intern.server"} oninput={(e) => setFw(i, { ...r, host: e.currentTarget.value })} />
                    <input class="input mono" type="number" value={r.port || ""} aria-label="Målport" disabled={r.type === "Dynamic"} oninput={(e) => setFw(i, { ...r, port: Number(e.currentTarget.value) })} />
                    <button type="button" class="btn ghost icon" aria-label="Ta bort" onclick={() => conn.port_forwards.splice(i, 1)}><Trash2 size={15} /></button>
                  </div>
                {/each}
              </div>
              <div><button type="button" class="btn sm" onclick={() => conn.port_forwards.push({ Local: { bind_port: 8080, host: "", port: 80 } })}><Plus size={14} /> Lägg till portforward</button></div>
            </div>
          </section>
        {/if}

        {#if conn.ssh && ["Ssh", "OpenSsh", "Sftp", "Telnet"].includes(p)}
          <section class="card" data-testid="edit-rocket-ssh">
            <h2>{p === "Telnet" ? "PuTTY" : p === "Sftp" ? "SFTP" : p === "OpenSsh" ? "OpenSSH" : "SSH-session"}</h2>
            <div class="form-row">
              {#if p === "Ssh" || p === "Telnet"}
                <div class="field">
                  <label for="{tab.key}-putty">PuTTY-session</label>
                  <input id="{tab.key}-putty" class="input" data-testid="edit-putty-session" bind:value={() => conn.ssh.putty_session ?? "", (v) => (conn.ssh.putty_session = v || null)} placeholder="Default Settings" />
                </div>
              {/if}
              {#if p === "Ssh" || p === "OpenSsh"}
                <div class="field">
                  <label for="{tab.key}-rcmd">Fjärrkommando</label>
                  <input id="{tab.key}-rcmd" class="input mono" data-testid="edit-remote-command" bind:value={() => conn.ssh.remote_command ?? "", (v) => (conn.ssh.remote_command = v || null)} placeholder="kommando, eller fil med kommandot (som PuTTY -m)" />
                </div>
              {/if}
              {#if p === "OpenSsh"}
                <div class="field">
                  <label for="{tab.key}-oargs">Extra argument</label>
                  <input id="{tab.key}-oargs" class="input mono" data-testid="edit-openssh-args" bind:value={() => conn.ssh.additional_args ?? "", (v) => (conn.ssh.additional_args = v || null)} placeholder="-C -L 8080:intern:80" />
                </div>
                <div class="field">
                  <label for="{tab.key}-duser">Standardanvändare</label>
                  <input id="{tab.key}-duser" class="input" bind:value={() => conn.ssh.default_username ?? "", (v) => (conn.ssh.default_username = v || null)} />
                </div>
              {/if}
              {#if p === "Sftp"}
                <div class="field">
                  <label for="{tab.key}-ipath">Startkatalog</label>
                  <input id="{tab.key}-ipath" class="input mono" data-testid="edit-initial-path" bind:value={() => conn.ssh.initial_path ?? "", (v) => (conn.ssh.initial_path = v || null)} placeholder="hemkatalogen" />
                </div>
              {/if}
            </div>
            {#if p === "Ssh" || p === "OpenSsh"}
              <div class="checks">
                <label class="check"><input type="checkbox" bind:checked={conn.ssh.compression} data-testid="edit-compression" /> Komprimering</label>
                {#if p === "Ssh"}<label class="check"><input type="checkbox" bind:checked={conn.ssh.pseudo_terminal} /> Begär alltid pseudoterminal (-t)</label>{/if}
              </div>
            {/if}
            {#if p !== "Telnet"}
              <div class="field">
                <label for="{tab.key}-kf">Nyckelfil</label>
                <div class="inline">
                  <select id="{tab.key}-kf" class="input" bind:value={conn.ssh.key_file_id} data-testid="edit-key-file">
                    <option value={null}>(ingen)</option>
                    {#each options?.keyFiles ?? [] as k (k.id)}<option value={k.id}>{k.name}{k.path ? ` — ${k.path}` : ""}</option>{/each}
                    {#if conn.ssh.key_file_id && !(options?.keyFiles ?? []).some((k) => k.id === conn.ssh.key_file_id)}<option value={conn.ssh.key_file_id}>(okänd nyckelfil)</option>{/if}
                  </select>
                  <button type="button" class="btn icon" title="Ny nyckelfil" aria-label="Ny nyckelfil" onclick={() => data.edit({ create: "keyfile", parent: null })}><FileKey size={15} /></button>
                </div>
                <span class="help">{p === "Ssh" ? "Nyckelfil (används av Remotish SSH-klient; PuTTY använder bara PuTTY-sessionens nyckel)." : "Nyckelfil (KeyFileId). Utan vald fil används en nyckelfil i samma mapp som inloggningsuppgiften."}</span>
              </div>
            {/if}
          </section>
        {/if}

        {#if p === "Rdp"}
          <section class="card">
            <h2>Fjärrskrivbord</h2>
            <label class="check"><input type="checkbox" bind:checked={conn.rdp.external_client} data-testid="edit-rdp-external" /> Öppna i Windows egen klient (mstsc) <span class="sub">i eget fönster i stället för i en flik</span></label>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-w">Bredd</label>
                <input id="{tab.key}-w" class="input" type="number" placeholder="anpassa" bind:value={() => conn.rdp.width ?? "", (v) => (conn.rdp.width = v === "" || v === null ? null : Number(v))} />
              </div>
              <div class="field">
                <label for="{tab.key}-h">Höjd</label>
                <input id="{tab.key}-h" class="input" type="number" placeholder="anpassa" bind:value={() => conn.rdp.height ?? "", (v) => (conn.rdp.height = v === "" || v === null ? null : Number(v))} />
              </div>
              <div class="field">
                <label for="{tab.key}-gw">RD Gateway</label>
                <input id="{tab.key}-gw" class="input mono" bind:value={() => conn.rdp.gateway ?? "", (v) => (conn.rdp.gateway = v || null)} placeholder="gw.domän.se" />
              </div>
            </div>
            <div class="checks">
              <label class="check"><input type="checkbox" bind:checked={conn.rdp.fullscreen} /> Helskärm</label>
              <label class="check"><input type="checkbox" bind:checked={conn.rdp.multimon} /> Alla skärmar</label>
              <label class="check"><input type="checkbox" bind:checked={conn.rdp.admin_console} /> Administratörssession</label>
              <label class="check">Färgdjup
                <select class="input" data-testid="edit-rdp-depth" bind:value={() => conn.rdp.color_depth ?? 0, (v) => (conn.rdp.color_depth = Number(v) || null)}>
                  <option value={0}>(standard)</option><option value={15}>15 bitar</option><option value={16}>16 bitar</option><option value={24}>24 bitar</option><option value={32}>32 bitar</option>
                </select>
              </label>
            </div>
            <div class="checks">
              <span class="label">Omdirigera</span>
              <label class="check"><input type="checkbox" bind:checked={conn.rdp.redirect_clipboard} /> Urklipp</label>
              <label class="check"><input type="checkbox" bind:checked={conn.rdp.redirect_drives} /> Enheter</label>
              <label class="check"><input type="checkbox" bind:checked={conn.rdp.redirect_printers} /> Skrivare</label>
            </div>
          </section>
        {/if}

        {#if isTerminal}
          <section class="card">
            <h2>Terminal</h2>
            <div class="form-row" style:--cols="5">
              <div class="field span2">
                <label for="{tab.key}-emu">Emulering</label>
                <select id="{tab.key}-emu" class="input" bind:value={conn.terminal.emulation}>
                  {#each EMULATIONS.includes(conn.terminal.emulation) ? EMULATIONS : [conn.terminal.emulation, ...EMULATIONS] as e (e)}<option value={e}>{e}</option>{/each}
                </select>
              </div>
              <div class="field">
                <label for="{tab.key}-cols">Kolumner</label>
                <input id="{tab.key}-cols" class="input" type="number" min="20" max="1000" bind:value={conn.terminal.cols} />
              </div>
              <div class="field">
                <label for="{tab.key}-rows">Rader</label>
                <input id="{tab.key}-rows" class="input" type="number" min="5" max="500" bind:value={conn.terminal.rows} />
              </div>
              <div class="field">
                <label for="{tab.key}-fs">Teckenstorlek</label>
                <input id="{tab.key}-fs" class="input" type="number" min="6" max="48" step="0.5" bind:value={conn.terminal.font_size} />
              </div>
            </div>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-sb">Rullningshistorik (rader)</label>
                <input id="{tab.key}-sb" class="input" type="number" min="0" max="1000000" step="1000" bind:value={conn.terminal.scrollback} />
              </div>
              <div class="field span2">
                <label for="{tab.key}-log">Loggfil</label>
                <PathField id="{tab.key}-log" bind:value={() => conn.terminal.log_file ?? "", (v) => (conn.terminal.log_file = v || null)} placeholder="C:\Loggar\%H-%Y-%M-%D.log" pick={{ title: "Loggfil", mode: "save", fileName: "%H-%Y-%M-%D.log" }} />
              </div>
            </div>
            <div class="split">
              <label class="check"><input type="checkbox" bind:checked={conn.terminal.log_timestamps} /> Tidsstämpel på varje loggrad</label>
              <span class="help"><span class="mono">%H</span> värd · <span class="mono">%Y %M %D</span> datum</span>
            </div>
          </section>

          <section class="card">
            <h2>Automatisering</h2>
            <div class="field">
              <span class="label">Inloggningsåtgärder <span class="faint">– vänta på text, skicka svar</span></span>
              <div class="rows" style:--grid="minmax(0, 1fr) minmax(0, 1.4fr) 70px 32px">
                {#if conn.logon_actions.length}<div class="row head"><span>Vänta på</span><span>Skicka (\s användare, \w lösenord)</span><span>Dölj</span><span></span></div>{/if}
                {#each conn.logon_actions as a, i (i)}
                  {@const hidden = conn.logon?.hide?.[i] ?? false}
                  <div class="row">
                    <input class="input mono" bind:value={a[0]} placeholder="login: (tomt = direkt)" aria-label="Vänta på" data-testid="logon-expect-{i}" />
                    <input class="input mono" type={hidden ? "password" : "text"} bind:value={a[1]} placeholder="admin" aria-label="Skicka" data-testid="logon-send-{i}" />
                    <label class="check" title="Dölj: svaret visas som asterisker"><input type="checkbox" checked={hidden} onchange={(e) => setLogonHide(i, e.currentTarget.checked)} data-testid="logon-hide-{i}" /> Dölj</label>
                    <button type="button" class="btn ghost icon" aria-label="Ta bort" onclick={() => (conn.logon_actions.splice(i, 1), conn.logon?.hide?.splice(i, 1))}><Trash2 size={15} /></button>
                  </div>
                {/each}
              </div>
              <div class="split">
                <button type="button" class="btn sm" onclick={() => conn.logon_actions.push(["", ""])} data-testid="logon-add"><Plus size={14} /> Lägg till åtgärd</button>
                <label class="check"><input type="checkbox" bind:checked={() => conn.logon?.initial_cr ?? false, (v) => (logonOpts().initial_cr = v)} data-testid="logon-initial-cr" /> Skicka en inledande vagnretur</label>
              </div>
            </div>
            <div class="form-row" style:--cols="2">
              <div class="field">
                <label for="{tab.key}-lscript">Inloggningsskript <span class="faint">– körs efter åtgärderna</span></label>
                <PathField id="{tab.key}-lscript" bind:value={() => conn.logon?.script ?? "", (v) => (logonOpts().script = v || null)} placeholder="C:\Skript\inloggning.py" testid="logon-script" pick={{ title: "Välj inloggningsskript", filters: [["Skript", ["py", "vbs", "js"]]] }} />
              </div>
              <div class="field">
                <label for="{tab.key}-lscriptargs">Argument</label>
                <input id="{tab.key}-lscriptargs" class="input mono" bind:value={() => conn.logon?.script_args ?? "", (v) => (logonOpts().script_args = v || null)} data-testid="logon-script-args" />
              </div>
            </div>
            <div class="field">
              <span class="label">Tangentmappning <span class="faint">– en tangent skickar text; \r = Enter, \e = Esc</span></span>
              <div class="rows" style:--grid="minmax(0, 0.8fr) minmax(0, 1.6fr) 32px">
                {#if conn.terminal.keymap.length}<div class="row head"><span>Tangent</span><span>Skickar</span><span></span></div>{/if}
                {#each conn.terminal.keymap as k, i (i)}
                  <div class="row">
                    <input class="input mono" bind:value={k[0]} placeholder="Ctrl+F5" aria-label="Tangent" data-testid="key-combo-{i}" />
                    <input class="input mono" bind:value={k[1]} placeholder="show running-config\r" aria-label="Skickar" data-testid="key-text-{i}" />
                    <button type="button" class="btn ghost icon" aria-label="Ta bort" onclick={() => conn.terminal.keymap.splice(i, 1)}><Trash2 size={15} /></button>
                  </div>
                {/each}
              </div>
              <div class="split">
                <button type="button" class="btn sm" onclick={() => conn.terminal.keymap.push(["", ""])} data-testid="key-add"><Plus size={14} /> Lägg till tangent</button>
                <button type="button" class="btn sm ghost" onclick={importKeymap}><Upload size={14} /> Importera SecureCRT-fil (.key)…</button>
              </div>
            </div>
          </section>

          <section class="card" data-testid="edit-securecrt-terminal">
            <h2>Utseende, emulering och logg</h2>
            <div class="form-row" style:--cols="4">
              <div class="field">
                <label for="{tab.key}-scheme">Färgschema</label>
                <select id="{tab.key}-scheme" class="input" data-testid="edit-color-scheme" bind:value={() => conn.terminal.color_scheme ?? "", (v) => (conn.terminal.color_scheme = v || null)}>
                  <option value="">(appens tema)</option>
                  {#each SCHEME_NAMES as n (n)}<option value={n}>{n}</option>{/each}
                </select>
              </div>
              <div class="field">
                <label for="{tab.key}-font">Typsnitt</label>
                <input id="{tab.key}-font" class="input" bind:value={() => conn.terminal.font_family ?? "", (v) => (conn.terminal.font_family = v || null)} placeholder="Consolas" />
              </div>
              <div class="field">
                <label for="{tab.key}-cursor">Markör</label>
                <select id="{tab.key}-cursor" class="input" bind:value={() => conn.terminal.cursor_style ?? "", (v) => (conn.terminal.cursor_style = v || null)}>
                  <option value="">Stapel</option><option value="block">Block</option><option value="underline">Understrykning</option>
                </select>
              </div>
              <div class="field">
                <label for="{tab.key}-enc">Teckenkodning</label>
                <select id="{tab.key}-enc" class="input" data-testid="edit-encoding" bind:value={() => conn.terminal.encoding ?? "", (v) => (conn.terminal.encoding = v || null)}>
                  <option value="">UTF-8</option><option value="ISO-8859-1">ISO-8859-1</option><option value="ISO-8859-15">ISO-8859-15</option><option value="Windows-1252">Windows-1252</option><option value="CP437">CP437 (IBM PC)</option>
                </select>
              </div>
            </div>
            <div class="checks">
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.cursor_blink ?? true, (v) => (conn.terminal.cursor_blink = v)} /> Blinkande markör</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.line_wrap ?? true, (v) => (conn.terminal.line_wrap = v)} /> Radbrytning</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.local_echo ?? false, (v) => (conn.terminal.local_echo = v)} data-testid="edit-local-echo" /> Lokalt eko</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.new_line_mode ?? false, (v) => (conn.terminal.new_line_mode = v)} /> Enter skickar CR LF</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.backspace_sends_bs ?? false, (v) => (conn.terminal.backspace_sends_bs = v)} /> Backsteg skickar ^H</label>
            </div>
            <div class="checks" data-testid="edit-emulation-advanced">
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.bell_audible ?? true, (v) => (conn.terminal.bell_audible = v)} data-testid="edit-bell-audible" /> Ljudsignal</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.bell_visual ?? false, (v) => (conn.terminal.bell_visual = v)} data-testid="edit-bell-visual" /> Blinkande signal</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.strip_8th_bit ?? false, (v) => (conn.terminal.strip_8th_bit = v)} data-testid="edit-strip-8th-bit" /> Ta bort åttonde biten</label>
              <label class="check">Visa tabb som <input class="input mono" style="width: 70px" bind:value={() => conn.terminal.tab_display ?? "", (v) => (conn.terminal.tab_display = v || null)} data-testid="edit-tab-display" /></label>
            </div>
            <div class="checks">
              <span class="label">Lägesväxling från servern</span>
              {#each MODE_SWITCHES as [key, label] (key)}
                <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.mode_switch?.[key] ?? true, (v) => (conn.terminal.mode_switch = { ...MODES_ON, ...conn.terminal.mode_switch, [key]: v })} data-testid="edit-mode-{key}" /> {label}</label>
              {/each}
            </div>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-ab">Svar på ENQ (Answerback)</label>
                <input id="{tab.key}-ab" class="input mono" bind:value={() => conn.terminal.answerback ?? "", (v) => (conn.terminal.answerback = v || null)} />
              </div>
              <div class="field">
                <label for="{tab.key}-idle">Anti-idle: skicka</label>
                <input id="{tab.key}-idle" class="input mono" bind:value={() => conn.terminal.anti_idle ?? "", (v) => (conn.terminal.anti_idle = v || null)} placeholder="\r" />
              </div>
              <div class="field">
                <label for="{tab.key}-idles">var … sekund</label>
                <input id="{tab.key}-idles" class="input" type="number" min="0" bind:value={() => conn.terminal.anti_idle_interval ?? 0, (v) => (conn.terminal.anti_idle_interval = Number(v) || 0)} />
              </div>
            </div>
            <div class="checks">
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.auto_reconnect ?? false, (v) => (conn.terminal.auto_reconnect = v)} data-testid="edit-auto-reconnect" /> Återanslut automatiskt</label>
              <label class="check">efter <input class="input" style="width: 70px" type="number" min="0" bind:value={() => conn.terminal.reconnect_interval ?? 0, (v) => (conn.terminal.reconnect_interval = Number(v) || 0)} /> s</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.close_on_disconnect ?? false, (v) => (conn.terminal.close_on_disconnect = v)} data-testid="edit-close-on-disconnect" /> Stäng fliken vid frånkoppling</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.clear_on_disconnect ?? false, (v) => (conn.terminal.clear_on_disconnect = v)} data-testid="edit-clear-on-disconnect" /> Töm skärmen vid frånkoppling</label>
            </div>
            <div class="field">
              <span class="label">Nyckelordsmarkering <span class="faint">– ord eller reguljära uttryck som markeras i terminalen</span></span>
              <div class="rows" style:--grid="minmax(0, 1.6fr) 90px 110px 32px">
                {#each conn.terminal.keywords ?? [] as k, i (i)}
                  <div class="row">
                    <input class="input mono" bind:value={k.text} placeholder="error" aria-label="Nyckelord" data-testid="keyword-text-{i}" />
                    <label class="check"><input type="checkbox" bind:checked={k.regex} /> Regex</label>
                    <input class="input" type="color" value={k.color ?? "#f5b544"} aria-label="Färg" oninput={(e) => (k.color = e.currentTarget.value)} />
                    <button type="button" class="btn ghost icon" aria-label="Ta bort" onclick={() => conn.terminal.keywords?.splice(i, 1)}><Trash2 size={15} /></button>
                  </div>
                {/each}
              </div>
              <div class="split">
                <button type="button" class="btn sm" data-testid="keyword-add" onclick={() => (conn.terminal.keywords = [...(conn.terminal.keywords ?? []), { text: "", regex: false, color: null }])}><Plus size={14} /> Lägg till nyckelord</button>
                <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.keywords_match_case ?? false, (v) => (conn.terminal.keywords_match_case = v)} /> Skiftlägeskänsligt</label>
              </div>
            </div>
            <div class="checks">
              <span class="label">Logg</span>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.log_overwrite ?? false, (v) => (conn.terminal.log_overwrite = v)} /> Skriv över</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.log_raw ?? false, (v) => (conn.terminal.log_raw = v)} /> Rålogg</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.log_new_at_midnight ?? false, (v) => (conn.terminal.log_new_at_midnight = v)} /> Ny fil vid midnatt</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.terminal.log_only_custom ?? false, (v) => (conn.terminal.log_only_custom = v)} /> Bara egen text</label>
            </div>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-lc">Vid anslutning</label>
                <input id="{tab.key}-lc" class="input mono" bind:value={() => conn.terminal.log_on_connect ?? "", (v) => (conn.terminal.log_on_connect = v || null)} placeholder="--- %S ansluten %Y-%M-%D %h:%m ---" />
              </div>
              <div class="field">
                <label for="{tab.key}-ld">Vid frånkoppling</label>
                <input id="{tab.key}-ld" class="input mono" bind:value={() => conn.terminal.log_on_disconnect ?? "", (v) => (conn.terminal.log_on_disconnect = v || null)} />
              </div>
              <div class="field">
                <label for="{tab.key}-le">På varje rad</label>
                <input id="{tab.key}-le" class="input mono" bind:value={() => conn.terminal.log_each_line ?? "", (v) => (conn.terminal.log_each_line = v || null)} placeholder="%h:%m:%s.%t " />
              </div>
            </div>
            <span class="help"><span class="mono">%H</span> värd · <span class="mono">%S</span> session · <span class="mono">%P</span> port · <span class="mono">%F</span> mapp · <span class="mono">%Y %y %M %D %h %m %s %t</span> tid · <span class="mono">%e</span> radbrytning · <span class="mono">%%</span> · <span class="mono">%APPDATA%</span> m.fl.</span>
          </section>
        {/if}

        {#if p === "Ssh1"}
          <!-- SSH1 är osäkert; varna. -->
          <section class="card insecure" data-testid="edit-ssh1-warning">
            <h2>SSH1 – osäkert protokoll</h2>
            <p class="help">SSH1 har ingen riktig integritetskontroll (CRC-32 i stället för MAC) och kända attacker. Använd det bara mot gammal utrustning som saknar SSH2. Lösenord eller RSA-nyckel (identitetsfil); chiffer 3DES eller Blowfish.</p>
            <div class="form-row" style:--cols="2">
              <div class="field">
                <label for="{tab.key}-ssh1c">Chiffer</label>
                <select id="{tab.key}-ssh1c" class="input" data-testid="edit-ssh1-cipher" value={conn.ssh.ciphers?.[0] ?? "3des"} onchange={(e) => (conn.ssh.ciphers = [e.currentTarget.value])}>
                  <option value="3des">3DES</option>
                  <option value="blowfish">Blowfish</option>
                </select>
              </div>
            </div>
          </section>
        {/if}

        {#if p === "Ssh"}
          <section class="card" data-testid="edit-securecrt-ssh">
            <h2>SSH2 – avancerat</h2>
            <div class="checks">
              <label class="check"><input type="checkbox" bind:checked={() => conn.ssh.agent_auth ?? false, (v) => (conn.ssh.agent_auth = v)} /> Logga in med SSH-agenten</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.ssh.agent_forwarding ?? false, (v) => (conn.ssh.agent_forwarding = v)} /> Vidarebefordra agenten</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.ssh.x11_forwarding ?? false, (v) => (conn.ssh.x11_forwarding = v)} data-testid="edit-x11" /> Vidarebefordra X11</label>
              <label class="check"><input type="checkbox" bind:checked={() => conn.ssh.no_shell ?? false, (v) => (conn.ssh.no_shell = v)} /> Inget skal (bara portforward)</label>
            </div>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-x11d">X-server</label>
                <input id="{tab.key}-x11d" class="input mono" bind:value={() => conn.ssh.x11_display ?? "", (v) => (conn.ssh.x11_display = v || null)} placeholder="localhost:0" />
              </div>
              <div class="field">
                <label for="{tab.key}-bind">Portforward lyssnar på</label>
                <input id="{tab.key}-bind" class="input mono" bind:value={() => conn.ssh.forward_bind_address ?? "", (v) => (conn.ssh.forward_bind_address = v || null)} placeholder="127.0.0.1 (0.0.0.0 = andra datorer)" />
              </div>
              <div class="field">
                <label for="{tab.key}-ka">Keepalive (s)</label>
                <input id="{tab.key}-ka" class="input" type="number" min="0" bind:value={() => conn.ssh.keepalive_interval ?? 0, (v) => (conn.ssh.keepalive_interval = Number(v) || 0)} />
              </div>
            </div>
            <div class="form-row">
              {#each [["ciphers", "Chiffer", "aes256-gcm@openssh.com, aes256-ctr"], ["macs", "MAC", "hmac-sha2-256-etm@openssh.com"], ["kex", "Nyckelutbyte", "curve25519-sha256"], ["host_key_algorithms", "Värdnyckelalgoritmer", "ssh-ed25519, rsa-sha2-512"]] as [key, label, ph] (key)}
                <div class="field">
                  <label for="{tab.key}-{key}">{label}</label>
                  <input
                    id="{tab.key}-{key}"
                    class="input mono"
                    placeholder="{ph} (tomt = standard)"
                    value={((conn.ssh as unknown as Record<string, unknown>)[key] as string[] | undefined)?.join(", ") ?? ""}
                    oninput={(e) => ((conn.ssh as unknown as Record<string, unknown>)[key] = e.currentTarget.value.split(",").map((x) => x.trim()).filter(Boolean))}
                  />
                </div>
              {/each}
            </div>
            <!-- Filter för port- och omvänd forward samt program per lokal forward. -->
            <div class="form-row" style:--cols="2">
              <div class="field">
                <label for="{tab.key}-pff">Portforward-filter</label>
                <input id="{tab.key}-pff" class="input mono" data-testid="edit-forward-filter" bind:value={() => conn.ssh.forward_filter ?? "", (v) => (conn.ssh.forward_filter = v.trim() || null)} placeholder="allow,127.0.0.1,0 deny,0.0.0.0/0.0.0.0,0 (tomt = inget filter)" />
              </div>
              <div class="field">
                <label for="{tab.key}-rff">Filter för fjärrforward</label>
                <input id="{tab.key}-rff" class="input mono" data-testid="edit-reverse-filter" bind:value={() => conn.ssh.reverse_forward_filter ?? "", (v) => (conn.ssh.reverse_forward_filter = v.trim() || null)} placeholder="allow,127.0.0.1 deny,0.0.0.0/0" />
              </div>
            </div>
            <div class="form-row" style:--cols="2">
              <div class="field">
                <label for="{tab.key}-p11">PKCS #11-bibliotek (smartkort/token)</label>
                <input id="{tab.key}-p11" class="input mono" data-testid="edit-pkcs11" bind:value={() => conn.ssh.pkcs11_provider ?? "", (v) => (conn.ssh.pkcs11_provider = v.trim() || null)} placeholder="C:\Windows\System32\…-pkcs11.dll (PIN frågas vid anslutning)" />
              </div>
              <div class="field">
                <label for="{tab.key}-ksel">Välj nyckel/certifikat</label>
                <input id="{tab.key}-ksel" class="input mono" data-testid="edit-key-selector" bind:value={() => conn.ssh.key_selector ?? "", (v) => (conn.ssh.key_selector = v.trim() || null)} placeholder="etikett, CKA_ID, tumavtryck eller ämne (tomt = alla)" />
              </div>
            </div>
            <div class="checks">
              <label class="check"><input type="checkbox" data-testid="edit-capi" bind:checked={() => conn.ssh.capi_store ?? false, (v) => (conn.ssh.capi_store = v)} /> Certifikat i Windows personliga arkiv (CAPI)</label>
              <label class="check"><input type="checkbox" data-testid="edit-x509" bind:checked={() => conn.ssh.x509 ?? false, (v) => (conn.ssh.x509 = v)} /> Skicka certifikatet (X.509, RFC 6187) i stället för rå nyckel</label>
            </div>
            <!-- Autentiseringsmetoden GSSAPI och dess egenskaper (metod, delegering, SPN). -->
            <div class="checks">
              <label class="check"><input type="checkbox" data-testid="edit-gssapi" bind:checked={() => conn.ssh.gssapi ?? false, (v) => (conn.ssh.gssapi = v)} /> GSSAPI/Kerberos (gssapi-with-mic)</label>
            </div>
            {#if conn.ssh.gssapi}
              <div class="form-row" style:--cols="3" data-testid="edit-gssapi-options">
                <div class="field">
                  <label for="{tab.key}-gssm">GSSAPI-metod</label>
                  <select id="{tab.key}-gssm" class="input" data-testid="edit-gssapi-method" value={conn.ssh.gssapi_method ?? "auto"} onchange={(e) => (conn.ssh.gssapi_method = e.currentTarget.value === "auto" ? null : e.currentTarget.value)}>
                    <option value="auto">Automatisk (Windows SSPI, sedan inbyggd Kerberos)</option>
                    <option value="sspi">MS Kerberos (Windows SSPI)</option>
                    <option value="builtin">Inbyggd Kerberos (med KDC-adress)</option>
                  </select>
                </div>
                <div class="field">
                  <label for="{tab.key}-gssd">Delegering</label>
                  <select id="{tab.key}-gssd" class="input" data-testid="edit-gssapi-delegation" value={conn.ssh.gssapi_delegation ?? "none"} onchange={(e) => (conn.ssh.gssapi_delegation = e.currentTarget.value === "none" ? null : e.currentTarget.value)}>
                    <option value="none">Ingen</option>
                    <option value="limited">Begränsad</option>
                    <option value="full">Full</option>
                  </select>
                </div>
                <div class="field">
                  <label for="{tab.key}-gsss">SPN</label>
                  <input id="{tab.key}-gsss" class="input mono" data-testid="edit-gssapi-spn" bind:value={() => conn.ssh.gssapi_spn ?? "", (v) => (conn.ssh.gssapi_spn = v.trim() || null)} placeholder="host@$(HOST) (tomt = standard)" />
                </div>
              </div>
              <div class="checks">
                <label class="check"><input type="checkbox" data-testid="edit-gssapi-keyex" bind:checked={() => conn.ssh.gssapi_keyex ?? false, (v) => (conn.ssh.gssapi_keyex = v)} /> Kerberos-nyckelutbyte (gss-*-nyckelutbyte och gssapi-keyex)</label>
              </div>
              <div class="form-row" style:--cols="2">
                <div class="field">
                  <label for="{tab.key}-gssp">Kerberos-principal</label>
                  <input id="{tab.key}-gssp" class="input mono" data-testid="edit-gssapi-principal" bind:value={() => conn.ssh.gssapi_principal ?? "", (v) => (conn.ssh.gssapi_principal = v.trim() || null)} placeholder="användare@REALM med sessionens lösenord (tomt = inloggad Windows-användare)" />
                </div>
                <div class="field">
                  <label for="{tab.key}-gssk">KDC (datorer utanför domänen)</label>
                  <input id="{tab.key}-gssk" class="input mono" data-testid="edit-gssapi-kdc" bind:value={() => conn.ssh.gssapi_kdc ?? "", (v) => (conn.ssh.gssapi_kdc = v.trim() || null)} placeholder="kdc.example.com:88 eller udp://… (tomt = Windows hittar KDC:n)" />
                </div>
              </div>
            {/if}
            <div class="form-row" style:--cols="2">
              <div class="field">
                <label for="{tab.key}-hca">CA för serverns X.509-värdcertifikat</label>
                <input id="{tab.key}-hca" class="input mono" data-testid="edit-host-ca" bind:value={() => conn.ssh.host_ca_file ?? "", (v) => (conn.ssh.host_ca_file = v.trim() || null)} placeholder="ca.pem (tomt = global CA eller kända värdar)" />
              </div>
            </div>
            {#each conn.ssh.forward_applications ?? [] as a, i (i)}
              <div class="form-row" style:--cols="4" data-testid="edit-forward-app">
                <div class="field">
                  <label for="{tab.key}-fap{i}">Lokal port</label>
                  <input id="{tab.key}-fap{i}" class="input" type="number" min="0" bind:value={a.port} />
                </div>
                <div class="field">
                  <label for="{tab.key}-faa{i}">Program som startas</label>
                  <input id="{tab.key}-faa{i}" class="input mono" bind:value={a.application} placeholder="C:\Program Files\…\program.exe" />
                </div>
                <div class="field">
                  <label for="{tab.key}-far{i}">Argument (%PORT% = porten)</label>
                  <input id="{tab.key}-far{i}" class="input mono" bind:value={() => a.arguments ?? "", (v) => (a.arguments = v || null)} />
                </div>
                <div class="field"><button type="button" class="btn ghost icon" aria-label="Ta bort" onclick={() => conn.ssh.forward_applications?.splice(i, 1)}><Trash2 size={15} /></button></div>
              </div>
            {/each}
            <div><button type="button" class="btn sm" onclick={() => (conn.ssh.forward_applications = [...(conn.ssh.forward_applications ?? []), { port: 8080, application: "", arguments: null }])}><Plus size={14} /> Program med portforward</button></div>
          </section>
        {/if}

        {#if p === "TelnetTls" || p === "Telnet"}
          <section class="card" data-testid="edit-telnet-tls">
            <h2>{p === "Telnet" ? "Telnet" : "Telnet/TLS"}</h2>
            <div class="checks">
              <label class="check"><input type="checkbox" data-testid="edit-lflow" bind:checked={() => conn.telnet_lflow ?? true, (v) => (conn.telnet_lflow = v ? null : false)} /> Will LFLOW (lokal flödeskontroll)</label>
              <label class="check"><input type="checkbox" data-testid="edit-ntlm" bind:checked={() => conn.telnet_ntlm ?? true, (v) => (conn.telnet_ntlm = v ? null : false)} /> NTLM-inloggning (Windows-autentisering, MS-TNAP)</label>
            </div>
            {#if p === "TelnetTls"}
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-tlsv">Certifikatkontroll</label>
                <select id="{tab.key}-tlsv" class="input" data-testid="edit-tls-validation" value={conn.tls_validation ?? "standard"} onchange={(e) => (conn.tls_validation = e.currentTarget.value === "standard" ? null : e.currentTarget.value)}>
                  <option value="standard">Standard (betrodda certifikat)</option>
                  <option value="manual">Manuell (fråga)</option>
                  <option value="disabled">Av</option>
                </select>
              </div>
            </div>
            {/if}
          </section>
        {/if}

        {#if ["Ssh", "Telnet", "TelnetTls", "Raw", "Rlogin"].includes(p)}
          <section class="card" data-testid="edit-proxy">
            <h2>Proxy <span class="faint">(brandvägg)</span></h2>
            <div class="form-row" style:--cols="4">
              <div class="field">
                <label for="{tab.key}-pk">Typ</label>
                <select id="{tab.key}-pk" class="input" value={conn.proxy?.kind ?? ""} onchange={(e) => (conn.proxy = e.currentTarget.value ? { kind: e.currentTarget.value, host: conn.proxy?.host ?? "", port: conn.proxy?.port ?? 1080, username: conn.proxy?.username ?? null, protected_password: conn.proxy?.protected_password ?? null } : null)}>
                  <option value="">(ingen)</option><option value="socks5">SOCKS5</option><option value="socks4">SOCKS4/4a</option><option value="http">HTTP CONNECT</option>
                </select>
              </div>
              {#if conn.proxy}
                <div class="field">
                  <label for="{tab.key}-ph">Värd</label>
                  <input id="{tab.key}-ph" class="input mono" bind:value={conn.proxy.host} />
                </div>
                <div class="field">
                  <label for="{tab.key}-pp">Port</label>
                  <input id="{tab.key}-pp" class="input" type="number" bind:value={conn.proxy.port} />
                </div>
                <div class="field">
                  <label for="{tab.key}-pu">Användare</label>
                  <input id="{tab.key}-pu" class="input" bind:value={() => conn.proxy?.username ?? "", (v) => conn.proxy && (conn.proxy.username = v || null)} />
                </div>
              {/if}
            </div>
          </section>
        {/if}

        </fieldset>

        {#if !isFolder}
          <section class="card" data-testid="edit-extras">
            <h2>Nätverk och egna fält</h2>
            <fieldset class="fs" disabled={!canSettings}>
            <div class="form-row">
              <div class="field">
                <label for="{tab.key}-ip">IP-adress</label>
                <input id="{tab.key}-ip" class="input mono" bind:value={() => conn.ip_address ?? "", (v) => (conn.ip_address = v || null)} placeholder="t.ex. 10.0.0.5" spellcheck="false" data-testid="edit-ip" />
              </div>
              <div class="field">
                <label for="{tab.key}-mac">MAC-adress</label>
                <input id="{tab.key}-mac" class="input mono" bind:value={() => conn.mac_address ?? "", (v) => (conn.mac_address = v || null)} placeholder="00-11-22-33-44-55" spellcheck="false" data-testid="edit-mac" />
              </div>
            </div>
            <div class="form-row" style:--cols="3">
              <div class="field">
                <label for="{tab.key}-c1">Eget fält 1</label>
                <input id="{tab.key}-c1" class="input" bind:value={() => conn.custom1 ?? "", (v) => (conn.custom1 = v || null)} data-testid="edit-custom1" />
              </div>
              <div class="field">
                <label for="{tab.key}-c2">Eget fält 2</label>
                <input id="{tab.key}-c2" class="input" bind:value={() => conn.custom2 ?? "", (v) => (conn.custom2 = v || null)} data-testid="edit-custom2" />
              </div>
              <div class="field">
                <label for="{tab.key}-c3">Eget fält 3</label>
                <input id="{tab.key}-c3" class="input" bind:value={() => conn.custom3 ?? "", (v) => (conn.custom3 = v || null)} data-testid="edit-custom3" />
              </div>
            </div>
            </fieldset>
            <p class="help">IP-adress, MAC-adress och egna fält (<span class="mono">%IpAddress%</span>, <span class="mono">%MacAddress%</span>, <span class="mono">%Custom1%</span>–<span class="mono">%Custom3%</span>). MAC-adressen används av Wake-on-LAN och IP-adressen av ”Anslut till IP-adress” i trädets meny. Hör till målet och är gemensamma för alla användare.</p>
          </section>
        {/if}

        <section class="card">
          <h2>{isFolder ? "Program" : "Program och övrigt"}</h2>
          <div class="form-row">
            <div class="field">
              <label for="{tab.key}-pre">Program före anslutning</label>
              <select id="{tab.key}-pre" class="input" bind:value={conn.pre_start_app} disabled={!appsEditable} data-testid="edit-pre-app">
                <option value={null}>(inget)</option>
                {#each options?.applications ?? [] as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
              </select>
            </div>
            <div class="field">
              <label for="{tab.key}-post">Program efter anslutning</label>
              <select id="{tab.key}-post" class="input" bind:value={conn.post_start_app} disabled={!appsEditable} data-testid="edit-post-app">
                <option value={null}>(inget)</option>
                {#each options?.applications ?? [] as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
              </select>
            </div>
          </div>
          {#if options && options.applications.length === 0}
            <p class="help">Inga externa program i miljön. <button type="button" class="link" onclick={() => data.edit({ create: "application", parent: null })}><AppWindow size={12} /> Skapa ett</button></p>
          {/if}
          {#if !isFolder}
            <div class="field">
              <label for="{tab.key}-ext">Externt id</label>
              <input id="{tab.key}-ext" class="input mono" bind:value={externalId} disabled={!canProps} placeholder="används som %ExternalId%" />
            </div>
          {/if}
        </section>
        </fieldset>
      {/if}

      {#if kind === "credential"}
        <section class="card">
          <h2>Inloggning</h2>
          {#if !canSettings}
            <p class="help denied" data-testid="edit-settings-denied"><Lock size={12} /> Inloggningsuppgiften är skrivskyddad: miljön kräver behörigheten _Edit_ på objektet.</p>
          {/if}
          <fieldset class="fs" disabled={!canSettings} data-testid="edit-settings">
          <div class="form-row">
            <div class="field">
              <label for="{tab.key}-cu">Användare</label>
              <input id="{tab.key}-cu" class="input" bind:value={cred.username} data-testid="cred-username" />
            </div>
            <div class="field">
              <label for="{tab.key}-cd">Domän</label>
              <input id="{tab.key}-cd" class="input" bind:value={cred.domain} placeholder="valfri" data-testid="cred-domain" />
            </div>
          </div>
          <div class="field">
            <label for="{tab.key}-cp">Lösenord</label>
            <input id="{tab.key}-cp" class="input" type="password" bind:value={password} disabled={clearPassword}
              placeholder={cred.hasPassword ? "•••••••• (sparat – lämna tomt för att behålla)" : "inget sparat"} data-testid="cred-password" />
            <span class="help">Lösenordet skyddas med Windows DPAPI för din användare och kan bara läsas på den här datorn.</span>
          </div>
          <div class="checks col">
            {#if cred.hasPassword}<label class="check"><input type="checkbox" bind:checked={clearPassword} /> Ta bort det sparade lösenordet</label>{/if}
            <label class="check"><input type="checkbox" bind:checked={cred.alwaysPrompt} data-testid="cred-always-prompt" /> Fråga alltid efter lösenord</label>
          </div>
          <div class="form-row" style:--cols="3">
            {#each [0, 1, 2] as i (i)}
              <div class="field">
                <label for="{tab.key}-cc{i}">Eget fält {i + 1}</label>
                <input id="{tab.key}-cc{i}" class="input" bind:value={cred.custom[i]} data-testid="cred-custom{i + 1}" />
              </div>
            {/each}
          </div>
          <p class="help">Egna fält på inloggningsuppgiften (<span class="mono">%CustomCred1%</span>–<span class="mono">%CustomCred3%</span>).</p>
          </fieldset>
          {#if !isNew && cred.hasPassword}
            <div class="pwd-actions">
              <button type="button" class="btn sm" onclick={reveal} disabled={!(rights?.revealPassword ?? true)} data-testid="cred-reveal"
                title={rights?.revealPassword ? "Visa det sparade lösenordet" : "Kräver den globala behörigheten ShowHidePublicPwd för delade inloggningsuppgifter"}>
                {#if revealed !== null}<EyeOff size={13} /> Dölj{:else}<Eye size={13} /> Visa lösenord{/if}
              </button>
              <button type="button" class="btn sm" onclick={copyPassword} disabled={!(rights?.copyPassword ?? true)} data-testid="cred-copy"
                title={rights?.copyPassword ? "Kopiera det sparade lösenordet till urklipp" : "Kräver miljöinställningen AllowParsingPublicPwd och den globala behörigheten AllowCopyPublicPwd för delade inloggningsuppgifter"}>
                <Copy size={13} /> Kopiera lösenord
              </button>
              {#if revealed !== null}<code class="revealed" data-testid="cred-revealed">{revealed}</code>{/if}
            </div>
            {#if restricted && !isPrivate && !(rights?.revealPassword ?? true)}
              <p class="help denied" data-testid="cred-reveal-denied"><Lock size={12} /> Lösenordet i en delad inloggningsuppgift kan bara visas med behörigheten ShowHidePublicPwd{rights?.settings ? "" : " (och _Edit_)"}.</p>
            {/if}
          {/if}
        </section>
      {/if}

      {#if kind === "keyfile"}
        <section class="card" data-testid="edit-keyfile">
          <h2><FileKey size={15} /> Nyckelfil</h2>
          {#if !canSettings}
            <p class="help denied" data-testid="edit-settings-denied"><Lock size={12} /> Nyckelfilen är skrivskyddad: miljön kräver behörigheten _Edit_ på objektet.</p>
          {/if}
          <fieldset class="fs" disabled={!canSettings} data-testid="edit-settings">
          <div class="field">
            <label for="{tab.key}-kfn">Filnamn</label>
            <div class="inline">
              <input id="{tab.key}-kfn" class="input mono" bind:value={keyf.filename} placeholder="C:\Users\du\.ssh\id_ed25519" spellcheck="false" data-testid="key-filename" />
              <button type="button" class="btn" onclick={importKeyFile} data-testid="key-import"><Upload size={14} /> Läs in fil…</button>
            </div>
            <span class="help">Filen läses in och nyckeln sparas i miljön. Filnamnet används bara när ingen privat nyckel är inklistrad.</span>
          </div>
          <div class="form-row" style:--cols="2">
            <div class="field">
              <label for="{tab.key}-kfu">Användare</label>
              <input id="{tab.key}-kfu" class="input" bind:value={keyf.username} placeholder="när anslutningen saknar användare" data-testid="key-username" />
            </div>
            <div class="field">
              <label for="{tab.key}-kfp">Lösenfras</label>
              <input id="{tab.key}-kfp" class="input" type="password" bind:value={passphrase} disabled={clearPassphrase}
                placeholder={keyf.hasPassphrase ? "•••••••• (sparad – lämna tomt för att behålla)" : "ingen"} data-testid="key-passphrase" />
            </div>
          </div>
          {#if keyf.hasPassphrase}<label class="check"><input type="checkbox" bind:checked={clearPassphrase} data-testid="key-clear-passphrase" /> Ta bort lösenfrasen</label>{/if}
          <p class="help">I Rocket-miljöer sparas lösenfrasen i miljöformatets eget fält (i klartext inuti den krypterade miljön); i Remotish lokala miljöer skyddas den med Windows DPAPI.</p>
          <div class="field">
            <label for="{tab.key}-kfk">Privat nyckel</label>
            <textarea id="{tab.key}-kfk" class="input mono" rows="6" bind:value={keyf.privateKey} spellcheck="false" placeholder="-----BEGIN OPENSSH PRIVATE KEY-----" data-testid="key-private"></textarea>
          </div>
          <div class="field">
            <label for="{tab.key}-kfpub">Publik nyckel</label>
            <textarea id="{tab.key}-kfpub" class="input mono" rows="2" bind:value={keyf.publicKey} spellcheck="false" placeholder="ssh-ed25519 AAAA…" data-testid="key-public"></textarea>
          </div>
          </fieldset>
        </section>
      {/if}

      {#if kind === "application"}
        <fieldset class="fs" disabled={!canSettings} data-testid="edit-settings">
        {#if !canSettings}
          <p class="help denied" data-testid="edit-settings-denied"><Lock size={12} /> Programmet är skrivskyddat: miljön kräver behörigheten _Edit_ på objektet.</p>
        {/if}
        <section class="card">
          <h2>Program</h2>
          <div class="field">
            <label for="{tab.key}-af">Program</label>
            <PathField id="{tab.key}-af" bind:value={ext.Filename} placeholder="C:\Windows\System32\cmd.exe" testid="app-filename" pick={{ title: "Välj program", filters: [["Program", ["exe", "cmd", "bat", "ps1"]]] }} />
          </div>
          <div class="field">
            <label for="{tab.key}-aa">Argument</label>
            <input id="{tab.key}-aa" class="input mono" bind:value={ext.Arguments} placeholder="/v %ComputerName%" spellcheck="false" data-testid="app-args" />
            <div class="vars" aria-label="Variabler">
              {#each VARIABLES as [v, label] (v)}
                <button type="button" class="var" title={label || v} onclick={() => insertVariable(v)}>{v}</button>
              {/each}
              {#each options?.variables ?? [] as v (v)}
                <button type="button" class="var custom" title="Miljövariabel" onclick={() => insertVariable(`%CUSTOM_${v}%`)}>%CUSTOM_{v}%</button>
              {/each}
            </div>
            <span class="help">Klicka för att infoga. Variablerna fylls i från anslutningen när programmet körs före/efter en anslutning; fristående körning har bara namn, miljö- och lokala variabler.</span>
          </div>
          <div class="field">
            <label for="{tab.key}-aw">Arbetskatalog</label>
            <PathField id="{tab.key}-aw" bind:value={ext.WorkingDir} pick={{ title: "Arbetskatalog", mode: "folder" }} />
          </div>
          <div class="field">
            <label for="{tab.key}-ai">Standard in</label>
            <textarea id="{tab.key}-ai" class="input mono" rows="2" bind:value={ext.StdIn} placeholder="text som skickas till programmet"></textarea>
          </div>
          <div class="split">
            <label class="check"><input type="checkbox" bind:checked={ext.WaitForExit} data-testid="app-wait" /> Vänta tills programmet avslutats</label>
            <div class="inline small">
              <input class="input" type="number" min="1" max="3600" bind:value={ext.MaxWaitTimeExit} disabled={!ext.WaitForExit} aria-label="Längsta väntetid" />
              <span class="faint">sekunder</span>
            </div>
          </div>
        </section>
        </fieldset>
      {/if}

      {#if notice}<div class="form-ok">{notice}</div>{/if}
      {#if error}<div class="form-error" role="alert" data-testid="edit-error"><TriangleAlert size={15} /> {error}</div>{/if}
      <button type="submit" hidden aria-hidden="true"></button>
    </form>

    {#if id}
      <aside class="aside">
        {#key infoKey}<ItemInfo {id} />{/key}
      </aside>
    {/if}
  </div>
</div>

<style>
  .usage-row {
    display: grid;
    grid-template-columns: 170px auto auto minmax(0, 1fr);
    gap: 10px;
    align-items: center;
    padding: 4px 0;
  }
  .u-label {
    font-weight: 500;
  }
  .u-src {
    color: var(--text-dim, #888);
    font-size: 12px;
  }
  .u-src.personal {
    color: var(--accent, #4a8);
  }
  @media (max-width: 720px) {
    .usage-row {
      grid-template-columns: 1fr;
    }
  }
  .fs {
    display: contents;
    border: 0;
    margin: 0;
    padding: 0;
    min-width: 0;
  }
  .help.denied {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--warning);
  }
  .private-row,
  .pwd-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 2px 10px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent);
    font-size: var(--text-xs);
  }
  .revealed {
    font-family: var(--font-mono);
    padding: 2px 8px;
    border-radius: var(--radius-sm);
    background: var(--surface-hover);
  }
  .editor {
    height: 100%;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .top {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 18px 28px 16px;
    border-bottom: 1px solid var(--border);
    background: var(--bg-elevated);
  }
  .badge {
    display: grid;
    place-items: center;
    width: 42px;
    height: 42px;
    border-radius: var(--radius-md);
    background: var(--bg-sunken);
    border: 1px solid var(--border);
    flex: none;
  }
  .title {
    flex: 1;
    min-width: 0;
  }
  h1 {
    margin: 0;
    font: 600 var(--text-xl) / 1.2 var(--font-display);
    letter-spacing: -0.01em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .crumbs {
    font-size: var(--text-xs);
    color: var(--text-faint);
    margin-top: 2px;
  }
  .dirty {
    margin-left: 8px;
    color: var(--warning);
  }
  .actions {
    display: flex;
    gap: 8px;
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    gap: 24px;
    align-items: flex-start;
    padding: 24px 28px 48px;
    container-type: inline-size;
  }
  .form {
    flex: 1;
    min-width: 0;
    max-width: 820px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .aside {
    width: 300px;
    flex: none;
    position: sticky;
    top: 0;
  }
  @container (max-width: 860px) {
    .aside {
      display: none;
    }
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 18px 20px 20px;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-elevated);
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    font: 600 var(--text-xs) var(--font-ui);
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-faint);
  }
  .card p {
    margin: 0;
  }
  .span2 {
    grid-column: span 2;
  }
  .span3 {
    grid-column: span 3;
  }
  .protocols button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .inline {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .inline .btn {
    flex: none;
    height: 34px;
    width: 34px;
  }
  .inline.small .input {
    width: 90px;
  }
  .checks {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 20px;
  }
  .checks.col {
    flex-direction: column;
    align-items: flex-start;
  }
  .split {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .vars {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .var {
    height: 22px;
    padding: 0 7px;
    border-radius: var(--radius-xs);
    border: 1px solid var(--border);
    background: var(--bg-sunken);
    color: var(--text-muted);
    font: 11px var(--font-mono);
    cursor: pointer;
  }
  .var:hover {
    color: var(--text);
    border-color: var(--border-strong);
  }
  .var:focus-visible {
    outline: none;
    box-shadow: var(--focus);
  }
  .var.custom {
    color: var(--accent);
    border-color: var(--accent-soft);
  }
  .link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent);
    font-size: inherit;
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
  textarea.input {
    min-height: 34px;
  }
  .card.insecure {
    border-color: var(--danger);
  }
  .card.insecure h2 {
    color: var(--danger);
  }
</style>
