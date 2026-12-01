// Helhetstester för skriptobjektet crt i appen (funktionslistan i docs/intern #86, #89, #92,
// #97, #98): JScript med `# $language = "JScript"`, `crt.Window` (utan att fönstret kommer fram eller
// tar fokus), `Screen.SendSpecial` med specialnamnen (VT, Telnet-kommandon, webbvyns MENU_/SB_),
// `Tab.ConnectSftp` som returnerar SFTP-fliken, VRALib (`VRALib.Connection`, `GlobalConfig`) och
// `crt.Config`.
//
// SSH-delarna kräver REMOTISH_TEST_SSH=värd,port,användare,lösenord.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import { withApp, needServer, sleep } from "./harness.mjs";

const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;

function startCmd(app, title) {
  return app.invoke("term_start", {
    title,
    settings: { protocol: "LocalShell", host: "localhost", shell_path: "cmd.exe", shell_args: ["/d"], terminal: {} },
    password: null,
  });
}

function waitConnected(app, id, timeout = 30000) {
  return app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${id})?.connected)`, timeout, `session ${id} ansluten`);
}

async function waitScreen(app, id, text, timeout = 20000) {
  return app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${id}}).then(t => t.includes(${JSON.stringify(text)}))`, timeout, `skärm ${id} visar ${text}`);
}

/** Gör fliken aktiv i webbvyn (skriptets flik); fokus stannar i webbvyn, inte i Windows. */
async function activateSession(app, id) {
  await app.eval(`(() => { const p = document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]'); const tabs = [...document.querySelectorAll('[data-testid=tab]')]; const panes = [...document.querySelectorAll('[data-testid=pane]')]; tabs[panes.indexOf(p)].click(); })()`);
  await app.waitFor(`!document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]').classList.contains("hidden")`, 5000, `fliken ${id} visas`);
}

/** Kör en skriptfil och väntar tills den är klar; returnerar loggraderna för skriptet. */
async function runScript(app, path, timeout = 90000) {
  const id = await app.invoke("script_run_file", { path, args: null });
  await app.waitFor(`window.__TAURI_INTERNALS__.invoke("scripts_view").then(v => !v.running.some(r => r.id === ${id}))`, timeout, `skriptet ${path} blir klart`);
  const name = path.split(/[\\/]/).pop();
  const view = await app.invoke("scripts_view");
  const lines = view.log.filter((l) => l.script === name).map((l) => l.text);
  assert.ok(lines.some((l) => l.includes("är klart")), `skriptet misslyckades: ${lines.join(" | ")}`);
  return lines;
}

const readUtf16 = (p) => readFileSync(p, "utf16le").replace(/^﻿/, "");

/** Processen som äger förgrundsfönstret (Win32 GetForegroundWindow). */
function foregroundPid() {
  const ps = `Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);'; $p = 0; [void][W.U]::GetWindowThreadProcessId([W.U]::GetForegroundWindow(), [ref]$p); $p`;
  return Number(execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", ps], { windowsHide: true }).toString().trim());
}

test("JScript: rubrik, crt-objekten, crt.Window i bakgrundsläget och Screen.SendSpecial", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const dir = mkdtempSync(join(tmpdir(), "remotish-jscript-"));
    const a = await startCmd(app, "JS-flik");
    await waitConnected(app, a);
    await waitScreen(app, a, ">");
    await activateSession(app, a);
    const out = join(dir, "resultat.txt");
    const js = join(dir, "test.js");
    writeFileSync(
      js,
      `# $language = "JScript"
# $interface = "1.0"
var fso = new ActiveXObject("Scripting.FileSystemObject");
var out = fso.CreateTextFile(${JSON.stringify(out)}, true, true);
function say(s) { out.WriteLine(s); }

function main() {
  var scr = crt.Screen;
  scr.Synchronous = true;
  scr.Send("for /L %i in (1,1,80) do @echo rad %i\\r");
  scr.Send("echo JS_%COMPUTERNAME:~0,0%OK\\r");
  say("vänta " + scr.WaitForStrings(["JS_OK", "aldrig"], 20));
  scr.Send("echo SP_");
  scr.SendSpecial("VT_KEYPAD_4");
  scr.SendSpecial("VT_KEYPAD_2");
  scr.SendSpecial("VT_KEYPAD_ENTER");
  say("keypad " + scr.WaitForString("SP_42", 20));
  try { scr.SendSpecial("TN_ARE_YOU_THERE"); say("tn utan fel"); } catch (e) { say("tn: " + e.message); }
  try { scr.SendSpecial("FINNS_INTE"); say("okänt utan fel"); } catch (e) { say("okänt: " + e.message); }
  try { scr.SendSpecial("MENU_THEMES_AQUA"); } catch (e) { say("tema: " + (e.message.indexOf("färgteman") > 0)); }
  scr.SendSpecial("MENU_ZOOM_IN");
  scr.SendSpecial("MENU_SELECT_ALL");
  scr.SendSpecial("SB_PAGE_UP");
  var w = crt.Window;
  var before = w.Caption;
  w.Caption = "Remotish skripttest";
  say("rubrik " + before + " -> " + w.Caption);
  say("läge " + w.State);
  w.Show(2); say("min " + w.State + " " + w.Active);
  w.Show(3); say("max " + w.State);
  w.Activate(); say("aktiv " + w.State + " " + w.Active);
  w.Show(1); say("normal " + w.State);
  try { w.Show(9); } catch (e) { say("ogiltigt läge"); }
  w.Caption = before;
  say("tillbaka " + w.Caption);
  out.Close();
}
`,
    );
    const pidBefore = foregroundPid();
    await runScript(app, js);
    const lines = readUtf16(out).trim().split(/\r?\n/);
    assert.deepEqual(lines, [
      "vänta 1",
      "keypad true",
      "tn: SendSpecial(TN_ARE_YOU_THERE) kräver en Telnet-session",
      "okänt: SendSpecial: okänt namn FINNS_INTE",
      "tema: true",
      "rubrik Remotish -> Remotish skripttest",
      "läge 1",
      "min 2 false",
      "max 3",
      "aktiv 3 true",
      "normal 1",
      "ogiltigt läge",
      "tillbaka Remotish",
    ]);
    // Fönstret kom aldrig fram: förgrundsfönstret tillhör inte appen (och har inte bytts av appen).
    const pidAfter = foregroundPid();
    assert.notEqual(pidAfter, app.proc.pid, "appens fönster fick fokus");
    assert.ok(pidAfter === pidBefore || pidAfter !== app.proc.pid);
    // Webbvyns funktioner: zoom, markera allt och rullning uppåt.
    await app.waitFor(`(window.__remotishSpecials ?? []).join(",") === "MENU_ZOOM_IN,MENU_SELECT_ALL,SB_PAGE_UP"`, 10000, "webbvyn fick MENU_/SB_-namnen");
    assert.equal(await app.eval(`document.querySelector('[data-testid=pane]:not(.hidden) [data-testid=term-size]').textContent.trim()`), "15");
    // Markeringen tas bort av ny utdata; markera igen när skalet är tyst.
    const sel = join(dir, "markera.py");
    writeFileSync(sel, 'crt.Screen.SendSpecial("MENU_SELECT_ALL")\n');
    await runScript(app, sel);
    await app.waitFor(`window.__remotishTerms[${a}].hasSelection() && window.__remotishTerms[${a}].getSelection().includes("SP_42")`, 10000, "MENU_SELECT_ALL markerade bufferten");
    const y = await app.eval(`(() => { const b = window.__remotishTerms[${a}].buffer.active; return [b.viewportY, b.baseY]; })()`);
    assert.ok(y[0] < y[1], `SB_PAGE_UP rullade inte: ${y}`);
  });
});

/** Telnet-server som samlar mottagna byte. */
function telnetServer() {
  return new Promise((resolve) => {
    const conns = [];
    const server = net.createServer((sock) => {
      const c = { sock, data: Buffer.alloc(0) };
      conns.push(c);
      sock.on("data", (d) => (c.data = Buffer.concat([c.data, d])));
      sock.on("error", () => {});
      sock.write("login: ");
    });
    server.conns = conns;
    const close = server.close.bind(server);
    server.close = () => {
      for (const c of conns) c.sock.destroy();
      return close();
    };
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

test("SendSpecial i Telnet: TN_*-kommandon och MENU_SEND_BREAK blir IAC-kommandon, VT_PF1 en tangentkod", async (t) => {
  const server = await telnetServer();
  t.after(() => server.close());
  await withApp(t, OPTS, async (app) => {
    const dir = mkdtempSync(join(tmpdir(), "remotish-telnet-special-"));
    const id = await app.invoke("term_start", { title: "Telnet", settings: { protocol: "Telnet", host: "127.0.0.1", port: server.address().port, terminal: {} }, password: null });
    await waitConnected(app, id);
    await waitScreen(app, id, "login:");
    await activateSession(app, id);
    const py = join(dir, "special.py");
    writeFileSync(
      py,
      `# $language = "Python3"
for n in ["TN_ARE_YOU_THERE", "MENU_SEND_BREAK", "TN_INTERRUPT_PROCESS", "TN_ABORT_OUTPUT", "TN_SYNCH", "VT_PF1", "VT_F20"]:
    crt.Screen.SendSpecial(n)
crt.Screen.Send("x")
`,
    );
    await runScript(app, py);
    const c = server.conns[0];
    const end = Date.now() + 10000;
    while (!c.data.includes(Buffer.from("x")) && Date.now() < end) await sleep(100);
    // (Fönsterstorleken, IAC SB NAWS, kan komma emellan; kommandona kommer i ordning.)
    assert.ok(c.data.includes(Buffer.from([255, 246, 255, 243, 255, 244, 255, 245, 255, 242])), `fick ${c.data.toString("hex")}`);
    assert.ok(c.data.includes(Buffer.from("\x1bOP\x1b[34~x", "latin1")), `fick ${c.data.toString("hex")}`);
    assert.ok(!c.data.includes(Buffer.from([255, 255, 246])), "IAC dubblerades");
  });
});

test("Tab.ConnectSftp returnerar SFTP-fliken med en sftp>-kommandorad för skriptet", async (t) => {
  const [host, port, user, pw] = needServer(t, "REMOTISH_TEST_SSH");
  await withApp(t, OPTS, async (app) => {
    const dir = mkdtempSync(join(tmpdir(), "remotish-sftp-skript-"));
    writeFileSync(join(dir, "upp.txt"), "från skriptet\n");
    const id = await app.invoke("term_start", { title: "SSH-flik", settings: { protocol: "Ssh", host, port: Number(port), username: user, terminal: {} }, password: pw });
    await waitConnected(app, id);
    await activateSession(app, id);
    const out = join(dir, "resultat.txt");
    const py = join(dir, "sftp.py");
    writeFileSync(
      py,
      `# $language = "Python3"
t = crt.GetScriptTab()
s = t.ConnectSftp()
r = ["%d %d %s %s %s" % (t.Index, s.Index, s.Caption.endswith("(SFTP)"), s.Session.Connected, s.Index == crt.GetTabCount())]
scr = s.Screen
scr.Synchronous = True
def cmd(c):
    scr.Send(c + "\\r")
    return scr.ReadString("sftp> ", 30)
cmd("lcd " + ${JSON.stringify(dir)})
cmd("mkdir remotish-sftp-e2e")
cmd("cd remotish-sftp-e2e")
r.append(cmd("pwd").strip())
r.append(cmd("put upp.txt").strip())
r.append(cmd("ls").strip())
cmd("get upp.txt ned.txt")
cmd("rm upp.txt")
cmd("cd ..")
cmd("rmdir remotish-sftp-e2e")
r.append(cmd("finns").strip())
n = crt.GetTabCount()
scr.Send("exit\\r")
crt.Sleep(1000)
r.append("%d %d" % (n, crt.GetTabCount()))
import json
open(${JSON.stringify(out)}, "w", encoding="utf-8").write(json.dumps(r))
`,
    );
    await runScript(app, py);
    const r = JSON.parse(readFileSync(out, "utf8"));
    assert.equal(r[0], "1 2 True True True", r.join(" | "));
    assert.match(r[1], /^pwd\r\nRemote working directory: \/.*\/remotish-sftp-e2e$/);
    assert.match(r[2], /^put upp\.txt\r\nUploading upp\.txt to \/.*\/remotish-sftp-e2e\/upp\.txt \(15 bytes\)$/);
    assert.equal(r[3], "ls\r\nupp.txt");
    assert.equal(r[4], "finns\r\nOkänt kommando: finns");
    assert.equal(r[5], "2 1", "exit stänger SFTP-fliken");
    assert.equal(readFileSync(join(dir, "ned.txt"), "utf8"), "från skriptet\n");
  });
});

test("VRALib i appen (VBScript): GlobalConfig pekar på appens värdnyckeldatabas, Connection.Exec och crt.Config", async (t) => {
  const [host, port, user, pw] = needServer(t, "REMOTISH_TEST_SSH");
  await withApp(t, OPTS, async (app) => {
    const dir = mkdtempSync(join(tmpdir(), "remotish-vralib-app-"));
    const out = join(dir, "resultat.txt");
    const vbs = join(dir, "vralib.vbs");
    writeFileSync(
      vbs,
      `# $language = "VBScript"
# $interface = "1.0"
Sub Main
  Set fso = CreateObject("Scripting.FileSystemObject")
  Set f = fso.CreateTextFile(${JSON.stringify(out)}, True, True)
  Set gc = CreateObject("VRALib.GlobalConfig")
  f.WriteLine gc.HostKeyDatabase.Path
  Set c = CreateObject("VRALib.Connection")
  c.AutoAcceptHostKey = True
  c.Username = ${JSON.stringify(user)}
  c.Password = ${JSON.stringify(pw)}
  c.Connect ${JSON.stringify(`${host}:${port}`)}
  Set x = c.Exec("echo VRALIB_$((40+2))")
  f.WriteLine Trim(Replace(x.StdOut.ReadAll, vbCrLf, ""))
  f.WriteLine x.ExitCode
  c.Disconnect
  crt.Config.SetOption "Copy On Select", True
  crt.Config.SetOption "Quotation Characters", "> "
  crt.Config.Save
  f.WriteLine crt.Config.GetOption("Copy On Select") & "|" & crt.Config.GetOption("Quotation Characters")
  On Error Resume Next
  y = crt.Config.GetOption("Finns Inte")
  f.WriteLine Err.Description
  f.Close
End Sub
`,
    );
    await runScript(app, vbs);
    const r = readUtf16(out).trim().split(/\r?\n/);
    const kh = join(app.dir, "known_hosts");
    assert.equal(r[0].toLowerCase(), kh.toLowerCase());
    assert.equal(r[1], "VRALIB_42");
    assert.equal(r[2], "0");
    assert.equal(r[3], "1|> ");
    assert.equal(r[4], "Okänt globalt alternativ: Finns Inte");
    // AutoAcceptHostKey sparade nyckeln i appens databas.
    assert.ok(existsSync(kh) && readFileSync(kh, "utf8").includes(`${host}:${port} `), "nyckeln sparades inte");
    const prefs = await app.invoke("term_prefs_get");
    assert.equal(prefs.copyOnSelect, true);
    assert.equal(prefs.quoteChars, "> ");
  });
});

test("crt.Window.Caption sparas och gäller efter omstart (globalt alternativ)", async (t) => {
  const dataDir = mkdtempSync(join(tmpdir(), "remotish-rubrik-"));
  const set = join(dataDir, "satt.py");
  const out = join(dataDir, "rubrik.txt");
  writeFileSync(set, 'crt.Window.Caption = "Sparad rubrik"\n');
  writeFileSync(join(dataDir, "las.py"), `open(${JSON.stringify(out)}, "w", encoding="utf-8").write(crt.Window.Caption)\n`);
  await withApp(t, { ...OPTS, dataDir }, async (app) => {
    await runScript(app, set);
  });
  await withApp(t, { ...OPTS, dataDir }, async (app) => {
    await runScript(app, join(dataDir, "las.py"));
    assert.equal(readFileSync(out, "utf8"), "Sparad rubrik");
  });
});
