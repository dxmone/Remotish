<script lang="ts">
  // Filöverföring: TFTP-server (inbyggd server för nätverksutrustning) och
  // ZMODEM-mottagning (rz/sz) i terminalsessioner.
  import { onMount, tick } from "svelte";
  import { ArrowRightLeft, FolderOpen, Play, Square, Server, Trash2, Download, FolderSymlink } from "@lucide/svelte";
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

  async function stop() {
    term.tftp = await termApi.tftpStop();
  }
</script>

<div class="page" data-testid="transfer-page">
  <header>
    <div class="hicon"><ArrowRightLeft size={20} /></div>
    <div>
      <h1>Filöverföring</h1>
      <p class="muted">TFTP-server för switchar och routrar, och ZMODEM (rz/sz) direkt i terminalen. SFTP öppnas från en SSH-anslutning i trädet.</p>
    </div>
  </header>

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
