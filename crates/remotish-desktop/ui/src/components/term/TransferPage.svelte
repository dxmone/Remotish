<script lang="ts">
  // Filöverföring: anslut med SFTP (sparad server med dess inloggning, eller en adress) eller
  // FTP/FTPS och skicka/ta emot filer mellan den här datorn och servern (SftpTab), TFTP-server
  // (inbyggd server för nätverksutrustning) och ZMODEM-mottagning (rz/sz) i terminalsessioner.
  import { onMount, tick } from "svelte";
  import { ArrowRightLeft, FolderOpen, Play, Square, Server, Trash2, Download, FolderSymlink, Plug, ShieldCheck, UserRound, ChevronDown } from "@lucide/svelte";
  import { api } from "../../lib/api";
  import ContextMenu, { type MenuItem } from "../ContextMenu.svelte";
  import { data } from "../../lib/data.svelte";
  import { dataApi, type ConnectAs } from "../../lib/api-data";
  import type { FtpRequest } from "../../lib/api-term";
  import { app } from "../../lib/state.svelte";
  import { term } from "../../lib/term-state.svelte";
  import { termApi, type TftpSettings } from "../../lib/api-term";
  import { errorText } from "../../lib/api";

  let { active }: { active: boolean } = $props();

  let form = $state<TftpSettings>({ root: "", port: 69, allowWrite: true, singlePort: false });
  let downloadDir = $state("");
  let busy = $state(false);
  let logEl: HTMLDivElement;

  onMount(async () => {
    term.init();
    await term.loadTftp();
    if (term.tftp) form = { ...term.tftp.settings };
    downloadDir = await termApi.downloadDir().catch(() => "");
  });

  const running = $derived(term.tftp?.running ?? null);
  const received = $derived(Object.values(term.zmodem).flatMap((z) => z.saved));

  $effect(() => {
    void term.tftp?.log.length;
    if (active) tick().then(() => logEl?.scrollTo({ top: logEl.scrollHeight }));
  });

  async function browseRoot() {
    const [p] = (await app.run(() => termApi.pick("folder", "TFTP-serverns rotmapp"))) ?? [];
    if (p) form.root = p;
  }

  async function start() {
    busy = true;
    try {
      term.tftp = await termApi.tftpStart({ ...form, port: Number(form.port) });
      app.toast(`TFTP-servern körs på ${term.tftp.running}`, "success");
    } catch (e) {
      app.toast(errorText(e), "error");
    } finally {
      busy = false;
    }
  }

  // ---------- anslut för filöverföring ----------
  type Proto = "sftp" | FtpRequest["protocol"];
  let source = $state<"saved" | "manual">(localStorage.getItem("remotish-transfer-source") === "manual" ? "manual" : "saved");
  let savedQuery = $state("");
  let savedId = $state("");
  let proto = $state<Proto>((localStorage.getItem("remotish-transfer-proto") as Proto) || "sftp");
  let host = $state("");
  let port = $state<number | null>(null);
  let user = $state("");
  let password = $state("");
  let acceptCert = $state(false);
  let connecting = $state(false);

  // Sparade servrar som går att öppna med SFTP (SSH-anslutningar och SFTP), med sina inloggningar.
  const saved = $derived(
    app
      .connections()
      .filter(({ node }) => node.protocol === "Ssh" || node.protocol === "OpenSsh" || node.protocol === "Sftp")
      .filter(({ node }) => node.rights?.read !== false),
  );
  const savedShown = $derived.by(() => {
    const q = savedQuery.trim().toLowerCase();
    return (q ? saved.filter(({ node, path }) => `${node.text} ${node.host ?? ""} ${path}`.toLowerCase().includes(q)) : saved).slice(0, 200);
  });
  const defaultPort = $derived(proto === "sftp" ? 22 : proto === "ftps-implicit" ? 990 : 21);

  function setSource(x: "saved" | "manual") {
    source = x;
    localStorage.setItem("remotish-transfer-source", x);
  }

  async function connectSaved(id = savedId) {
    if (!id) return;
    const req = await app.run(() => api.connect(id, "Sftp"));
    if (req) app.passwordRequest = req;
  }

  // "Anslut som" för den valda servern: senast använda inloggning direkt, övriga i en meny
  // (samma val som Anslut som i trädet), alltid med SFTP.
  type LastUsed = { label: string; connectAs: ConnectAs };
  let lastUsed = $state<LastUsed[]>([]);
  let asMenu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const savedNode = $derived(saved.find((r) => r.node.id === savedId)?.node ?? null);
  const canConnectAs = $derived(!!savedNode && savedNode.rights?.connectAs !== false);
  $effect(() => {
    const id = savedId;
    lastUsed = [];
    if (!id || !canConnectAs) return;
    dataApi
      .connectAsOptions(id)
      .then((o) => {
        if (savedId === id) lastUsed = o.lastUsed;
      })
      .catch(() => {});
  });
  async function connectSavedAs(ca: ConnectAs, id = savedId) {
    if (!id) return;
    const req = await app.run(() => dataApi.connectAs(id, ca, "Sftp"));
    if (req) app.passwordRequest = req;
  }
  async function openAsMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const id = savedId;
    asMenu = { x: r.left, y: r.bottom + 4, items: await data.connectAsItems(id, (ca) => connectSavedAs(ca, id), "Öppna SFTP som") };
  }

  async function connectManual() {
    const h = host.trim();
    if (!h) return;
    localStorage.setItem("remotish-transfer-proto", proto);
    connecting = true;
    try {
      if (proto === "sftp") {
        // Som snabbanslutningen: lösenordet frågas efter (och värdnyckeln kontrolleras) som vanligt.
        const u = user.trim() ? `${user.trim()}@` : "";
        await app.quickConnect(`sftp://${u}${h.includes(":") && !h.startsWith("[") ? `[${h}]` : h}${port ? `:${port}` : ""}`);
      } else {
        await app.run(() => termApi.ftpConnect({ protocol: proto as FtpRequest["protocol"], host: h, port: port || null, username: user.trim(), password, acceptInvalidCert: acceptCert }));
        password = "";
      }
    } finally {
      connecting = false;
    }
  }

  async function stop() {
    term.tftp = await termApi.tftpStop();
  }
</script>

<div class="page" data-testid="transfer-page">
  <header>
    <div class="hicon"><ArrowRightLeft size={20} /></div>
    <div>
      <h1>Filöverföring</h1>
      <p class="muted">Skicka och ta emot filer mellan den här datorn och servrar med SFTP, FTP eller FTPS. Här finns också en TFTP-server för switchar och routrar, och ZMODEM (rz/sz) direkt i terminalen.</p>
    </div>
  </header>

  <section class="card connect" data-testid="transfer-connect">
    <div class="sec-head">
      <div class="title"><Plug size={16} /><h2>Anslut för filöverföring</h2></div>
      <div class="seg" role="radiogroup" aria-label="Server">
        <button role="radio" aria-checked={source === "saved"} class:on={source === "saved"} onclick={() => setSource("saved")} data-testid="transfer-source-saved">Sparad server</button>
        <button role="radio" aria-checked={source === "manual"} class:on={source === "manual"} onclick={() => setSource("manual")} data-testid="transfer-source-manual">Ange server</button>
      </div>
    </div>
    {#if source === "saved"}
      <p class="muted small">SSH- och SFTP-servrar i miljön öppnas med SFTP. <b>Anslut</b> (eller dubbelklick) använder serverns egen inloggning, <b>som …</b> den senast använda och <b>Anslut som</b> låter dig välja en annan.</p>
      <div class="row">
        <input class="input" placeholder="Sök server…" bind:value={savedQuery} data-testid="transfer-saved-search" />
        <button class="btn" class:primary={!lastUsed.length} disabled={!savedId} title="Anslut med serverns egen inloggning" onclick={() => connectSaved()} data-testid="transfer-saved-connect"><Plug size={13} />Anslut</button>
        {#if lastUsed.length}
          <button class="btn primary as" title="Öppna SFTP med den senast använda inloggningen" onclick={() => connectSavedAs(lastUsed[0].connectAs)} data-testid="transfer-saved-connect-last"><UserRound size={13} />som <b>{lastUsed[0].label}</b></button>
        {/if}
        <button class="btn" disabled={!canConnectAs} title="Välj inloggning: senast använda, en inloggningsuppgift eller en tillfällig" onclick={openAsMenu} data-testid="transfer-saved-connect-as">Anslut som<ChevronDown size={13} /></button>
      </div>
      <div class="saved" role="listbox" aria-label="Sparade servrar" data-testid="transfer-saved-list">
        {#each savedShown as r (r.node.id)}
          <button class="srv" class:on={savedId === r.node.id} role="option" aria-selected={savedId === r.node.id} onclick={() => (savedId = r.node.id)} ondblclick={() => connectSaved(r.node.id)} data-testid="transfer-saved-item" data-id={r.node.id}>
            <span class="sn">{r.node.text}</span><span class="sp faint">{r.path}</span><span class="sh mono faint">{r.node.username ? `${r.node.username}@` : ""}{r.node.host ?? ""}</span>
          </button>
        {:else}
          <div class="empty">{saved.length ? "Ingen server matchar sökningen." : "Inga SSH- eller SFTP-servrar i miljön."}</div>
        {/each}
      </div>
      {#if asMenu}<ContextMenu {...asMenu} onclose={() => (asMenu = null)} />{/if}
    {:else}
      <div class="manual">
        <div class="field">
          <label for="xfer-proto">Protokoll</label>
          <select id="xfer-proto" class="input" bind:value={proto} data-testid="transfer-proto">
            <option value="sftp">SFTP (SSH)</option>
            <option value="ftp">FTP</option>
            <option value="ftps">FTPS (explicit TLS)</option>
            <option value="ftps-implicit">FTPS (implicit TLS)</option>
          </select>
        </div>
        <div class="field grow">
          <label for="xfer-host">Server</label>
          <input id="xfer-host" class="input mono" placeholder="server.example.se" bind:value={host} onkeydown={(e) => e.key === "Enter" && connectManual()} data-testid="transfer-host" />
        </div>
        <div class="field port">
          <label for="xfer-port">Port</label>
          <input id="xfer-port" class="input mono" type="number" min="1" max="65535" placeholder={String(defaultPort)} bind:value={port} data-testid="transfer-port" />
        </div>
        <div class="field">
          <label for="xfer-user">Användare</label>
          <input id="xfer-user" class="input" placeholder={proto === "sftp" ? "" : "anonymous"} bind:value={user} autocomplete="off" data-testid="transfer-user" />
        </div>
        {#if proto !== "sftp"}
          <div class="field">
            <label for="xfer-pass">Lösenord</label>
            <input id="xfer-pass" class="input" type="password" bind:value={password} autocomplete="off" onkeydown={(e) => e.key === "Enter" && connectManual()} data-testid="transfer-password" />
          </div>
        {/if}
      </div>
      <div class="row between">
        <div>
          {#if proto === "ftp"}
            <span class="warn small">FTP skickar lösenord och filer okrypterat. Använd FTPS eller SFTP när servern klarar det.</span>
          {:else if proto !== "sftp"}
            <label class="check"><input type="checkbox" bind:checked={acceptCert} data-testid="transfer-accept-cert" /><ShieldCheck size={13} />Godta serverns certifikat även om Windows inte litar på det (självsignerat)</label>
          {:else}
            <span class="muted small">Lösenordet frågas efter vid anslutningen, och serverns värdnyckel kontrolleras som vanligt.</span>
          {/if}
        </div>
        <button class="btn primary" disabled={!host.trim() || connecting} onclick={connectManual} data-testid="transfer-connect-btn"><Plug size={13} />Anslut</button>
      </div>
    {/if}
  </section>

  <div class="grid">
    <section class="card">
      <div class="sec-head">
        <div class="title"><Server size={16} /><h2>TFTP-server</h2></div>
        <span class="badge" class:on={!!running} data-testid="tftp-state">{running ? `Körs på ${running}` : "Stoppad"}</span>
      </div>
      <fieldset disabled={!!running}>
        <div class="field">
          <label for="tftp-root">Rotmapp</label>
          <div class="row">
            <input id="tftp-root" class="input mono" bind:value={form.root} data-testid="tftp-root" />
            <button class="btn icon" title="Välj mapp" aria-label="Välj mapp" onclick={browseRoot}><FolderOpen size={15} /></button>
          </div>
        </div>
        <div class="two">
          <div class="field">
            <label for="tftp-port">Port (UDP)</label>
            <input id="tftp-port" class="input mono" type="number" min="1" max="65535" bind:value={form.port} data-testid="tftp-port" />
          </div>
          <div class="checks">
            <label class="check"><input type="checkbox" bind:checked={form.allowWrite} data-testid="tftp-write" />Tillåt uppladdning (put)</label>
            <label class="check"><input type="checkbox" bind:checked={form.singlePort} data-testid="tftp-single" />Svara från samma port (NAT/brandvägg)</label>
          </div>
        </div>
      </fieldset>
      <div class="row end">
        {#if running}
          <button class="btn danger" onclick={stop} data-testid="tftp-stop"><Square size={13} />Stoppa</button>
        {:else}
          <button class="btn primary" disabled={busy || !form.root.trim()} onclick={start} data-testid="tftp-start"><Play size={13} />Starta</button>
        {/if}
      </div>
      <div class="sec-head small">
        <span class="label">Logg {#if term.tftp?.transfers}<span class="faint">· {term.tftp.transfers} överföringar</span>{/if}</span>
        <button class="btn ghost sm" disabled={!term.tftp?.log.length} onclick={async () => (term.tftp = await termApi.tftpClearLog())}><Trash2 size={13} />Rensa</button>
      </div>
      <div class="log mono" bind:this={logEl} data-testid="tftp-log">
        {#each term.tftp?.log ?? [] as l, i (i)}
          <div class="line {l.tone}"><span class="t">{l.time}</span><span>{l.text}</span></div>
        {:else}
          <div class="empty">Inga händelser ännu.</div>
        {/each}
      </div>
    </section>

    <section class="card">
      <div class="sec-head">
        <div class="title"><Download size={16} /><h2>ZMODEM</h2></div>
      </div>
      <p class="muted small">Kör <span class="mono">sz fil</span> på fjärrsidan för att ta emot och <span class="mono">rz</span> för att skicka. Mottagna filer hamnar i nedladdningsmappen (ändras under Inställningar).</p>
      <div class="dir">
        <span class="mono" title={downloadDir}>{downloadDir || "…"}</span>
        <button class="btn sm" disabled={!downloadDir} onclick={() => app.run(() => termApi.reveal(downloadDir))}><FolderSymlink size={13} />Öppna</button>
      </div>
      <span class="label">Mottagna i den här körningen</span>
      <div class="files">
        {#each received as f (f)}
          <button class="file mono" title="Visa i Utforskaren" onclick={() => app.run(() => termApi.reveal(f))}>{f.split(/[\\/]/).pop()}</button>
        {:else}
          <div class="empty">Inga filer ännu.</div>
        {/each}
      </div>
    </section>
  </div>
</div>

<style>
  .page {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    padding: 28px 32px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  header {
    display: flex;
    gap: 14px;
  }
  .hicon {
    display: grid;
    place-items: center;
    width: 42px;
    height: 42px;
    border-radius: 12px;
    background: linear-gradient(135deg, var(--accent-soft), color-mix(in srgb, var(--success) 14%, transparent));
    color: var(--accent);
    flex: none;
  }
  h1 {
    margin: 0;
    font: 600 var(--text-xl) var(--font-display);
  }
  header p {
    margin: 4px 0 0;
    font-size: var(--text-sm);
    max-width: 760px;
  }
  h2 {
    margin: 0;
    font-size: var(--text-md);
    font-weight: 600;
  }
  .connect {
    margin-bottom: 16px;
  }
  .seg {
    display: inline-flex;
    padding: 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
  }
  .seg button {
    height: 26px;
    padding: 0 12px;
    border: 0;
    border-radius: calc(var(--radius-sm) - 2px);
    background: none;
    color: var(--text-muted);
    font-size: var(--text-sm);
    cursor: pointer;
  }
  .seg button.on {
    background: var(--surface-active);
    color: var(--text);
  }
  .btn.as {
    max-width: 260px;
  }
  .btn.as b {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .saved {
    display: flex;
    flex-direction: column;
    max-height: 260px;
    overflow-y: auto;
    padding: 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
  }
  .srv {
    display: grid;
    grid-template-columns: minmax(0, 1.2fr) minmax(0, 1fr) minmax(0, 1fr);
    gap: 10px;
    align-items: center;
    height: 30px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--radius-sm);
    background: none;
    text-align: left;
    font-size: var(--text-sm);
    cursor: pointer;
  }
  .srv:hover {
    background: var(--surface-hover);
  }
  .srv.on {
    background: var(--accent-soft);
  }
  .srv span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .manual {
    display: grid;
    grid-template-columns: 210px minmax(160px, 1fr) 90px 150px 150px;
    gap: 10px;
    align-items: end;
  }
  .manual .field {
    min-width: 0;
  }
  .between {
    justify-content: space-between;
    align-items: center;
  }
  .warn {
    color: var(--warning);
  }
  .grid {
    display: grid;
    grid-template-columns: minmax(420px, 3fr) minmax(280px, 2fr);
    gap: 16px;
    align-items: start;
  }
  .card {
    padding: 16px;
    border-radius: var(--radius-lg);
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }
  fieldset {
    border: 0;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  fieldset:disabled {
    opacity: 0.65;
  }
  .sec-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .title {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--text-muted);
  }
  .title h2 {
    color: var(--text);
  }
  .badge {
    padding: 2px 10px;
    border-radius: 10px;
    font-size: var(--text-xs);
    font-weight: 600;
    background: var(--surface-active);
    color: var(--text-muted);
  }
  .badge.on {
    background: color-mix(in srgb, var(--success) 15%, transparent);
    color: var(--success);
  }
  .row {
    display: flex;
    gap: 6px;
  }
  .row.end {
    justify-content: flex-end;
  }
  .two {
    display: grid;
    grid-template-columns: 140px 1fr;
    gap: 16px;
    align-items: end;
  }
  .checks {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--text-sm);
  }
  .check input {
    accent-color: var(--accent);
  }
  .label {
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--text-muted);
  }
  .log {
    height: 220px;
    overflow-y: auto;
    padding: 8px 10px;
    border-radius: var(--radius-md);
    background: var(--term-bg);
    border: 1px solid var(--border);
    font-size: 12px;
    line-height: 1.6;
    user-select: text;
  }
  .line {
    display: grid;
    grid-template-columns: 64px 1fr;
    gap: 8px;
    color: var(--term-fg);
  }
  .line .t {
    color: var(--text-faint);
  }
  .line.success span:last-child {
    color: var(--success);
  }
  .line.error span:last-child {
    color: var(--danger);
  }
  .small {
    font-size: var(--text-sm);
    margin: 0;
  }
  .dir {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 8px 8px 12px;
    border-radius: var(--radius-md);
    background: var(--surface);
    border: 1px solid var(--border);
    font-size: var(--text-sm);
  }
  .dir span {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .files {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .file {
    text-align: left;
    padding: 6px 10px;
    border: 0;
    border-radius: var(--radius-sm);
    background: var(--surface);
    font-size: var(--text-xs);
    cursor: pointer;
  }
  .file:hover {
    background: var(--surface-hover);
  }
  .empty {
    font-size: var(--text-sm);
    color: var(--text-faint);
    font-family: var(--font-ui);
  }
</style>
