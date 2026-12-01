<script lang="ts">
  // Skriptsidan: kör skriptfiler (Python, VBScript, Rhai), stoppa
  // körande skript, snabbkod och skriptlogg.
  import { onMount, tick } from "svelte";
  import { Play, Square, FolderOpen, FileCode2, Trash2, History, Code2, TerminalSquare } from "@lucide/svelte";
  import { app } from "../../lib/state.svelte";
  import { term } from "../../lib/term-state.svelte";
  import { termApi } from "../../lib/api-term";

  let { active }: { active: boolean } = $props();

  let path = $state(localStorage.getItem("remotish-script-path") ?? "");
  let code = $state(`// Rhai: körs mot aktiv session\nsend("echo hej\\r");\nif wait_for("hej", 5) { log("klart"); }`);
  let language = $state("rhai");
  let showCode = $state(false);
  let logEl: HTMLDivElement;

  onMount(() => {
    term.init();
  });

  let lastTerminalKey = $state("");
  const activeTerm = $derived.by(() => {
    const list = term.terminals();
    return list.find((s) => app.tabs.some((t) => t.session === s.id && t.key === lastTerminalKey)) ?? list[list.length - 1];
  });
  $effect(() => {
    const t = app.tabs.find((t) => t.key === app.active);
    if (t?.view === "terminal") lastTerminalKey = t.key;
  });

  $effect(() => {
    void term.scripts.log.length;
    if (active) tick().then(() => logEl?.scrollTo({ top: logEl.scrollHeight }));
  });

  async function browse() {
    const [p] = (await app.run(() => termApi.pick("open", "Kör skript", [["Skript (Python, VBScript, JScript, Rhai)", ["py", "vbs", "js", "rhai"]], ["Alla filer", ["*"]]]))) ?? [];
    if (p) path = p;
  }

  async function run(p = path) {
    if (!p.trim()) return;
    localStorage.setItem("remotish-script-path", p);
    path = p;
    await term.runScriptFile(p);
  }

  async function runCode() {
    const id = await app.run(() => termApi.runScriptSource(`snabbkod.${language === "python" ? "py" : language === "vbscript" ? "vbs" : language === "jscript" ? "js" : "rhai"}`, code, language));
    if (id !== undefined) term.scripts = await termApi.scripts();
  }

  const langLabel = { python: "Python", vbscript: "VBScript", jscript: "JScript", rhai: "Rhai" } as const;
</script>

<div class="page" data-testid="scripts-page">
  <header>
    <div class="hicon"><FileCode2 size={20} /></div>
    <div>
      <h1>Skript</h1>
      <p class="muted">Skript i Python, VBScript och JScript körs med <span class="mono">crt</span>-objektmodellen. Rhai-skript körs mot aktiv session.</p>
    </div>
  </header>

  <section class="card">
    <div class="field">
      <label for="script-path">Skriptfil</label>
      <div class="row">
        <input id="script-path" class="input mono" placeholder="C:\Skript\backup.py" bind:value={path} onkeydown={(e) => e.key === "Enter" && run()} data-testid="script-path" />
        <button class="btn" onclick={browse}><FolderOpen size={15} />Bläddra…</button>
        <button class="btn primary" onclick={() => run()} disabled={!path.trim()} data-testid="script-run"><Play size={14} />Kör</button>
      </div>
    </div>
    <div class="target">
      <TerminalSquare size={14} />
      {#if activeTerm}
        Skriptets flik: <strong>{activeTerm.title}</strong> <span class="faint">#{activeTerm.id}</span>
      {:else}
        <span class="faint">Ingen terminal öppen – Python/VBScript kan ändå öppna anslutningar med crt.Session.Connect.</span>
      {/if}
      {#if !term.scripts.vbscript}<span class="warn">VBScript-motorn saknas på datorn</span>{/if}
    </div>
    {#if term.scripts.recent.length}
      <div class="recent">
        <span class="label"><History size={13} />Senaste</span>
        {#each term.scripts.recent.slice(0, 6) as r (r)}
          <button class="chip mono" title={r} onclick={() => run(r)}>{r.split(/[\\/]/).pop()}</button>
        {/each}
      </div>
    {/if}
  </section>

  <section class="card">
    <button class="disclose" onclick={() => (showCode = !showCode)} aria-expanded={showCode}><Code2 size={15} />Snabbkod <span class="faint">– kör några rader utan fil</span></button>
    {#if showCode}
      <textarea class="input mono code" rows="6" bind:value={code} spellcheck="false" data-testid="script-code"></textarea>
      <div class="row end">
        <select class="input lang" bind:value={language} aria-label="Språk">
          <option value="rhai">Rhai</option>
          <option value="python">Python</option>
          <option value="vbscript" disabled={!term.scripts.vbscript}>VBScript</option>
          <option value="jscript" disabled={!term.scripts.jscript}>JScript</option>
        </select>
        <button class="btn primary" onclick={runCode} data-testid="script-run-code"><Play size={14} />Kör kod</button>
      </div>
    {/if}
  </section>

  <div class="split">
    <section class="card running">
      <div class="sec-head">
        <h2>Körs nu</h2>
        <button class="btn sm danger" disabled={!term.scripts.running.length} onclick={() => app.run(() => termApi.stopScript())} data-testid="script-stop-all"><Square size={12} />Stoppa alla</button>
      </div>
      {#each term.scripts.running as r (r.id)}
        <div class="run" data-testid="running-script">
          <span class="spin"></span>
          <div class="rn">
            <div class="name">{r.name}</div>
            <div class="faint small">{langLabel[r.language]} · startat {r.started}</div>
          </div>
          <button class="btn sm" onclick={() => app.run(() => termApi.stopScript(r.id))}><Square size={12} />Stoppa</button>
        </div>
      {:else}
        <div class="empty">Inga skript körs.</div>
      {/each}
    </section>

    <section class="card logcard">
      <div class="sec-head">
        <h2>Skriptlogg</h2>
        <button class="btn ghost sm" disabled={!term.scripts.log.length} onclick={() => app.run(async () => { await termApi.clearScriptLog(); term.scripts.log = []; })}><Trash2 size={13} />Rensa</button>
      </div>
      <div class="log mono" bind:this={logEl} data-testid="script-log">
        {#each term.scripts.log as l, i (i)}
          <div class="line {l.tone}"><span class="t">{l.time}</span><span class="s">{l.script}</span><span class="x">{l.text}</span></div>
        {:else}
          <div class="empty">Utdata från skript (print, crt.Dialog, log) visas här.</div>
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
    align-items: flex-start;
  }
  .hicon {
    display: grid;
    place-items: center;
    width: 42px;
    height: 42px;
    border-radius: 12px;
    background: linear-gradient(135deg, var(--accent-soft), color-mix(in srgb, var(--info) 14%, transparent));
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
    max-width: 720px;
  }
  h2 {
    margin: 0;
    font-size: var(--text-md);
    font-weight: 600;
  }
  .card {
    padding: 16px;
    border-radius: var(--radius-lg);
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .row {
    display: flex;
    gap: 8px;
  }
  .row.end {
    justify-content: flex-end;
  }
  .target {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--text-sm);
    color: var(--text-muted);
  }
  .warn {
    margin-left: auto;
    color: var(--warning);
    font-size: var(--text-xs);
  }
  .recent {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .label {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--text-muted);
    margin-right: 4px;
  }
  .chip {
    height: 24px;
    padding: 0 10px;
    border-radius: 12px;
    border: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--text-xs);
    cursor: pointer;
  }
  .chip:hover {
    border-color: var(--accent);
  }
  .disclose {
    display: flex;
    align-items: center;
    gap: 8px;
    border: 0;
    background: none;
    padding: 0;
    font-weight: 600;
    font-size: var(--text-sm);
    cursor: pointer;
    text-align: left;
  }
  .code {
    font-size: var(--text-sm);
    line-height: 1.5;
  }
  .lang {
    width: 140px;
    height: 32px;
  }
  .split {
    display: grid;
    grid-template-columns: minmax(260px, 1fr) 2fr;
    gap: 16px;
    min-height: 280px;
    flex: 1;
  }
  .sec-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .run {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    border-radius: var(--radius-md);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .rn {
    flex: 1;
    min-width: 0;
  }
  .name {
    font-weight: 600;
    font-size: var(--text-sm);
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .small {
    font-size: var(--text-xs);
  }
  .spin {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 2px solid var(--accent-soft);
    border-top-color: var(--accent);
    animation: spin 0.8s linear infinite;
    flex: none;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .logcard {
    min-height: 0;
  }
  .log {
    flex: 1;
    min-height: 200px;
    max-height: 48vh;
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
    grid-template-columns: 64px minmax(80px, 180px) 1fr;
    gap: 10px;
    color: var(--term-fg);
  }
  .line .t {
    color: var(--text-faint);
  }
  .line .s {
    color: var(--accent);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .line .x {
    white-space: pre-wrap;
    word-break: break-word;
  }
  .line.success .x {
    color: var(--success);
  }
  .line.error .x {
    color: var(--danger);
  }
  .empty {
    font-size: var(--text-sm);
    color: var(--text-faint);
    padding: 6px 0;
    font-family: var(--font-ui);
  }
</style>
