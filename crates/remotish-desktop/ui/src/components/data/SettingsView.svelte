<script lang="ts">
  // Inställningssidan: tema, nedladdningskatalog, var data och known_hosts ligger, och version.
  import { Sun, Moon, FolderOpen, HardDrive, ShieldCheck, Info, Database, RotateCcw } from "@lucide/svelte";
  import "./forms.css";
  import PathField from "./PathField.svelte";
  import HostKeysDialog from "./HostKeysDialog.svelte";
  import { dataApi, type ConnectionSettings, type SettingsInfo, type WolSettings } from "../../lib/api-data";
  import { crtApi } from "../../lib/api-crt";
  import { app, type Tab } from "../../lib/state.svelte";
  import { data } from "../../lib/data.svelte";
  import { term } from "../../lib/term-state.svelte";
  import { termApi, type TerminalPrefs } from "../../lib/api-term";

  // Globala terminalinställningar: mus och inklistring.
  $effect(() => {
    term.init();
  });
  async function setTermPref<K extends keyof TerminalPrefs>(k: K, v: TerminalPrefs[K]) {
    const next = { ...term.prefs, [k]: v };
    await app.run(() => termApi.setPrefs(next));
    term.prefs = next;
  }

  let { active }: { tab: Tab; active: boolean } = $props();

  // Default-session: mallen för nya anslutningar (crt_ui.rs).
  let defaultSession = $state<ConnectionSettings | null>(null);
  async function resetDefault() {
    if ((await app.run(() => crtApi.defaultSessionSet(null))) !== undefined) defaultSession = null;
  }

  // Om-rutan: länkarna öppnas i standardwebbläsaren (via Windows skal, som "Visa"-knapparna),
  // aldrig i appens webbvy.
  const WEBSITE = "https://ishstack.stcloud.se";
  const GITHUB = "https://github.com/dxmone/Remoteish";
  function openExternal(e: MouseEvent, url: string) {
    e.preventDefault();
    app.run(() => dataApi.openExternal(url));
  }

  let info = $state<SettingsInfo | null>(null);
  /** Värdnyckelhanteraren (globala SSH-värdnycklar). */
  let hostKeys = $state(false);
  let download = $state("");
  let wol = $state<WolSettings>({ method: "Standard", port: 7 });

  async function load() {
    info = (await app.run(() => dataApi.settingsInfo())) ?? null;
    download = info?.downloadDirCustom ?? "";
    wol = (await app.run(() => dataApi.wolSettings())) ?? wol;
    defaultSession = await crtApi.defaultSessionGet().catch(() => null);
  }

  async function saveWol() {
    const ok = await app.run(() => dataApi.setWolSettings($state.snapshot(wol)));
    if (ok !== undefined) app.toast("Wake-on-LAN-inställningen sparades", "success");
  }

  $effect(() => {
    if (active) load();
  });

  async function saveDownload(path: string | null) {
    const ok = await app.run(() => dataApi.setDownloadDir(path));
    if (ok !== undefined) {
      app.toast(path ? "Nedladdningskatalogen sparades" : "Standardkatalogen används", "success");
      await load();
    }
  }

  const backendLabel = { local: "Lokal Remotish-fil", "rocket-file": "Rocket-filmiljö", "rocket-sql": "Rocket-databas (SQL Server)" };
</script>

<div class="settings" data-testid="settings-view">
  <div class="inner">
    <h1>Inställningar</h1>

    <section class="card">
      <h2>Utseende</h2>
      <div class="row">
        <div class="lbl">
          <div class="name">Tema</div>
          <div class="desc">Mörkt är standard. Valet sparas på datorn.</div>
        </div>
        <div class="seg" role="radiogroup" aria-label="Tema">
          <button role="radio" aria-checked={app.theme === "dark"} class:on={app.theme === "dark"} onclick={() => app.setTheme("dark")} data-testid="theme-dark"><Moon size={14} /> Mörkt</button>
          <button role="radio" aria-checked={app.theme === "light"} class:on={app.theme === "light"} onclick={() => app.setTheme("light")} data-testid="theme-light"><Sun size={14} /> Ljust</button>
        </div>
      </div>
    </section>

    <section class="card" data-testid="settings-terminal">
      <h2>Terminal <span class="desc">(globala inställningar)</span></h2>
      <div class="row">
        <div class="lbl"><div class="name">Kopiera vid markering</div><div class="desc">Markerad text läggs direkt i urklippet.</div></div>
        <input type="checkbox" checked={term.prefs.copyOnSelect} onchange={(e) => setTermPref("copyOnSelect", e.currentTarget.checked)} data-testid="pref-copy-on-select" />
      </div>
      <div class="row">
        <div class="lbl"><div class="name">Klistra in med högerklick</div><div class="desc">Skift+högerklick visar menyn.</div></div>
        <input type="checkbox" checked={term.prefs.pasteOnRightClick} onchange={(e) => setTermPref("pasteOnRightClick", e.currentTarget.checked)} data-testid="pref-paste-right" />
      </div>
      <div class="row">
        <div class="lbl"><div class="name">Fråga vid inklistring av flera rader</div><div class="desc">Antal rader (tomt = fråga aldrig).</div></div>
        <input class="input" style="width: 90px" type="number" min="0" value={term.prefs.multilinePasteConfirm ?? ""} onchange={(e) => setTermPref("multilinePasteConfirm", e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} data-testid="pref-paste-confirm" />
      </div>
      <div class="row">
        <div class="lbl"><div class="name">Fördröjning vid inklistring</div><div class="desc">Millisekunder efter varje rad respektive tecken.</div></div>
        <span>
          <input class="input" style="width: 80px" type="number" min="0" value={term.prefs.pasteLineDelayMs} onchange={(e) => setTermPref("pasteLineDelayMs", Number(e.currentTarget.value) || 0)} data-testid="pref-line-delay" />
          <input class="input" style="width: 80px" type="number" min="0" value={term.prefs.pasteCharDelayMs} onchange={(e) => setTermPref("pasteCharDelayMs", Number(e.currentTarget.value) || 0)} data-testid="pref-char-delay" />
        </span>
      </div>
      <div class="row">
        <div class="lbl"><div class="name">Citattecken</div><div class="desc">"Klistra in som citat" i terminalens snabbmeny.</div></div>
        <span>
          <input class="input mono" style="width: 80px" value={term.prefs.quoteChars ?? '"'} onchange={(e) => setTermPref("quoteChars", e.currentTarget.value)} data-testid="pref-quote-chars" />
          <label class="check"><input type="checkbox" checked={term.prefs.quoteBetween ?? true} onchange={(e) => setTermPref("quoteBetween", e.currentTarget.checked)} data-testid="pref-quote-between" /> Texten mellan citattecknen</label>
        </span>
      </div>
    </section>

    <section class="card" data-testid="settings-default-session">
      <h2>Default-session <span class="desc">(mall för nya anslutningar)</span></h2>
      <div class="row">
        <div class="lbl">
          <div class="name">Mall för nya sessioner</div>
          <div class="desc">
            Nya anslutningar, snabbanslutningar och XML-import utgår från mallen. Delar som ärvs från mappen tar mappens värden.
            Sätt mallen med "Använd som Default-session" i trädets snabbmeny.
          </div>
        </div>
        <span data-testid="default-session-state">
          {#if defaultSession}
            {defaultSession.protocol} · {defaultSession.terminal.emulation} · {defaultSession.terminal.scrollback} rader{defaultSession.username ? ` · ${defaultSession.username}` : ""}
            <button class="btn ghost icon" title="Återställ (ingen mall)" aria-label="Återställ Default-session" data-testid="default-session-reset" onclick={resetDefault}><RotateCcw size={15} /></button>
          {:else}
            <span class="desc">Ingen mall – standardvärden</span>
          {/if}
        </span>
      </div>
    </section>

    <section class="card">
      <h2>Filer</h2>
      <div class="row col">
        <div class="lbl">
          <div class="name">Nedladdningskatalog</div>
          <div class="desc">
            Där filer från SFTP, ZMODEM och inspelningar hamnar.
            {#if info?.downloadDirFromEnv}<span class="warn">Styrs just nu av REMOTISH_DOWNLOAD_DIR.</span>{/if}
          </div>
        </div>
        <div class="dl">
          <PathField bind:value={download} placeholder={info?.downloadDir ?? ""} testid="settings-download" pick={{ title: "Välj nedladdningskatalog", mode: "folder" }} />
          <button class="btn" onclick={() => saveDownload(download.trim() || null)} data-testid="settings-download-save">Spara</button>
          {#if info?.downloadDirCustom}
            <button class="btn ghost icon" title="Återställ till Hämtade filer" aria-label="Återställ" onclick={() => saveDownload(null)}><RotateCcw size={15} /></button>
          {/if}
        </div>
        {#if info}<div class="desc">Används nu: <span class="mono">{info.downloadDir}</span></div>{/if}
      </div>
    </section>

    <section class="card" data-testid="settings-wol">
      <h2>Wake-on-LAN</h2>
      <div class="row col">
        <div class="lbl">
          <div class="name">Metod</div>
          <div class="desc">Miljöns nätverksinställning: Standard skickar det magiska paketet till multicastadresserna 224.0.0.1 och ff02::1 (port 9) från varje aktivt nätverkskort, Subnät till anslutningens adress på porten nedan.{#if wol.fromEnvironment}<span data-testid="wol-from-environment"> Inställningen hör till miljön (NetworkSettings) och sparas där.</span>{/if}</div>
        </div>
        <div class="dl">
          <div class="seg" role="radiogroup" aria-label="Metod">
            <button role="radio" aria-checked={wol.method === "Standard"} class:on={wol.method === "Standard"} onclick={() => (wol.method = "Standard")} data-testid="wol-standard">Standard</button>
            <button role="radio" aria-checked={wol.method === "Subnet"} class:on={wol.method === "Subnet"} onclick={() => (wol.method = "Subnet")} data-testid="wol-subnet">Subnät</button>
          </div>
          <input class="input mono" type="number" min="1" max="65535" bind:value={wol.port} aria-label="Port" style="width: 7rem" data-testid="wol-port" />
          <button class="btn" onclick={saveWol} data-testid="wol-save">Spara</button>
        </div>
      </div>
    </section>

    {#if info}
      <section class="card">
        <h2>Miljö och data</h2>
        <dl>
          <dt><Database size={14} /> Miljö</dt>
          <dd>
            <div>{info.environment} <span class="faint">· {backendLabel[info.backend]}</span></div>
            {#if info.environmentPath}<div class="mono small">{info.environmentPath}</div>{/if}
          </dd>
          <dd class="act"><button class="btn sm" onclick={(e) => data.showMenu(e, data.environmentMenu())}>Byt miljö</button></dd>

          <dt><HardDrive size={14} /> Datakatalog</dt>
          <dd class="mono small">{info.dataDir}</dd>
          <dd class="act"><button class="btn sm ghost" onclick={() => dataApi.reveal(info!.dataDir)}><FolderOpen size={13} /> Visa</button></dd>

          <dt><ShieldCheck size={14} /> known_hosts</dt>
          <dd>
            <div class="mono small">{info.knownHosts}</div>
            <div class="faint small" data-testid="settings-known-hosts">{info.knownHostsEntries === 0 ? "Inga betrodda SSH-värdnycklar ännu" : `${info.knownHostsEntries} betrodda värdnycklar`}</div>
          </dd>
          <dd class="act"><button class="btn sm ghost" onclick={() => (hostKeys = true)} data-testid="settings-host-keys"><ShieldCheck size={13} /> Hantera…</button><button class="btn sm ghost" onclick={() => dataApi.reveal(info!.knownHosts)}><FolderOpen size={13} /> Visa</button></dd>

          {#if info.rocketEnvironments}
            <dt><Database size={14} /> Rocket-miljöer</dt>
            <dd class="mono small">{info.rocketEnvironments}</dd>
            <dd class="act"><button class="btn sm ghost" onclick={() => data.open({ kind: "rocket-envs" })}><FolderOpen size={13} /> Visa</button></dd>
          {/if}
        </dl>
      </section>

      <section class="card about" data-testid="about">
        <div class="logo" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="34" height="34">
            <defs><linearGradient id="sg" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#7c83ff" /><stop offset="1" stop-color="#22d3ee" /></linearGradient></defs>
            <rect x="1" y="1" width="30" height="30" rx="8" fill="url(#sg)" />
            <path d="M9 11l5.5 5L9 21M17 21h6" stroke="#fff" stroke-width="2.6" fill="none" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
        </div>
        <div class="about-text">
          <div class="name">Remotish <span data-testid="settings-version">{info.version}</span></div>
          <div class="desc"><Info size={12} /> Fjärrskrivbord och terminal i ett program · {app.info?.user}@{app.info?.computer}</div>
          <dl class="about-facts">
            <dt>Webbplats</dt>
            <dd><a href={WEBSITE} onclick={(e) => openExternal(e, WEBSITE)} data-testid="about-website">ishstack.stcloud.se</a></dd>
            <dt>Upphovsman</dt>
            <dd data-testid="about-author">Thomas Strömberg with AI Antigravity, Claude and Codex</dd>
            <dt>Källkod</dt>
            <dd><a href={GITHUB} onclick={(e) => openExternal(e, GITHUB)} data-testid="about-github">github.com/dxmone/Remoteish</a></dd>
          </dl>
          <p class="ai-notice" data-testid="about-ai-notice">Den här programvaran är AI-genererad: koden är skriven med AI-verktygen Antigravity, Claude och Codex.</p>
        </div>
      </section>
    {/if}
  </div>
</div>

{#if hostKeys}<HostKeysDialog onclose={() => (hostKeys = false)} onchange={load} />{/if}

<style>
  .settings {
    height: 100%;
    overflow: auto;
    background: var(--bg);
  }
  .inner {
    max-width: 760px;
    margin: 0 auto;
    padding: 40px 28px 56px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  h1 {
    margin: 0 0 8px;
    font: 600 28px/1.1 var(--font-display);
    letter-spacing: -0.02em;
  }
  .card {
    padding: 18px 20px;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-elevated);
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  h2 {
    margin: 0;
    font: 600 var(--text-xs) var(--font-ui);
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-faint);
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
  }
  .row.col {
    flex-direction: column;
    align-items: stretch;
    gap: 10px;
  }
  .name {
    font-weight: 600;
    font-size: var(--text-md);
  }
  .desc {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    font-size: var(--text-sm);
    color: var(--text-muted);
  }
  .warn {
    color: var(--warning);
  }
  .seg button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .dl {
    display: flex;
    gap: 6px;
  }
  .dl :global(.path) {
    flex: 1;
  }
  .dl .btn {
    height: 34px;
  }
  dl {
    display: grid;
    grid-template-columns: 150px minmax(0, 1fr) auto;
    gap: 14px 12px;
    margin: 0;
    font-size: var(--text-sm);
    align-items: start;
  }
  dt {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    user-select: text;
  }
  dd.act {
    user-select: none;
  }
  .small {
    font-size: var(--text-xs);
  }
  .about {
    flex-direction: row;
    align-items: flex-start;
  }
  .about-text {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
  .about-facts {
    grid-template-columns: 110px minmax(0, 1fr);
    gap: 4px 12px;
    margin-top: 6px;
  }
  .about-facts a {
    color: var(--accent, inherit);
  }
  .ai-notice {
    margin: 4px 0 0;
    font-size: var(--text-xs);
    color: var(--text-muted);
  }
  .logo {
    display: grid;
    place-items: center;
  }
</style>
