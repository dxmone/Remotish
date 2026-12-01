// Helhetstester för terminaler, filöverföring och skript i det nya gränssnittet. Motsvarar allt
// som den gamla appens rökprov (crates/remotish-app/src/smoke.rs) kontrollerade för terminaler:
// två lokala cmd-sessioner, skicka till alla, knappfält, tangentmappning, inloggningsåtgärder,
// sessionslogg, Rhai-skript, ett medföljande Python-exempelskript och VBScript med dialoger, ZMODEM
// mot riktig lrzsz, TFTP mot busybox, SFTP och SSH mot OpenSSH.
//
// Valfria servrar (hoppas över utan miljövariabel, se needServer):
//   REMOTISH_TEST_SSH="värd,port,användare,lösenord"
//   REMOTISH_TEST_ZMODEM_CONTAINER=<docker-container med lrzsz>
//   REMOTISH_TEST_TFTP=1 (kräver Docker och busybox-avbildningen)

import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync, existsSync, mkdirSync } from "node:fs";
import { createHash, randomBytes } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import dgram from "node:dgram";
import { withApp, needServer, sleep, repoRoot } from "./harness.mjs";

const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const shots = join(repoRoot, "target", "e2e-screenshots");
mkdirSync(shots, { recursive: true });

/** Väljare inom den synliga fliken (dolda flikar ligger kvar i DOM:en). */
const vis = (sel) => `[data-testid=pane]:not(.hidden) ${sel}`;

const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;

/** Startar ett lokalt cmd-skal med extra inställningar (som en sparad anslutning skulle ha). */
function startCmd(app, title, extra = {}) {
  return app.invoke("term_start", {
    title,
    settings: { protocol: "LocalShell", host: "localhost", shell_path: "cmd.exe", shell_args: ["/d"], ...extra },
    password: null,
  });
}

function waitConnected(app, id, timeout = 20000) {
  return app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${id})?.connected)`, timeout, `session ${id} ansluten`);
}

/** Backendens skärmtext för sessionen (samma emulator som skript läser). */
const screen = (app, id) => app.invoke("term_screen", { id });

async function waitScreen(app, id, text, timeout = 20000) {
  return app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${id}}).then(t => t.includes(${JSON.stringify(text)}))`, timeout, `skärm ${id} visar ${text}`);
}

async function activateSession(app, id) {
  await app.eval(`(() => { const p = document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]'); const tabs = [...document.querySelectorAll('[data-testid=tab]')]; const panes = [...document.querySelectorAll('[data-testid=pane]')]; tabs[panes.indexOf(p)].click(); })()`);
  // Som när användaren klickar i terminalen.
  await app.waitFor(`!document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]').classList.contains("hidden")`, 5000, `fliken ${id} visas`);
  await app.eval(`window.__remotishTerms[${id}].focus()`);
  await app.waitFor(`document.activeElement?.classList.contains("xterm-helper-textarea") && document.activeElement.closest('[data-session]')?.dataset.session === "${id}"`, 5000, `terminal ${id} får fokus`);
}

async function shot(app, name) {
  await app.screenshot(join(shots, `${name}.png`));
}

test("två cmd-sessioner: inloggningsåtgärder, kommandofönster till alla, knappfält, tangentmappning och sessionslogg", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const log = join(app.dir, "logs", "session-%H.log");
    const settings = {
      logon_actions: [[">", "echo LOGON_%COMPUTERNAME:~0,0%OK"]],
      terminal: { keymap: [["F9", "echo KEYMAP_%COMPUTERNAME:~0,0%OK\\r"]], log_file: log, log_timestamps: true },
    };
    const a = await startCmd(app, "Lokal cmd A", settings);
    const b = await startCmd(app, "Lokal cmd B", settings);
    await waitConnected(app, a);
    await waitConnected(app, b);
    // Inloggningsåtgärden svarar på prompten i båda.
    await app.waitForTerm(a, "LOGON_OK");
    await app.waitForTerm(b, "LOGON_OK");
    assert.equal(await app.eval(`document.querySelectorAll('[data-testid=tab][data-view=terminal]').length`), 2);

    // Kommandofönstret skickar till alla sessioner.
    await app.click(vis("[data-testid=toggle-command-window]"));
    await app.waitForElement(vis("[data-testid=command-window]"));
    await app.click(vis("[data-testid=send-all]"));
    await app.fill(vis("[data-testid=command-input]"), "echo SMOKE_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    await app.waitForTerm(a, "SMOKE_OK");
    await app.waitForTerm(b, "SMOKE_OK");
    await app.waitFor(`document.querySelector('[data-testid=status]').textContent.includes("Skickade till 2 session(er)")`, 5000, "statusraden");

    // Valda sessioner: bara A.
    await app.click(vis("[data-testid=send-some]"));
    await app.eval(`[...document.querySelectorAll('${vis("[data-testid=send-pick]")}')].find(e => e.textContent.includes("#${a}")).click()`);
    await app.fill(vis("[data-testid=command-input]"), "echo ONLYA_%COMPUTERNAME:~0,0%OK");
    await app.click(vis("[data-testid=command-send]"));
    await app.waitForTerm(a, "ONLYA_OK");
    await sleep(500);
    assert.ok(!(await app.termText(b)).includes("ONLYA_OK"), "B ska inte få kommandot");
    await app.click(vis("[data-testid=send-all]"));

    // Knappfältet: ny knapp via redigeraren, till alla sessioner, sparas i buttons.json.
    await app.click(vis("[data-testid=edit-buttons]"));
    await app.waitForElement("[data-testid=button-editor]");
    await app.click("[data-testid=button-add]");
    await app.fill("[data-testid=button-label]", "Test");
    await app.fill("[data-testid=button-text]", "echo BUTTON_%COMPUTERNAME:~0,0%OK\\r");
    await app.click("[data-testid=button-to-all]");
    await shot(app, "terminal-knappredigerare");
    await app.click("[data-testid=buttons-save]");
    await app.waitFor(`!document.querySelector('[data-testid=button-editor]')`);
    const saved = JSON.parse(readFileSync(join(app.dir, "buttons.json"), "utf8"));
    assert.deepEqual(saved.map((x) => [x.label, x.text, x.toAll]), [["Test", "echo BUTTON_%COMPUTERNAME:~0,0%OK\\r", true]]);
    await app.click(vis("[data-testid=command-button]"));
    await app.waitForTerm(a, "BUTTON_OK");
    await app.waitForTerm(b, "BUTTON_OK");

    // Tangentmappning: F9 i B skickar den mappade texten (bara till B).
    await activateSession(app, b);
    await app.key("F9");
    await app.waitForTerm(b, "KEYMAP_OK");
    await sleep(400);
    assert.ok(!(await app.termText(a)).includes("KEYMAP_OK"), "A ska inte få tangenten");
    const info = await app.invoke("term_info", { id: b });
    assert.deepEqual(info.keymap, [{ combo: "F9", data: "echo KEYMAP_%COMPUTERNAME:~0,0%OK\\r" }]);
    await shot(app, "terminal-mork");

    // Sessionsloggen innehåller utdata med tidsstämpel.
    const logFile = join(app.dir, "logs", "session-localhost.log");
    await app.waitFor(`true`);
    let text = "";
    for (let i = 0; i < 40 && !text.includes("SMOKE_OK"); i++) {
      await sleep(250);
      text = existsSync(logFile) ? readFileSync(logFile, "utf8") : "";
    }
    assert.ok(text.includes("SMOKE_OK"), `loggen saknar utdata: ${text.slice(0, 400)}`);
    assert.ok(text.split(/\r?\n/).some((l) => l.startsWith("[") && l.includes("] ") && l.includes("SMOKE_OK")), "tidsstämpel saknas i loggen");
    assert.ok(await app.eval(`!!document.querySelector('${vis("[data-testid=log-chip]")}')`), "loggindikatorn visas");

    // Ljust tema.
    await app.click(`button[aria-label="Byt tema"]`);
    await sleep(300);
    await shot(app, "terminal-ljus");
    await app.click(`button[aria-label="Byt tema"]`);
  });
});

test("terminalverktyg: sök, textstorlek, logga via dialogen, koppla ner och återanslut i samma flik", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const id = await startCmd(app, "Verktyg");
    await waitConnected(app, id);
    await activateSession(app, id);
    await app.type("echo FIND_%COMPUTERNAME:~0,0%ME");
    await app.key("Enter");
    await app.waitForTerm(id, "FIND_ME");

    // Sök i bufferten (Ctrl+Shift+F i terminalen).
    await app.key("f", { ctrl: true, shift: true });
    await app.waitForElement(vis("[data-testid=find-bar]"));
    await app.fill(vis("[data-testid=find-input]"), "FIND_ME");
    await app.waitFor(`document.querySelector('${vis("[data-testid=find-result]")}').textContent === "Träff"`, 5000, "sökträff");
    await app.fill(vis("[data-testid=find-input]"), "FINNS_INTE_ALLS");
    await app.waitFor(`document.querySelector('${vis("[data-testid=find-result]")}').textContent === "Ingen träff"`, 5000, "ingen träff");
    await app.key("Escape");
    await app.waitFor(`!document.querySelector('${vis("[data-testid=find-bar]")}')`);

    // Textstorlek med Ctrl+= / Ctrl+- och knappen.
    await activateSession(app, id);
    const size = () => app.eval(`window.__remotishTerms[${id}].options.fontSize`);
    const before = await size();
    await app.key("=", { ctrl: true });
    await app.waitFor(`window.__remotishTerms[${id}].options.fontSize === ${before + 1}`, 3000, "större text");
    await app.click(vis(`button[aria-label="Mindre text"]`));
    await app.click(vis(`button[aria-label="Mindre text"]`));
    await app.waitFor(`window.__remotishTerms[${id}].options.fontSize === ${before - 1}`, 3000, "mindre text");
    await app.click(vis("[data-testid=term-size]"));
    assert.equal(await size(), before);

    // Logga via dialogen till en egen fil, stoppa och läs filen.
    const logPath = join(app.dir, "manuell.log");
    await app.click(vis("[data-testid=term-log]"));
    await app.waitForElement("[data-testid=log-path]");
    await app.fill("[data-testid=log-path]", logPath);
    await app.click("[data-testid=log-start]");
    await app.waitForElement(vis("[data-testid=log-chip]"));
    await activateSession(app, id);
    await app.type("echo LOGUI_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    await app.waitForTerm(id, "LOGUI_OK");
    await sleep(300);
    await app.click(vis("[data-testid=term-log]"));
    await app.waitFor(`!document.querySelector('${vis("[data-testid=log-chip]")}')`, 5000, "loggen stoppas");
    const logged = readFileSync(logPath, "utf8");
    assert.ok(logged.includes("LOGUI_OK"), `manuell logg: ${logged.slice(0, 300)}`);

    // Snabbmenyn i terminalen har kopiera/klistra in/sök.
    await app.contextmenu(vis("[data-testid=terminal]"));
    await app.waitForElement("text=Klistra in");
    await shot(app, "terminal-snabbmeny");
    await app.key("Escape");

    // Koppla ner: fliken finns kvar med banderoll; återanslut i samma flik och samma xterm.
    await app.click(vis("[data-testid=term-disconnect]"));
    await app.waitForElement(vis("[data-testid=closed-banner]"));
    await shot(app, "terminal-frankopplad");
    const tabsBefore = await app.eval(`document.querySelectorAll('[data-testid=tab]').length`);
    await app.click(vis("[data-testid=term-reconnect]"));
    const next = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id !== ${id} && s.kind === "terminal" && s.connected)?.id)`, 20000, "ny session");
    assert.equal(await app.eval(`document.querySelectorAll('[data-testid=tab]').length`), tabsBefore, "ingen ny flik");
    assert.equal(await app.eval(`document.querySelector('${vis("[data-testid=terminal-tab]")}').dataset.session`), String(next));
    const list = await app.invoke("sessions_list");
    assert.ok(!list.some((s) => s.id === id), "den gamla sessionen är borta");
    await activateSession(app, next);
    await app.type("echo AGAIN_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    const shown = await app.waitForTerm(next, "AGAIN_OK");
    assert.ok(shown.includes("FIND_ME") && shown.includes("Återansluter"), "samma xterm med tidigare utdata");
  });
});

const VBS = `# $language = "VBScript"
# $interface = "1.0"
Sub Main
    cmd = crt.Dialog.Prompt("Kommando till alla anslutna flikar:", "VBScript-test", "echo standard", False)
    If cmd = "" Then Exit Sub
    If MsgBox("Skicka " & cmd & " till alla flikar?", vbYesNo + vbQuestion, "Bekräfta") <> vbYes Then Exit Sub
    n = 0
    For i = 1 To crt.GetTabCount
        Set t = crt.GetTab(i)
        If t.Session.Connected Then
            t.Screen.Send cmd & vbCr
            n = n + 1
        End If
    Next
    crt.Dialog.MessageBox "Skickat till " & n & " flikar", "VBScript-test"
End Sub
`;

async function answerPrompt(app, value) {
  await app.waitForElement("[data-testid=script-dialog][data-kind=prompt]", 30000);
  await app.fill("[data-testid=script-dialog-input]", value);
  await app.click("[data-testid=script-dialog-ok]");
}

async function answerButton(app, value, messageIncludes) {
  await app.waitForElement(`[data-testid=script-dialog-button][data-value="${value}"]`, 30000);
  if (messageIncludes) {
    const msg = await app.eval(`document.querySelector('[data-testid=script-dialog-message]').textContent`);
    assert.ok(msg.includes(messageIncludes), `dialogtext: ${msg}`);
  }
  await app.click(`[data-testid=script-dialog-button][data-value="${value}"]`);
  await app.waitFor(`!document.querySelector('[data-testid=script-dialog-button][data-value="${value}"]') || true`);
}

const scriptLog = `(document.querySelector('[data-testid=script-log]')?.textContent ?? "")`;

test("skript: Rhai, exempelskriptet SendCommandToAllTabs.py och VBScript med dialoger besvarade i gränssnittet", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const dir = mkdtempSync(join(tmpdir(), "remotish-skript-"));
    const a = await startCmd(app, "Skript A");
    const b = await startCmd(app, "Skript B");
    await waitConnected(app, a);
    await waitConnected(app, b);
    await waitScreen(app, a, ">");
    await waitScreen(app, b, ">");
    await activateSession(app, b);

    // Rhai mot aktiv session (B).
    const rhai = join(dir, "rök.rhai");
    writeFileSync(rhai, `send("echo SCRIPT_%COMPUTERNAME:~0,0%OK\\r"); if !wait_for("SCRIPT_OK", 15) { throw "inget svar"; } log("klart");`);
    await app.click(`button[aria-label="Skript"]`);
    await app.waitForElement(vis("[data-testid=scripts-page]"));
    await app.fill(vis("[data-testid=script-path]"), rhai);
    await app.click(vis("[data-testid=script-run]"));
    await app.waitFor(`${scriptLog}.includes("klart") && ${scriptLog}.includes("Skriptet rök.rhai är klart")`, 30000, "Rhai-skriptet blir klart");
    assert.ok((await screen(app, b)).includes("SCRIPT_OK"));
    assert.ok(!(await screen(app, a)).includes("SCRIPT_OK"), "Rhai kör bara mot aktiv session");

    // Ett installerat exempelskript i Python (kompatibilitet), oförändrat: Prompt → Ja/Nej → MessageBox.
    const bundled = "C:\\Program Files\\VanDyke Software\\SecureCRT\\Scripts\\SendCommandToAllTabs.py";
    if (existsSync(bundled)) {
      await app.fill(vis("[data-testid=script-path]"), bundled);
      await app.click(vis("[data-testid=script-run]"));
      await answerPrompt(app, "echo PY_%COMPUTERNAME:~0,0%OK");
      await app.waitForElement(`[data-testid=script-dialog-button][data-value="6"]`, 30000);
      await shot(app, "skript-dialog");
      await answerButton(app, 6, "__ALL__");
      await answerButton(app, 1, "echo PY_");
      await app.waitFor(`${scriptLog}.includes("Skriptet SendCommandToAllTabs.py är klart")`, 30000, "Python-skriptet blir klart");
      await waitScreen(app, a, "PY_OK");
      await waitScreen(app, b, "PY_OK");
    } else if (process.env.REMOTISH_REQUIRE_INTEGRATION) {
      throw new Error(`Exempelskriptet saknas: ${bundled}`);
    }

    // VBScript i Windows egen motor med dialoger (Prompt, MsgBox, MessageBox).
    // Skriptet aktiverade flikarna (tab.Activate()); tillbaka till skriptsidan.
    await app.click(`button[aria-label="Skript"]`);
    const view = await app.invoke("scripts_view");
    if (view.vbscript) {
      const vbs = join(dir, "dialoger.vbs");
      writeFileSync(vbs, VBS);
      await app.fill(vis("[data-testid=script-path]"), vbs);
      await app.click(vis("[data-testid=script-run]"));
      await answerPrompt(app, "echo VBS_%COMPUTERNAME:~0,0%OK");
      await answerButton(app, 6, "till alla flikar");
      await answerButton(app, 1, "Skickat till 2 flikar");
      await app.waitFor(`${scriptLog}.includes("Skriptet dialoger.vbs är klart")`, 30000, "VBScript blir klart");
      await waitScreen(app, a, "VBS_OK");
      await waitScreen(app, b, "VBS_OK");
    } else if (process.env.REMOTISH_REQUIRE_INTEGRATION) {
      throw new Error("VBScript-motorn saknas");
    }

    // Stoppa ett skript som väntar.
    await app.click(`button[aria-label="Skript"]`);
    const waiting = join(dir, "väntar.rhai");
    writeFileSync(waiting, `wait_for("kommer aldrig", 120);`);
    await app.fill(vis("[data-testid=script-path]"), waiting);
    await app.click(vis("[data-testid=script-run]"));
    await app.waitForElement(vis("[data-testid=running-script]"));
    await shot(app, "skript-sida");
    await app.click(vis("[data-testid=script-stop-all]"));
    await app.waitFor(`${scriptLog}.includes("Skriptet väntar.rhai stoppades")`, 15000, "skriptet stoppas");
    await app.waitFor(`!document.querySelector('${vis("[data-testid=running-script]")}')`, 5000);
    // Den senaste skriptfilen sparas i listan över senaste skript.
    assert.ok((await app.invoke("scripts_view")).recent.some((r) => r.endsWith("väntar.rhai")));
  });
});

/** TCP-brygga till ett kommando i Docker (`docker exec -i …`), binärsäker. */
function dockerBridge(args) {
  return new Promise((resolve) => {
    const server = net.createServer((sock) => {
      const child = spawn("docker", args, { stdio: ["pipe", "pipe", "ignore"] });
      sock.pipe(child.stdin);
      child.stdout.pipe(sock);
      child.on("exit", () => sock.end());
      sock.on("error", () => child.kill());
      child.stdin.on("error", () => {});
    });
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

const docker = (...args) => execFileSync("docker", args, { maxBuffer: 64 << 20 });

test("ZMODEM: tar emot från riktig sz och skickar till rz", async (t) => {
  const container = needServer(t, "REMOTISH_TEST_ZMODEM_CONTAINER")?.[0];
  if (!container) return;
  await withApp(t, OPTS, async (app) => {
    // sz → appen: filen hamnar i nedladdningsmappen (REMOTISH_DOWNLOAD_DIR).
    docker("exec", container, "sh", "-c", "head -c 150000 /dev/urandom > /tmp/remotish-zm.bin");
    const facit = join(app.dir, "zm-facit.bin");
    docker("cp", `${container}:/tmp/remotish-zm.bin`, facit);
    const expected = readFileSync(facit);
    assert.equal(expected.length, 150000);
    const sz = await dockerBridge(["exec", "-i", container, "sz", "-b", "/tmp/remotish-zm.bin"]);
    const rid = await app.invoke("term_start", { title: "ZMODEM sz", settings: { protocol: "Raw", host: "127.0.0.1", port: sz.address().port }, password: null });
    const got = join(app.dir, "downloads", "remotish-zm.bin");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("zmodem_state", {id: ${rid}}).then(z => z.state === "idle" && z.saved.length === 1)`, 60000, "ZMODEM-mottagningen blir klar");
    assert.ok(readFileSync(got).equals(expected), "mottagen fil är bytevis lika");
    const z = await app.invoke("zmodem_state", { id: rid });
    assert.equal(z.filesDone, 1);
    assert.match(z.message, /klar/);
    sz.close();

    // appen → rz: fjärrsidan väntar på filer; filvalet görs (som från filväljaren) och filen kommer fram.
    const upload = join(app.dir, "rz-upp.bin");
    const data = randomBytes(80000);
    writeFileSync(upload, data);
    const rz = await dockerBridge(["exec", "-i", container, "sh", "-c", "mkdir -p /tmp/rzup && cd /tmp/rzup && rm -f ./* && exec rz -b -y"]);
    const sid = await app.invoke("term_start", { title: "ZMODEM rz", settings: { protocol: "Raw", host: "127.0.0.1", port: rz.address().port }, password: null });
    await app.waitForElement(vis(`[data-testid=zmodem-card][data-state=picking]`), 30000);
    await shot(app, "zmodem-valj-filer");
    await app.invoke("zmodem_send_files", { id: sid, paths: [upload] });
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("zmodem_state", {id: ${sid}}).then(z => z.state === "idle")`, 60000, "ZMODEM-sändningen blir klar");
    let remote = "";
    for (let i = 0; i < 40; i++) {
      try {
        remote = docker("exec", container, "sha256sum", "/tmp/rzup/rz-upp.bin").toString().split(" ")[0];
        if (remote) break;
      } catch {
        // filen skrivs fortfarande
      }
      await sleep(250);
    }
    assert.equal(remote, createHash("sha256").update(data).digest("hex"), "filen kom fram till rz bytevis lika");
    rz.close();
  });
});

async function freeUdpPort() {
  return new Promise((res) => {
    const s = dgram.createSocket("udp4");
    s.bind(0, "127.0.0.1", () => {
      const p = s.address().port;
      s.close(() => res(p));
    });
  });
}

test("TFTP-servern: get och put med busybox i Docker", async (t) => {
  if (!needServer(t, "REMOTISH_TEST_TFTP")) return;
  await withApp(t, OPTS, async (app) => {
    const root = mkdtempSync(join(tmpdir(), "remotish-tftp-"));
    const content = Buffer.from(Array.from({ length: 3000 }, (_, i) => 65 + (i % 26)));
    writeFileSync(join(root, "config.txt"), content);
    const port = await freeUdpPort();
    await app.click(`button[aria-label="Filöverföring"]`);
    await app.waitForElement(vis("[data-testid=transfer-page]"));
    await app.fill(vis("[data-testid=tftp-root]"), root);
    await app.fill(vis("[data-testid=tftp-port]"), String(port));
    // Docker Desktops UDP-proxy kräver svar från samma port.
    await app.click(vis("[data-testid=tftp-single]"));
    await app.click(vis("[data-testid=tftp-start]"));
    await app.waitFor(`document.querySelector('${vis("[data-testid=tftp-state]")}').textContent.includes("Körs")`, 10000, "servern startar");
    const got = execFileSync("docker", ["run", "--rm", "busybox:latest", "sh", "-c", `tftp -g -r config.txt -l /tmp/c host.docker.internal ${port} && cat /tmp/c`]);
    assert.ok(got.equals(content), "hämtad fil skiljer sig");
    execFileSync("docker", ["run", "--rm", "busybox:latest", "sh", "-c", `printf 'PUT-FRAN-BUSYBOX' > /tmp/u && tftp -p -l /tmp/u -r uppladdad.txt host.docker.internal ${port}`]);
    await app.waitFor(`document.querySelector('${vis("[data-testid=tftp-log]")}').textContent.includes("put uppladdad.txt klar")`, 10000, "put i loggen");
    assert.equal(readFileSync(join(root, "uppladdad.txt"), "utf8"), "PUT-FRAN-BUSYBOX");
    assert.ok(await app.eval(`document.querySelector('${vis("[data-testid=tftp-log]")}').textContent.includes("get config.txt klar")`));
    await shot(app, "filoverforing");
    await app.click(vis("[data-testid=tftp-stop]"));
    await app.waitFor(`document.querySelector('${vis("[data-testid=tftp-state]")}').textContent.includes("Stoppad")`);
  });
});

/** SFTP-post i listan. */
const entry = (name) => vis(`[data-testid=sftp-entry][data-name="${name}"]`);

test("SFTP-flik: mapp, uppladdning genom att släppa filer, nedladdning, byt namn och ta bort", async (t) => {
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const [host, port, user, password] = ssh;
  await withApp(t, OPTS, async (app) => {
    const id = await app.invoke("term_start", { title: "SFTP-test", settings: { protocol: "Sftp", host, port: Number(port), username: user }, password });
    await app.waitForElement(vis(`[data-testid=sftp-tab][data-session="${id}"]`));
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sftp_view", {id: ${id}}).then(v => v.connected && v.path && !v.busy)`, 30000, "SFTP ansluter");
    const home = (await app.invoke("sftp_view", { id })).path;

    // Ny mapp och gå in i den.
    const folder = `remotish-e2e-${Date.now()}`;
    await app.click(vis("[data-testid=sftp-mkdir]"));
    await app.fill("[data-testid=prompt-input]", folder);
    await app.click("[data-testid=prompt-ok]");
    await app.waitForElement(entry(folder), 15000);
    await app.dblclick(entry(folder));
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sftp_view", {id: ${id}}).then(v => v.path.endsWith("/${folder}") && !v.busy)`, 15000, "navigera in i mappen");

    // Släpp en fil från "Utforskaren" (HTML5-släpp med filinnehåll) och ladda upp en sökväg.
    await app.eval(`(() => { const dt = new DataTransfer(); dt.items.add(new File([new TextEncoder().encode("Remotish SFTP släppt")], "släppt fil.txt")); const el = document.querySelector('${vis("[data-testid=sftp-tab]")}'); el.dispatchEvent(new DragEvent("dragover", {bubbles: true, cancelable: true, dataTransfer: dt})); el.dispatchEvent(new DragEvent("drop", {bubbles: true, cancelable: true, dataTransfer: dt})); })()`);
    await app.waitForElement(entry("släppt fil.txt"), 15000);
    const big = join(app.dir, "stor.bin");
    const bigData = randomBytes(1 << 20);
    writeFileSync(big, bigData);
    await app.invoke("sftp_upload", { id, paths: [big] });
    await app.waitForElement(entry("stor.bin"), 20000);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sftp_view", {id: ${id}}).then(v => v.entries.some(e => e.name === "stor.bin" && e.size === ${1 << 20}) && v.transfers.every(t => t.done))`, 20000, "uppladdningen klar");
    assert.ok(await app.eval(`!!document.querySelector('${vis("[data-testid=sftp-transfers]")}')`), "förloppen visas");
    await shot(app, "sftp");

    // Ladda ned båda (markera med Ctrl) till nedladdningsmappen och jämför.
    await app.click(entry("stor.bin"));
    await app.eval(`document.querySelector('${entry("släppt fil.txt")}').dispatchEvent(new MouseEvent("click", {bubbles: true, ctrlKey: true}))`);
    await app.click(vis("[data-testid=sftp-download]"));
    const dl = join(app.dir, "downloads");
    for (let i = 0; i < 80 && !(existsSync(join(dl, "stor.bin")) && readFileSync(join(dl, "stor.bin")).length === bigData.length && existsSync(join(dl, "släppt fil.txt"))); i++) await sleep(250);
    assert.ok(readFileSync(join(dl, "stor.bin")).equals(bigData), "nedladdad fil är bytevis lika");
    assert.equal(readFileSync(join(dl, "släppt fil.txt"), "utf8"), "Remotish SFTP släppt");

    // Byt namn och ta bort.
    await app.click(entry("släppt fil.txt"));
    await app.click(vis("[data-testid=sftp-rename]"));
    await app.fill("[data-testid=prompt-input]", "omdöpt.txt");
    await app.click("[data-testid=prompt-ok]");
    await app.waitForElement(entry("omdöpt.txt"), 15000);
    for (const n of ["omdöpt.txt", "stor.bin"]) {
      await app.click(entry(n));
      await app.click(vis("[data-testid=sftp-delete]"));
      await app.click("[data-testid=prompt-ok]");
      await app.waitFor(`!document.querySelector('${entry(n)}')`, 15000, `${n} tas bort`);
    }
    await app.click(vis("[data-testid=sftp-up]"));
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sftp_view", {id: ${id}}).then(v => v.path === ${JSON.stringify(home)} && !v.busy)`, 15000, "upp en nivå");
    await app.click(entry(folder));
    await app.click(vis("[data-testid=sftp-delete]"));
    await app.click("[data-testid=prompt-ok]");
    await app.waitFor(`!document.querySelector('${entry(folder)}')`, 15000, "mappen tas bort");
  });
});

test("SSH: lösenordsdialog, sparad anslutning med hopp-värd och portforward, Öppna SFTP från trädet", async (t) => {
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const [host, port, user, password] = ssh;
  await withApp(t, OPTS, async (app) => {
    // Snabbanslutning → lösenordsdialog → terminal.
    await app.key("k", { ctrl: true });
    await app.fill("[data-testid=palette-input]", `ssh://${user}@${host}:${port}`);
    await app.key("Enter");
    await app.waitForElement("[data-testid=password-input]");
    await app.fill("[data-testid=password-input]", password);
    await app.click("[data-testid=password-ok]");
    const s1 = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.protocol === "Ssh" && s.connected)?.id)`, 30000, "SSH ansluter");
    await activateSession(app, s1);
    await app.type("echo SSH_$((40+2))");
    await app.key("Enter");
    await app.waitForTerm(s1, "SSH_42");

    // Sparad anslutning: inloggningsuppgift + hopp-värd + lokal portforward.
    const tree = await app.invoke("tree_get");
    const conns = tree.find((n) => n.kind === "folder-connections").id;
    const creds = tree.find((n) => n.kind === "folder-credentials").id;
    const cred = await app.invoke("item_save", { request: { kind: "credential", id: null, parent: creds, name: "SSH-konto", username: user, password } });
    const jump = await app.invoke("item_save", { request: { kind: "connection", id: null, parent: conns, name: "Hopp-värd", settings: { protocol: "Ssh", host, port: Number(port), credential_id: cred } } });
    const fwdPort = await new Promise((r) => {
      const s = net.createServer();
      s.listen(0, "127.0.0.1", () => {
        const p = s.address().port;
        s.close(() => r(p));
      });
    });
    // Målet 127.0.0.1:2222 nås bara inifrån servern, alltså bara genom hopp-värden.
    const target = await app.invoke("item_save", {
      request: {
        kind: "connection",
        id: null,
        parent: conns,
        name: "SSH-mål",
        settings: { protocol: "Ssh", host: "127.0.0.1", port: 2222, credential_id: cred, jump_host: jump, port_forwards: [{ Local: { bind_port: fwdPort, host: "127.0.0.1", port: 2222 } }] },
      },
    });
    const req = await app.invoke("connect", { id: target, protocol: null });
    assert.equal(req, null, "sparat lösenord används");
    const s2 = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.connection === ${JSON.stringify(target)} && s.connected)?.id)`, 30000, "SSH via hopp-värd");
    await activateSession(app, s2);
    await app.type("echo JUMP_$((1+1))");
    await app.key("Enter");
    await app.waitForTerm(s2, "JUMP_2");
    const banner = await new Promise((resolve, reject) => {
      const c = net.connect(fwdPort, "127.0.0.1");
      c.once("data", (d) => (resolve(d.toString()), c.destroy()));
      c.once("error", reject);
      setTimeout(() => reject(new Error("ingen banner via portforward")), 10000);
    });
    assert.match(banner, /^SSH-2\.0/, "portforwarden når sshd");

    // Öppna SFTP från trädets snabbmeny (samma anslutning, hopp-värd och inloggning).
    await app.waitFor(`[...document.querySelectorAll("[data-testid=tree-item] .text")].some(e => e.textContent.trim() === "SSH-mål")`, 10000, "anslutningen i trädet");
    await app.eval(`(() => { const el = [...document.querySelectorAll("[data-testid=tree-item]")].find(e => e.querySelector(".text")?.textContent.trim() === "SSH-mål"); const r = el.getBoundingClientRect(); el.dispatchEvent(new MouseEvent("contextmenu", {bubbles: true, clientX: r.left + 20, clientY: r.top + 10})); })()`);
    await app.click("text=Öppna SFTP");
    const sftp = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.kind === "sftp")?.id)`, 15000, "SFTP-flik");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sftp_view", {id: ${sftp}}).then(v => v.connected && v.entries.length >= 0 && v.path)`, 30000, "SFTP via hopp-värd");
  });
});

/** Lokala testservrar för Raw, Telnet (med terminaltyp) och Rlogin (RFC 1282). */
function lineServer(onConnect, onLine) {
  return new Promise((resolve) => {
    const server = net.createServer((sock) => {
      let buf = Buffer.alloc(0);
      const st = { ready: false, sock, data: Buffer.alloc(0) };
      onConnect(st);
      sock.on("data", (d) => {
        if (!st.ready) {
          st.data = Buffer.concat([st.data, d]);
          onConnect(st);
          if (!st.ready) return;
          d = st.rest ?? Buffer.alloc(0);
        }
        buf = Buffer.concat([buf, d]);
        let i;
        while ((i = buf.indexOf(13)) >= 0) {
          const line = buf.subarray(0, i).toString().replace(/\0/g, "").replace(/^\n/, "");
          buf = buf.subarray(i + 1);
          onLine(sock, line);
        }
      });
      sock.on("error", () => {});
    });
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

test("Raw, Telnet och Rlogin mot lokala testservrar", async (t) => {
  // Raw: ren TCP.
  const raw = await lineServer(
    (st) => {
      if (!st.started) {
        st.started = true;
        st.ready = true;
        st.sock.write("RAW-READY\r\n");
      }
    },
    (sock, line) => sock.write(`RAW-ECHO:${line}\r\n`),
  );
  // Telnet: be om terminaltyp och vänta på svaret.
  const telnet = await lineServer(
    (st) => {
      if (!st.started) {
        st.started = true;
        st.sock.write(Buffer.from([255, 253, 24, 255, 250, 24, 1, 255, 240]));
        return;
      }
      const i = st.data.indexOf(Buffer.from([255, 250, 24, 0]));
      const j = i >= 0 ? st.data.indexOf(Buffer.from([255, 240]), i) : -1;
      if (j > 0) {
        st.ready = true;
        st.rest = Buffer.alloc(0);
        st.sock.write(`TELNET term=${st.data.subarray(i + 4, j).toString()}\r\nlogin: `);
      }
    },
    (sock, line) => sock.write(`\r\nHEJ ${line.replace(/[^\x20-\x7e]/g, "")}\r\n`),
  );
  // Rlogin: handslag \0lokal\0fjärr\0terminal/hastighet\0, svar \0.
  const rlogin = await lineServer(
    (st) => {
      if (st.data.length && st.data.filter((b) => b === 0).length >= 4) {
        const [, local, remote, term] = st.data.toString().split("\0");
        st.ready = true;
        st.rest = Buffer.alloc(0);
        st.sock.write(`\0RLOGIN local=${local ? "ja" : "nej"} remote=${remote} term=${term}\r\n$ `);
      }
    },
    (sock, line) => sock.write(`\r\nRLOGIN-ECHO:${line}\r\n$ `),
  );
  try {
    await withApp(t, OPTS, async (app) => {
      const r = await app.invoke("term_start", { title: "Raw", settings: { protocol: "Raw", host: "127.0.0.1", port: raw.address().port }, password: null });
      await app.waitForTerm(r, "RAW-READY");
      await activateSession(app, r);
      await app.type("hej raw");
      await app.key("Enter");
      await app.waitForTerm(r, "RAW-ECHO:hej raw");

      const tn = await app.invoke("term_start", { title: "Telnet", settings: { protocol: "Telnet", host: "127.0.0.1", port: telnet.address().port }, password: null });
      await app.waitForTerm(tn, "TELNET term=XTERM");
      await activateSession(app, tn);
      await app.type("operatör");
      await app.key("Enter");
      await app.waitForTerm(tn, "HEJ operat");

      const rl = await app.invoke("term_start", { title: "Rlogin", settings: { protocol: "Rlogin", host: "127.0.0.1", port: rlogin.address().port, username: "admin" }, password: null });
      await app.waitForTerm(rl, "RLOGIN local=ja remote=admin term=xterm-256color/38400");
      await activateSession(app, rl);
      await app.type("show version");
      await app.key("Enter");
      await app.waitForTerm(rl, "RLOGIN-ECHO:show version");
      const list = await app.invoke("sessions_list");
      assert.deepEqual(list.filter((s) => [r, tn, rl].includes(s.id)).map((s) => [s.protocol, s.connected]), [["Raw", true], ["Telnet", true], ["Rlogin", true]]);
    });
  } finally {
    raw.close();
    telnet.close();
    rlogin.close();
  }
});
