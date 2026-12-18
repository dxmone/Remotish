// Helhetstester av Remotish: startar den riktiga appen (Tauri + WebView2) och styr webbvyn via
// Chrome DevTools Protocol. Inmatning sker bara inuti webbvyn – aldrig med systemets mus.
//
// Miljövariabler:
//   REMOTISH_DESKTOP_EXE  sökväg till appen (standard: target/release/remotish-desktop.exe)
//   REMOTISH_E2E_VISIBLE  sätt för att se fönstret; annars öppnas det utanför skärmen utan fokus

import childProcess, { spawn, execFileSync } from "node:child_process";
import { syncBuiltinESMExports } from "node:module";

// Alla underprocesser som testerna startar (powershell, docker, whoami …) körs dolda: annars kan
// Windows öppna ett konsolfönster (t.ex. i Windows Terminal) framför användarens fönster.
for (const name of ["spawn", "spawnSync", "execFile", "execFileSync", "exec", "execSync"]) {
  const orig = childProcess[name];
  childProcess[name] = function (...a) {
    const i = name.startsWith("exec") && !name.startsWith("execFile") ? 1 : Array.isArray(a[1]) ? 2 : 1;
    if (a[i] && typeof a[i] === "object") a[i] = { windowsHide: true, ...a[i] };
    else a.splice(i, 0, { windowsHide: true });
    return orig.apply(this, a);
  };
}
syncBuiltinESMExports();
import { mkdtempSync, rmSync, writeFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import net from "node:net";

const here = dirname(fileURLToPath(import.meta.url));
export const repoRoot = resolve(here, "../../..");
export const exePath = process.env.REMOTISH_DESKTOP_EXE ?? join(repoRoot, "target/release/remotish-desktop.exe");

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function freePort() {
  return new Promise((res) => {
    const s = net.createServer();
    s.listen(0, "127.0.0.1", () => {
      const p = s.address().port;
      s.close(() => res(p));
    });
  });
}

class Cdp {
  constructor(ws) {
    this.ws = ws;
    this.seq = 0;
    this.pending = new Map();
    ws.onmessage = (m) => {
      const msg = JSON.parse(m.data);
      if (msg.id && this.pending.has(msg.id)) {
        this.pending.get(msg.id)(msg);
        this.pending.delete(msg.id);
      }
    };
  }
  send(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = ++this.seq;
      this.pending.set(id, (msg) => (msg.error ? reject(new Error(`${method}: ${JSON.stringify(msg.error)}`)) : resolve(msg.result)));
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
}

/** Söker ett element: CSS-väljare, eller synlig text med prefixet `text=`. */
function finder(target) {
  if (target.startsWith("text=")) {
    const t = JSON.stringify(target.slice(5));
    return `[...document.querySelectorAll("button, [role=menuitem], [role=tab], [role=treeitem], [role=option], a, label, [data-testid]")].filter(e => e.offsetParent !== null && e.textContent.trim().includes(${t})).sort((a, b) => a.textContent.length - b.textContent.length)[0]`;
  }
  return `document.querySelector(${JSON.stringify(target)})`;
}

/** En körande app med en webbvy att styra. */
export class App {
  /**
   * Startar appen. `exe` startar en annan programfil (t.ex. en portabel kopia); med
   * `portable: true` sätts varken datakatalog, nedladdningskatalog eller WebView2-profil, så att
   * appen själv väljer dem (en portabel version lägger dem bredvid programfilen).
   */
  static async launch({ env = {}, dataDir, exe = exePath, portable = false, args = [] } = {}) {
    const port = await freePort();
    const dir = dataDir ?? mkdtempSync(join(tmpdir(), "remotish-e2e-"));
    mkdirSync(dir, { recursive: true });
    const base = { ...process.env };
    if (portable) for (const k of ["REMOTISH_DATA_DIR", "REMOTISH_DOWNLOAD_DIR", "WEBVIEW2_USER_DATA_FOLDER"]) delete base[k];
    const own = portable
      ? {}
      : {
          REMOTISH_DATA_DIR: dir,
          // Datorns delade inställningar (shared_env.rs): aldrig den riktiga ProgramData-katalogen.
          REMOTISH_MACHINE_DIR: join(dir, "machine"),
          REMOTISH_DOWNLOAD_DIR: join(dir, "downloads"),
          // Egen WebView2-profil per körning, så att tester inte delar localStorage.
          WEBVIEW2_USER_DATA_FOLDER: join(dir, "webview2"),
        };
    const proc = spawn(exe, args, {
      env: {
        // Nya SSH-värdnycklar sparas utan dialog (som OpenSSH accept-new); ssh-advanced.test.mjs
        // sätter "ask" för att testa värdnyckeldialogen (ssh_ui.rs).
        REMOTISH_HOST_KEYS: "accept-new",
        ...base,
        ...env,
        ...own,
        // Fönstret öppnas utanför skärmen utan att ta fokus (se main.rs); Chromium får inte sluta
        // rendera det för att det inte syns.
        REMOTISH_BACKGROUND_WINDOW: process.env.REMOTISH_E2E_VISIBLE ? "0" : "1",
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} --disable-features=CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding`,
      },
      stdio: "ignore",
      // Appen själv ska inte startas med SW_HIDE: den lägger sitt fönster utanför skärmen (main.rs).
      windowsHide: false,
    });
    const app = new App(proc, dir, port);
    // En katalog som anroparen skickat in (t.ex. för omstartstester) tas inte bort vid close().
    app.ownsDir = !dataDir;
    const deadline = Date.now() + 30000;
    let page;
    while (Date.now() < deadline) {
      try {
        const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
        page = list.find((t) => t.type === "page" && !t.url.startsWith("devtools"));
        if (page) break;
      } catch {
        // webbvyn har inte startat ännu
      }
      await sleep(250);
    }
    if (!page) {
      app.close();
      throw new Error("webbvyn startade inte (ingen CDP-sida)");
    }
    const ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((r, j) => ((ws.onopen = r), (ws.onerror = j)));
    app.cdp = new Cdp(ws);
    await app.waitFor("document.querySelector('[data-testid=environment-name]')?.textContent?.length > 1", 20000, "appen laddades inte");
    return app;
  }

  constructor(proc, dir, port) {
    this.proc = proc;
    this.dir = dir;
    this.port = port;
  }

  /** Kör JavaScript i webbvyn och returnerar värdet (promises väntas in). */
  async eval(expression) {
    const r = await this.cdp.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  }

  /** Anropar ett backend-kommando direkt (för förberedelser och kontroller). */
  invoke(cmd, args = {}) {
    return this.eval(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)})`);
  }

  /** Väntar tills uttrycket blir sant och returnerar värdet. */
  async waitFor(expression, timeout = 15000, what = expression) {
    const deadline = Date.now() + timeout;
    let last;
    while (Date.now() < deadline) {
      try {
        last = await this.eval(`(async () => (${expression}))()`);
        if (last) return last;
      } catch (e) {
        last = e.message;
      }
      await sleep(150);
    }
    throw new Error(`tidsgräns: ${what} (senast: ${JSON.stringify(last)?.slice(0, 400)})`);
  }

  /** Väntar på ett synligt element (CSS eller `text=`). */
  waitForElement(target, timeout = 15000) {
    return this.waitFor(`!!(${finder(target)})`, timeout, `elementet ${target}`);
  }

  async click(target) {
    await this.waitForElement(target, 5000);
    await this.eval(`(() => { const el = ${finder(target)}; el.scrollIntoView({block:"center"}); el.click(); })()`);
  }

  async dblclick(target) {
    await this.waitForElement(target, 5000);
    await this.eval(`(${finder(target)}).dispatchEvent(new MouseEvent("dblclick", {bubbles:true}))`);
  }

  /**
   * Högerklick. En anslutning i trädet visar annars först den korta menyn; på trädets rader öppnar testerna
   * som standard hela menyn (Skift+högerklick). `{ full: false }` ger den korta menyn.
   */
  async contextmenu(target, { full = String(target).includes("tree-item") } = {}) {
    await this.waitForElement(target, 5000);
    await this.eval(`(() => { const el = ${finder(target)}; const r = el.getBoundingClientRect(); el.dispatchEvent(new MouseEvent("contextmenu", {bubbles:true, shiftKey:${full}, clientX:r.left+20, clientY:r.top+10})); })()`);
  }

  /** Skriver in ett värde i ett fält (som användaren skulle). */
  async fill(selector, value) {
    await this.waitForElement(selector, 5000);
    await this.eval(
      `(() => { const el = document.querySelector(${JSON.stringify(selector)}); el.focus(); el.value = ${JSON.stringify(value)}; el.dispatchEvent(new Event("input", {bubbles:true})); el.dispatchEvent(new Event("change", {bubbles:true})); })()`,
    );
  }

  /** Tangenttryckning i webbvyn ("Enter", "Escape", "k" med ctrl …). */
  async key(key, { ctrl = false, shift = false, alt = false } = {}) {
    const modifiers = (alt ? 1 : 0) | (ctrl ? 2 : 0) | (shift ? 8 : 0);
    const named = { Enter: [13, "\r"], Escape: [27, ""], Tab: [9, ""], ArrowDown: [40, ""], ArrowUp: [38, ""], ArrowLeft: [37, ""], ArrowRight: [39, ""], F2: [113, ""], Delete: [46, ""], Backspace: [8, ""] };
    const fkey = /^F(\d+)$/.exec(key);
    const [code, text] = named[key] ?? (fkey ? [111 + Number(fkey[1]), ""] : [key.toUpperCase().charCodeAt(0), ctrl || alt ? "" : key]);
    const base = { modifiers, key, windowsVirtualKeyCode: code, code: named[key] || fkey ? key : `Key${key.toUpperCase()}` };
    await this.cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...base });
    if (text) await this.cdp.send("Input.dispatchKeyEvent", { type: "char", text, ...base });
    await this.cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
  }

  /** Skriver text i den fokuserade kontrollen (t.ex. terminalen) som tangentbordsinmatning. */
  async type(text) {
    await this.cdp.send("Input.insertText", { text });
  }

  /** Text som xterm.js visar för en session (hela bufferten). */
  termText(id) {
    return this.eval(
      `(() => { const t = window.__remotishTerms?.[${id}]; if (!t) return ""; const b = t.buffer.active; const s = []; for (let i = 0; i < b.length; i++) s.push(b.getLine(i)?.translateToString(true) ?? ""); return s.join("\\n"); })()`,
    );
  }

  /** Väntar tills terminalen (xterm.js) visar texten. */
  async waitForTerm(id, text, timeout = 15000) {
    const deadline = Date.now() + timeout;
    let shown = "";
    while (Date.now() < deadline) {
      shown = await this.termText(id);
      if (shown.includes(text)) return shown;
      await sleep(150);
    }
    throw new Error(`terminalen ${id} visade inte ${JSON.stringify(text)}; sista raderna:\n${shown.split("\n").filter(Boolean).slice(-12).join("\n")}`);
  }

  /** Mushändelse i webbvyn via CDP (sidkoordinater; aldrig systemets mus). */
  async mouse(type, x, y, { button = "left", clickCount = 1, deltaY = 0 } = {}) {
    const t = { move: "mouseMoved", down: "mousePressed", up: "mouseReleased", wheel: "mouseWheel" }[type] ?? type;
    const buttons = type === "down" ? { left: 1, right: 2, middle: 4, back: 8, forward: 16 }[button] ?? 0 : 0;
    await this.cdp.send("Input.dispatchMouseEvent", { type: t, x, y, button: t === "mouseMoved" || t === "mouseWheel" ? "none" : button, buttons, clickCount, deltaX: 0, deltaY });
  }

  /** Klick på sidkoordinater (tryck och släpp). */
  async clickAt(x, y, { button = "left" } = {}) {
    await this.mouse("move", x, y);
    await this.mouse("down", x, y, { button });
    await this.mouse("up", x, y, { button });
  }

  /** Skriver text som riktiga tangenttryckningar (keydown/keyup per tecken), för kontroller
   *  som läser tangenthändelser i stället för textinmatning (t.ex. fjärrskrivbordets canvas). */
  async typeKeys(text) {
    for (const ch of text) {
      const upper = ch.toUpperCase();
      const code = /[a-z]/i.test(ch) ? `Key${upper}` : /\d/.test(ch) ? `Digit${ch}` : ch === " " ? "Space" : ch === "-" ? "Minus" : ch === "." ? "Period" : ch === "/" ? "Slash" : "";
      const shift = /[A-Z]/.test(ch);
      const base = { key: ch, code, text: ch, unmodifiedText: ch, modifiers: shift ? 8 : 0, windowsVirtualKeyCode: upper.charCodeAt(0) };
      await this.cdp.send("Input.dispatchKeyEvent", { type: "keyDown", ...base });
      await this.cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
    }
  }

  async screenshot(path) {
    const r = await this.cdp.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(path, Buffer.from(r.data, "base64"));
  }

  /** Stänger appen och väntar tills processen verkligen avslutats (filer släpps). */
  async closeAndWait(timeout = 10000) {
    const exited = new Promise((r) => (this.proc.exitCode !== null ? r() : this.proc.once("exit", r)));
    this.close();
    await Promise.race([exited, sleep(timeout)]);
    await sleep(500);
  }

  close() {
    try {
      this.cdp?.ws.close();
    } catch {
      // redan stängd
    }
    try {
      this.proc.kill();
    } catch {
      // redan avslutad
    }
    // WebView2 kan hålla filer en stund efter att processen avslutats.
    if (!this.ownsDir) return;
    const dir = this.dir;
    setTimeout(() => {
      try {
        rmSync(dir, { recursive: true, force: true });
      } catch {
        // lämnas i temp
      }
    }, 1500);
  }
}

/** Kör `body` med en app och sparar skärmbild om testet fallerar. */
export async function withApp(t, opts, body) {
  if (typeof opts === "function") [opts, body] = [{}, opts];
  const app = await App.launch(opts);
  try {
    await body(app);
  } catch (e) {
    const shots = join(repoRoot, "target", "e2e-screenshots");
    mkdirSync(shots, { recursive: true });
    const name = (t?.name ?? "fel").replace(/[^\wåäöÅÄÖ-]+/g, "_").slice(0, 80);
    try {
      await app.screenshot(join(shots, `${name}.png`));
      e.message += `\n(skärmbild: target/e2e-screenshots/${name}.png)`;
    } catch {
      // ingen skärmbild
    }
    throw e;
  } finally {
    app.close();
  }
}

/** Väntar på en ny ansluten session och returnerar den. */
export function waitForSession(app, predicate = "s => s.connected", timeout = 20000) {
  return app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.sort((a,b) => b.id - a.id).find(${predicate}))`, timeout, `session (${predicate})`);
}

/** Integrationsserver från miljövariabel (t.ex. REMOTISH_TEST_SSH="värd,port,användare,lösenord"). */
export function server(name) {
  const v = process.env[name];
  return v ? v.split(",") : null;
}

/** Sant när testfönstret visas på skärmen (REMOTISH_E2E_VISIBLE); annars ligger det utanför skärmen utan fokus. */
export const visibleWindow = !!process.env.REMOTISH_E2E_VISIBLE;

export const requireIntegration = !!process.env.REMOTISH_REQUIRE_INTEGRATION;

/** Hoppar över ett test utan server – eller fallerar om integration krävs. Returnerar null vid överhopp. */
export function needServer(t, name) {
  const s = server(name);
  if (!s) {
    if (requireIntegration) throw new Error(`${name} saknas men REMOTISH_REQUIRE_INTEGRATION är satt`);
    t.skip(`${name} saknas`);
  }
  return s;
}

// ---------- Rocket på SQL Server (Docker) ----------

/** Kör SQL med sqlcmd i SQL Server-containern (REMOTISH_TEST_MSSQL_CONTAINER, standard remotish-mssql). */
export function sqlcmd(spec, db, sql) {
  const [, , user, password] = spec;
  const container = process.env.REMOTISH_TEST_MSSQL_CONTAINER ?? "remotish-mssql";
  const dir = mkdtempSync(join(tmpdir(), "remotish-sql-"));
  const file = join(dir, "s.sql");
  writeFileSync(file, sql);
  try {
    execFileSync("docker", ["cp", file, `${container}:/tmp/remotish-e2e.sql`], { stdio: "pipe" });
    return execFileSync(
      "docker",
      ["exec", container, "/opt/mssql-tools18/bin/sqlcmd", "-S", "localhost", "-U", user, "-P", password, "-C", "-b", "-f", "65001", "-h", "-1", "-W", "-d", db, "-i", "/tmp/remotish-e2e.sql"],
      { stdio: "pipe", env: { ...process.env, MSYS_NO_PATHCONV: "1" } },
    ).toString();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** Skapar en ny databas med Rocket-databasens riktiga schema (target/rocket-scripts), annars testschemat. */
export function createRocketDb(spec, db) {
  const scripts = join(repoRoot, "target", "rocket-scripts");
  const read = (name) => readFileSync(join(scripts, name), "utf8").replace(/^﻿/, "").replaceAll("%DATABASENAME%", db);
  if (existsSync(join(scripts, "Main.Schema.sql"))) {
    sqlcmd(spec, "master", read("Main.CreateDatabase.sql"));
    for (const s of ["Main.Schema.sql", "Main.StoredProcs.sql", "_2024Patch11.Update.sql", "_2024Patch12.Update.sql", "_2026Patch5.Update.sql", "Main.Initialize.sql"]) {
      if (existsSync(join(scripts, s))) sqlcmd(spec, db, read(s));
    }
    return "Rocket-databasens riktiga schema";
  }
  sqlcmd(spec, "master", `CREATE DATABASE [${db}]`);
  sqlcmd(spec, db, readFileSync(join(repoRoot, "crates/remotish-store-rocket-sql/tests/fixtures/rocket-schema.sql"), "utf8"));
  return "testschemat";
}

/** Windows urklipp via PowerShell. */
function ps(script, env = {}) {
  // Urklippet kan vara låst en kort stund av ett annat program ("Requested Clipboard operation did
  // not succeed"): försök igen några gånger innan testet fälls.
  for (let attempt = 1; ; attempt++) {
    try {
      return psOnce(script, env);
    } catch (e) {
      if (attempt >= 8 || !/Clipboard|urklipp|0x800401D0/i.test(String(e.stderr ?? e.message))) throw e;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 250 * attempt);
    }
  }
}

function psOnce(script, env) {
  return execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", `[Console]::OutputEncoding = [Text.Encoding]::UTF8; ${script}`], {
    encoding: "utf8",
    env: { ...process.env, ...env },
    timeout: 30000,
  });
}
export const localClipboard = {
  get: () => ps("$t = Get-Clipboard -Raw; if ($t) { [Console]::Out.Write($t) }"),
  /** Läser urklippet tills det har värdet `expected` (eller tiden gått ut) och returnerar det senast
   *  lästa: appens kopiering och en läsning direkt efteråt kan annars korsa varandra. */
  waitFor: async (expected, ms = 5000) => {
    const deadline = Date.now() + ms;
    let last = localClipboard.get();
    while (last !== expected && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 150));
      last = localClipboard.get();
    }
    return last;
  },
  set: (text) => ps("Set-Clipboard -Value $env:REMOTISH_CLIP", { REMOTISH_CLIP: text }),
  clear: () => ps("Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Clipboard]::Clear()"),
  /**
   * Sparar ALLA format i Windows urklipp till katalogen `dir` (ett fil per format + manifest.json):
   * text, strömmar (t.ex. HTML, RTF, PNG, programspecifika format), byte-fält, fillistor och bilder.
   * Returnerar antalet format som inte gick att spara (0 = allt kan återställas exakt).
   */
  save: (dir) =>
    Number(
      ps(
        `Add-Type -AssemblyName System.Windows.Forms, System.Drawing
         $d = [System.Windows.Forms.Clipboard]::GetDataObject(); $m = @(); $skipped = 0; $i = 0
         if ($d) { foreach ($f in $d.GetFormats($false)) {
           $i++; $file = Join-Path $env:REMOTISH_CLIP_DIR "f$i"
           try { $v = $d.GetData($f, $false) } catch { $v = $null }
           if ($v -is [string]) { [IO.File]::WriteAllText($file, $v, [Text.Encoding]::UTF8); $m += @{ f = $f; k = 'string'; p = $file } }
           elseif ($v -is [string[]]) { [IO.File]::WriteAllLines($file, $v, [Text.Encoding]::UTF8); $m += @{ f = $f; k = 'strings'; p = $file } }
           elseif ($v -is [IO.MemoryStream]) { [IO.File]::WriteAllBytes($file, $v.ToArray()); $m += @{ f = $f; k = 'stream'; p = $file } }
           elseif ($v -is [byte[]]) { [IO.File]::WriteAllBytes($file, $v); $m += @{ f = $f; k = 'bytes'; p = $file } }
           elseif ($v -is [System.Drawing.Image]) { $v.Save($file, [System.Drawing.Imaging.ImageFormat]::Png); $m += @{ f = $f; k = 'image'; p = $file } }
           else { $skipped++ }
         } }
         ConvertTo-Json -InputObject @($m) -Depth 3 | Set-Content -Encoding UTF8 (Join-Path $env:REMOTISH_CLIP_DIR 'manifest.json')
         [Console]::Out.Write($skipped)`,
        { REMOTISH_CLIP_DIR: dir },
      ).trim() || "0",
    ),
  /** Återställer alla sparade format på en gång (samma dataobjekt, som när de kopierades). */
  restore: (dir) =>
    ps(
      `Add-Type -AssemblyName System.Windows.Forms, System.Drawing
       # Windows PowerShell 5.1 ger en JSON-lista som ett enda objekt; ForEach-Object räknar upp den.
       $m = @((Get-Content -Raw -Encoding UTF8 (Join-Path $env:REMOTISH_CLIP_DIR 'manifest.json') | ConvertFrom-Json) | ForEach-Object { $_ })
       if ($m.Count -eq 0) { [System.Windows.Forms.Clipboard]::Clear(); return }
       $o = New-Object System.Windows.Forms.DataObject
       foreach ($e in $m) { switch ($e.k) {
         'string'  { $o.SetData($e.f, $false, [IO.File]::ReadAllText($e.p, [Text.Encoding]::UTF8)) }
         'strings' { $o.SetData($e.f, $false, [string[]][IO.File]::ReadAllLines($e.p, [Text.Encoding]::UTF8)) }
         'stream'  { $o.SetData($e.f, $false, (New-Object IO.MemoryStream(,[IO.File]::ReadAllBytes($e.p)))) }
         'bytes'   { $o.SetData($e.f, $false, [byte[]][IO.File]::ReadAllBytes($e.p)) }
         'image'   { $o.SetData($e.f, $false, [System.Drawing.Image]::FromStream((New-Object IO.MemoryStream(,[IO.File]::ReadAllBytes($e.p))))) }
       } }
       [System.Windows.Forms.Clipboard]::SetDataObject($o, $true)`,
      { REMOTISH_CLIP_DIR: dir },
    ),
};

/** Kör `body` med Windows urklipp (alla format) sparat före och återställt efteråt. */
export async function withLocalClipboard(t, body) {
  const dir = mkdtempSync(join(tmpdir(), "remotish-clip-"));
  const skipped = localClipboard.save(dir);
  t.diagnostic(`Windows urklipp sparat${skipped ? ` (${skipped} format kunde inte sparas och återställs inte)` : ""}`);
  try {
    await body();
  } finally {
    localClipboard.restore(dir);
    rmSync(dir, { recursive: true, force: true });
  }
}
