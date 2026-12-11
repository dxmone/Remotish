// Helhetstester för terminalalternativen (funktionslistan i docs/intern): terminalalternativ
// (färgschema, markör, nyckelordsmarkering, lås, Answerback, teckenkodning, lokalt eko, anti-idle,
// automatisk återanslutning), loggalternativ (filnamnsvariabler, egen text, skriv över, rålogg),
// urklipp (kopiera vid markering, inklistring med fördröjning och fråga), skriptinspelning, den
// utökade skriptobjektmodellen och X/Ymodem/Kermit mot riktiga lrzsz/C-Kermit i Docker.
//
// Valfritt: REMOTISH_TEST_ZMODEM_CONTAINER (Docker-container med lrzsz och kermit).

import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { createHash, randomBytes } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import { withApp, withLocalClipboard, localClipboard, needServer, sleep } from "./harness.mjs";

const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const vis = (sel) => `[data-testid=pane]:not(.hidden) ${sel}`;
const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;

function startCmd(app, title, extra = {}, terminal = {}) {
  return app.invoke("term_start", {
    title,
    settings: { protocol: "LocalShell", host: "localhost", shell_path: "cmd.exe", shell_args: ["/d"], ...extra, terminal: { ...terminal } },
    password: null,
  });
}

function waitConnected(app, id, timeout = 20000) {
  return app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${id})?.connected)`, timeout, `session ${id} ansluten`);
}

const screen = (app, id) => app.invoke("term_screen", { id });
async function waitScreen(app, id, text, timeout = 20000) {
  return app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${id}}).then(t => t.includes(${JSON.stringify(text)}))`, timeout, `skärm ${id} visar ${text}`);
}

async function activateSession(app, id) {
  await app.eval(`(() => { const p = document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]'); const tabs = [...document.querySelectorAll('[data-testid=tab]')]; const panes = [...document.querySelectorAll('[data-testid=pane]')]; tabs[panes.indexOf(p)].click(); })()`);
  await app.waitFor(`!document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]').classList.contains("hidden")`, 5000, `fliken ${id} visas`);
  await app.eval(`window.__remotishTerms[${id}].focus()`);
  await app.waitFor(`document.activeElement?.classList.contains("xterm-helper-textarea") && document.activeElement.closest('[data-session]')?.dataset.session === "${id}"`, 5000, `terminal ${id} får fokus`);
}

async function readEventually(path, pred, timeout = 10000) {
  const end = Date.now() + timeout;
  let text = "";
  while (Date.now() < end) {
    text = existsSync(path) ? readFileSync(path, "latin1") : "";
    if (pred(text)) return text;
    await sleep(200);
  }
  return text;
}

/** En rå TCP-server som samlar mottagna bytes per anslutning; `onConnect(sock, n)` får skriva. */
function rawServer(onConnect = () => {}) {
  return new Promise((resolve) => {
    const conns = [];
    const server = net.createServer((sock) => {
      const c = { sock, data: Buffer.alloc(0), times: [] };
      conns.push(c);
      sock.on("data", (d) => {
        c.data = Buffer.concat([c.data, d]);
        c.times.push([Date.now(), d.length]);
      });
      sock.on("error", () => {});
      onConnect(sock, conns.length);
    });
    server.conns = conns;
    // Stäng även öppna anslutningar så att testprocessen kan avslutas.
    const close = server.close.bind(server);
    server.close = () => {
      for (const c of conns) c.sock.destroy();
      return close();
    };
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

async function waitData(server, pred, what, timeout = 15000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (server.conns.some((c) => pred(c.data))) return;
    await sleep(100);
  }
  throw new Error(`väntade på ${what}; fick ${JSON.stringify(server.conns.map((c) => c.data.toString("latin1")))}`);
}

test("terminalalternativ: färgschema, markör, nyckelord, lås, Answerback, teckenkodning, lokalt eko, anti-idle och automatisk återanslutning", async (t) => {
  const srv = await rawServer((sock, n) => {
    if (n === 1) {
      // Latin-1 från servern, ENQ som ska besvaras, och nyckelord som ska markeras.
      sock.write(Buffer.concat([Buffer.from("V\xE4lkommen r\xE4ksm\xF6rg\xE5s\r\n", "latin1"), Buffer.from("ERROR: disk full, warning ok\r\n"), Buffer.from([5])]));
    } else {
      sock.write("ANDRA-ANSLUTNINGEN\r\n");
    }
  });
  try {
    await withApp(t, OPTS, async (app) => {
      const id = await app.invoke("term_start", {
        title: "Terminalalternativ",
        settings: {
          protocol: "Raw",
          host: "127.0.0.1",
          port: srv.address().port,
          username: "tester",
          terminal: {
            color_scheme: "Solarized Dark",
            cursor_style: "block",
            cursor_blink: false,
            font_family: "Consolas",
            scrollback: 2500,
            encoding: "ISO-8859-1",
            answerback: "SVAR-\\u-\\c\\pEFTER\\r",
            local_echo: true,
            new_line_mode: true,
            backspace_sends_bs: true,
            keywords: [
              { text: "ERROR", regex: false, color: "#ff0000" },
              { text: "warn\\w+", regex: true, color: null },
            ],
            anti_idle: "IDLE\\r",
            anti_idle_interval: 1,
            auto_reconnect: true,
            reconnect_interval: 1,
          },
        },
        password: null,
      });
      await waitScreen(app, id, "räksmörgås");
      // Answerback med ersättningskoder: \u användaren, \c datorns
      // namn och \p en sekunds paus före resten.
      const svar = `SVAR-tester-${process.env.COMPUTERNAME}`;
      await waitData(srv, (d) => d.includes(svar) && d.indexOf("EFTER\r") > d.indexOf(svar), "Answerback");
      // Utseende från anslutningen.
      const opts = await app.eval(`(() => { const o = window.__remotishTerms[${id}].options; return [o.theme.background, o.cursorStyle, o.cursorBlink, o.fontFamily, o.scrollback]; })()`);
      assert.deepEqual(opts, ["#002b36", "block", false, "Consolas", 2500]);
      // Nyckelordsmarkering: ERROR och warning (regex), inte "ok".
      await app.waitFor(`(window.__remotishKeywordHits?.[${id}] ?? 0) === 2`, 10000, "två nyckelordsträffar");
      // Anti-idle skickar när ingen skriver.
      await waitData(srv, (d) => d.includes("IDLE\r"), "anti-idle");

      // Lokalt eko och teckenkodning: å skickas som Latin-1 (0xE5) och syns lokalt.
      await activateSession(app, id);
      // Backsteg skickar ^H och Enter CR LF ("Backsteg skickar BS", radmatningsläge).
      await app.type("hx");
      await app.key("Backspace");
      await app.type("å");
      await app.key("Enter");
      await waitData(srv, (d) => d.includes(Buffer.from("hx\x08\xE5\r\n", "latin1")), "Latin-1, ^H och CR LF från tangentbordet");
      await waitScreen(app, id, "hå");

      // Lås: inmatning går inte fram förrän sessionen låsts upp med rätt lösenord.
      await app.contextmenu(vis("[data-testid=terminal]"), { full: true });
      await app.click("text=Lås session…");
      await app.fill("[data-testid=prompt-input]", "hemligt");
      await app.click("[data-testid=prompt-ok]");
      await app.waitForElement(vis("[data-testid=locked-chip]"));
      await app.invoke("term_input", { id, data: "LAST\r" }).catch(() => {});
      await sleep(400);
      assert.ok(!srv.conns[0].data.includes("LAST"), "låst session skickar inget");
      const wrong = await app.eval(`window.__TAURI_INTERNALS__.invoke("term_unlock", {id: ${id}, password: "fel"}).then(() => "ok", (e) => String(e))`);
      assert.match(wrong, /Fel lösenord/);
      await app.click(vis("[data-testid=locked-chip]"));
      await app.fill("[data-testid=prompt-input]", "hemligt");
      await app.click("[data-testid=prompt-ok]");
      await app.waitFor(`!document.querySelector('${vis("[data-testid=locked-chip]")}')`, 5000, "upplåst");
      await app.invoke("term_input", { id, data: "UPPLAST\r" });
      await waitData(srv, (d) => d.includes("UPPLAST\r"), "inmatning efter upplåsning");

      // Automatisk återanslutning när servern stänger (men inte när användaren kopplar ner).
      srv.conns[0].sock.destroy();
      const next = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id !== ${id} && s.kind === "terminal" && s.connected)?.id)`, 20000, "automatisk återanslutning");
      await waitScreen(app, next, "ANDRA-ANSLUTNINGEN");
      assert.equal(srv.conns.length, 2);
      await app.invoke("term_disconnect", { id: next });
      await sleep(2500);
      assert.equal(srv.conns.length, 2, "ingen återanslutning efter Koppla ner");
    });
  } finally {
    srv.close();
  }
});

test("loggalternativ: filnamnsvariabler, egen text per rad/vid anslutning/frånkoppling, skriv över och rålogg", async (t) => {
  const srv = await rawServer((sock) => sock.write("\x1b[1mFETT\x1b[0m rad1\r\nrad2\r\n"));
  try {
    await withApp(t, OPTS, async (app) => {
      const dir = mkdtempSync(join(tmpdir(), "remotish-logg-"));
      writeFileSync(join(dir, "Loggtest-127.0.0.1.log"), "GAMMALT INNEHÅLL\n");
      const id = await app.invoke("term_start", {
        title: "Loggtest",
        settings: {
          protocol: "Raw",
          host: "127.0.0.1",
          port: srv.address().port,
          terminal: { log_file: join(dir, "%S-%H.log"), log_overwrite: true, log_each_line: "[%h:%m:%s] ", log_on_connect: "== ANSLUTEN %S:%P ==", log_on_disconnect: "== FRÅNKOPPLAD ==" },
        },
        password: null,
      });
      await waitScreen(app, id, "rad2");
      await app.invoke("term_disconnect", { id });
      const file = join(dir, "Loggtest-127.0.0.1.log");
      const text = await readEventually(file, (s) => s.includes("NKOPPLAD"));
      const utf = readFileSync(file, "utf8");
      assert.ok(!utf.includes("GAMMALT"), "filen skrevs över");
      assert.match(utf, new RegExp(`^== ANSLUTEN Loggtest:${srv.address().port} ==`), utf);
      assert.match(utf, /\[\d\d:\d\d:\d\d\] FETT rad1/, utf);
      assert.match(utf, /== FRÅNKOPPLAD ==/, text);

      // Rålogg via skriptets Session.Log(True, False, True): escape-sekvenserna finns kvar.
      const raw = join(dir, "raw.log");
      const id2 = await app.invoke("term_start", { title: "Rålogg", settings: { protocol: "Raw", host: "127.0.0.1", port: srv.address().port, terminal: { log_file: raw, log_raw: true } }, password: null });
      await waitScreen(app, id2, "rad2");
      const rawText = await readEventually(raw, (s) => s.includes("rad2"));
      assert.ok(rawText.includes("\x1b[1mFETT\x1b[0m"), `rålogg: ${JSON.stringify(rawText)}`);
    });
  } finally {
    srv.close();
  }
});

test("urklipp: kopiera vid markering, klistra in med högerklick, fråga vid flera rader och fördröjning per rad", async (t) => {
  const srv = await rawServer((sock) => sock.write("KOPIERA-MIG\r\n"));
  try {
    await withLocalClipboard(t, async () => {
      await withApp(t, OPTS, async (app) => {
        await app.invoke("term_prefs_set", { prefs: { copyOnSelect: true, pasteOnRightClick: true, pasteLineDelayMs: 300, pasteCharDelayMs: 0, multilinePasteConfirm: 2 } });
        const id = await app.invoke("term_start", { title: "Urklipp", settings: { protocol: "Raw", host: "127.0.0.1", port: srv.address().port }, password: null });
        await app.waitForTerm(id, "KOPIERA-MIG");
        await activateSession(app, id);
        // Kopiera vid markering.
        await app.eval(`window.__remotishTerms[${id}].select(0, 0, 11)`);
        assert.equal(await localClipboard.waitFor("KOPIERA-MIG"), "KOPIERA-MIG");

        // Högerklick klistrar in; flera rader frågar först och skickas med 300 ms mellan raderna.
        localClipboard.set("rad ett\r\nrad två\r\nrad tre");
        await app.contextmenu(vis("[data-testid=terminal]"));
        await app.waitForElement("[data-testid=prompt-ok]");
        assert.ok((await app.eval(`document.querySelector(".msg")?.textContent ?? ""`)).includes("3 rader"));
        await app.click("[data-testid=prompt-ok]");
        await waitData(srv, (d) => d.toString("utf8").includes("rad tre"), "inklistrad text");
        const c = srv.conns[0];
        assert.equal(c.data.toString("utf8"), "rad ett\rrad två\rrad tre");
        const first = c.times[0][0];
        const last = c.times[c.times.length - 1][0];
        assert.ok(last - first >= 450, `fördröjning per rad (${last - first} ms)`);

        // Avbryt i frågan skickar inget.
        const before = c.data.length;
        await app.contextmenu(vis("[data-testid=terminal]"));
        await app.waitForElement("[data-testid=prompt-ok]");
        await app.click("text=Avbryt");
        await sleep(600);
        assert.equal(c.data.length, before, "avbruten inklistring");
      });
    });
  } finally {
    srv.close();
  }
});

test("skriptinspelning och den utökade objektmodellen (Session, Tab, CommandWindow, SessionConfiguration)", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const dir = mkdtempSync(join(tmpdir(), "remotish-inspelning-"));
    const a = await startCmd(app, "Inspelning");
    await waitConnected(app, a);
    await waitScreen(app, a, ">");
    await activateSession(app, a);
    await app.invoke("script_record_start", { id: a });
    await app.waitForElement(vis("[data-testid=recording-chip]"));
    await app.type("echo REC1_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    await app.waitForTerm(a, "REC1_OK");
    await sleep(300);
    await app.type("echo REC_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    await app.waitForTerm(a, "REC_OK");
    const path = join(dir, "inspelat.py");
    const script = await app.invoke("script_record_stop", { id: a, path });
    assert.match(script, /crt\.Screen\.WaitForString\(".*>"\)/);
    assert.match(script, /crt\.Screen\.Send\("echo REC_%COMPUTERNAME:~0,0%OK\\r"\)/);
    // Det inspelade skriptet körs i en ny flik.
    const b = await startCmd(app, "Uppspelning");
    await waitConnected(app, b);
    await waitScreen(app, b, ">");
    await activateSession(app, b);
    await app.invoke("script_run_file", { path, args: null });
    await waitScreen(app, b, "REC_OK");

    // Den utökade objektmodellen från Python mot riktiga flikar.
    const conns = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections").id;
    await app.invoke("item_save", { request: { kind: "connection", id: null, parent: conns, name: "Sparad cmd", settings: { protocol: "LocalShell", host: "localhost", shell_path: "cmd.exe", shell_args: ["/d"] } } });
    const logPath = join(dir, "skriptlogg-%S.log");
    const py = join(dir, "modell.py");
    writeFileSync(
      py,
      `# $language = "Python3"
t = crt.GetScriptTab()
t.Session.SetStatusText("Skriptstatus")
t.Session.LogFileName = ${JSON.stringify(logPath)}
t.Session.Log(True)
crt.Screen.Synchronous = True
t.Screen.Send("echo MODELL_%COMPUTERNAME:~0,0%OK\\r")
t.Screen.WaitForString("MODELL_OK")
t.Session.Log(False)
lock_ok = False
t.Session.Lock("x")
locked = t.Session.Locked
t.Session.Unlock("x")
c = t.Clone()
crt.Screen.Synchronous = False
c.Caption = "Klonad flik"
cfg = crt.OpenSessionConfiguration("Sparad cmd")
cfg.SetOption("Rows", 30)
cfg.SetOption("Color Scheme", "Monokai")
cfg.Save()
crt.CommandWindow.Text = "echo CW_%COMPUTERNAME:~0,0%OK"
crt.CommandWindow.SendToAllSessions = True
crt.CommandWindow.Send()
crt.Dialog.MessageBox("klar %s %s %d %s" % (locked, c.Caption, crt.OpenSessionConfiguration("Sparad cmd").GetOption("Rows"), crt.OpenSessionConfiguration("Sparad cmd").GetOption("Color Scheme")))
`,
    );
    await activateSession(app, b);
    await app.invoke("script_run_file", { path: py, args: null });
    await app.waitForElement(`[data-testid=script-dialog-button][data-value="1"]`, 30000);
    const msg = await app.eval(`document.querySelector('[data-testid=script-dialog-message]').textContent`);
    assert.equal(msg, "klar True Klonad flik 30 Monokai");
    await app.click(`[data-testid=script-dialog-button][data-value="1"]`);
    await app.waitFor(`document.querySelector('[data-testid=script-log]') ? true : true`);
    const status = await app.eval(`[...document.querySelectorAll('[data-testid=term-status-text]')].map(e => e.textContent).join("|")`);
    assert.ok(status.includes("Skriptstatus"), status);
    const log = await readEventually(join(dir, "skriptlogg-Uppspelning.log"), (s) => s.includes("MODELL_OK"));
    assert.ok(log.includes("MODELL_OK"), log);
    const list = await app.invoke("sessions_list");
    assert.ok(list.some((s) => s.title === "Klonad flik" && s.kind === "terminal"), JSON.stringify(list.map((s) => s.title)));
    // Kommandofönstret skickade till alla terminaler (A, B och klonen).
    for (const s of list.filter((s) => s.kind === "terminal")) await waitScreen(app, s.id, "CW_OK");
  });
});

/** TCP-brygga till ett kommando i Docker (`docker exec -i …`), binärsäker. */
function dockerBridge(args) {
  return new Promise((resolve) => {
    const children = [];
    const server = net.createServer((sock) => {
      const child = spawn("docker", args, { stdio: ["pipe", "pipe", "ignore"] });
      children.push([child, sock]);
      sock.pipe(child.stdin);
      child.stdout.pipe(sock);
      child.on("exit", () => sock.end());
      sock.on("error", () => child.kill());
      child.stdin.on("error", () => {});
    });
    const close = server.close.bind(server);
    server.close = () => {
      for (const [child, sock] of children) {
        sock.destroy();
        child.kill();
      }
      return close();
    };
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

const docker = (...args) => execFileSync("docker", args, { maxBuffer: 64 << 20 });
const sha = (b) => createHash("sha256").update(b).digest("hex");

async function remoteSha(container, path) {
  for (let i = 0; i < 60; i++) {
    try {
      const out = docker("exec", container, "sha256sum", path).toString().split(" ")[0];
      if (out) return out;
    } catch {
      // skrivs fortfarande
    }
    await sleep(250);
  }
  return "";
}

test("XMODEM, YMODEM och Kermit mot riktiga lrzsz och C-Kermit (menyn och crt.FileTransfer)", async (t) => {
  const container = needServer(t, "REMOTISH_TEST_ZMODEM_CONTAINER")?.[0];
  if (!container) return;
  await withApp(t, OPTS, async (app) => {
    const xferDone = async (id) => {
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("xfer_state", {id: ${id}}).then(x => !x.active && !!x.last)`, 90000, "överföringen blir klar");
      return app.invoke("xfer_state", { id });
    };
    const raw = (port) => app.invoke("term_start", { title: "Överföring", settings: { protocol: "Raw", host: "127.0.0.1", port }, password: null });

    // sx → appen (XMODEM, filnamnet anges lokalt).
    docker("exec", container, "sh", "-c", "head -c 70001 /dev/urandom > /tmp/x.bin");
    const facit = join(app.dir, "x-facit.bin");
    docker("cp", `${container}:/tmp/x.bin`, facit);
    const sx = await dockerBridge(["exec", "-i", container, "sx", "-b", "/tmp/x.bin"]);
    const id1 = await raw(sx.address().port);
    await waitConnected(app, id1);
    const target = join(app.dir, "mottaget-x.bin");
    await app.invoke("xfer_receive", { id: id1, protocol: "xmodem", target });
    const x1 = await xferDone(id1);
    assert.match(x1.last, /klar/, x1.last);
    assert.ok(readFileSync(target).equals(readFileSync(facit)), "XMODEM-filen är bytevis lika");
    sx.close();

    // appen → rb (YMODEM, två filer med namn och storlek).
    const f1 = join(app.dir, "ett.bin");
    const f2 = join(app.dir, "två.txt");
    const d1 = randomBytes(50000);
    const d2 = Buffer.from("YMODEM från Remotish\n".repeat(300));
    writeFileSync(f1, d1);
    writeFileSync(f2, d2);
    const rb = await dockerBridge(["exec", "-i", container, "sh", "-c", "mkdir -p /tmp/rb && cd /tmp/rb && rm -f ./* && exec rb -b"]);
    const id2 = await raw(rb.address().port);
    await waitConnected(app, id2);
    await app.invoke("xfer_send", { id: id2, protocol: "ymodem", paths: [f1, f2] });
    const x2 = await xferDone(id2);
    assert.match(x2.last, /klar: 2 fil/, x2.last);
    assert.equal(await remoteSha(container, "/tmp/rb/ett.bin"), sha(d1));
    assert.equal(await remoteSha(container, "/tmp/rb/två.txt"), sha(d2));
    rb.close();

    // C-Kermit skickar (i en pty, som i en riktig SSH-session) → appen tar emot via crt.FileTransfer.
    docker("exec", container, "sh", "-c", "head -c 40000 /dev/urandom > /tmp/k.bin");
    const kfacit = join(app.dir, "k-facit.bin");
    docker("cp", `${container}:/tmp/k.bin`, kfacit);
    const ks = await dockerBridge(["exec", "-i", container, "script", "-qec", "cd /tmp && kermit -Y -i -s k.bin", "/dev/null"]);
    const id3 = await raw(ks.address().port);
    await waitConnected(app, id3);
    const downloads = join(app.dir, "downloads");
    const py = join(app.dir, "kermit.py");
    writeFileSync(py, `crt.FileTransfer.ReceiveKermit()\ncrt.Dialog.MessageBox("kermit klar " + crt.FileTransfer.DownloadFolder)\n`);
    await activateSession(app, id3);
    await app.invoke("script_run_file", { path: py, args: null });
    await app.waitForElement(`[data-testid=script-dialog-button][data-value="1"]`, 90000);
    assert.ok((await app.eval(`document.querySelector('[data-testid=script-dialog-message]').textContent`)).startsWith("kermit klar"));
    await app.click(`[data-testid=script-dialog-button][data-value="1"]`);
    assert.ok(readFileSync(join(downloads, "k.bin")).equals(readFileSync(kfacit)), "Kermit-filen är bytevis lika");
    ks.close();

    // appen → C-Kermit (kermit -r) från menyn i terminalen är samma maskin; här via kommandot.
    const kr = await dockerBridge(["exec", "-i", container, "script", "-qec", "mkdir -p /tmp/kr && cd /tmp/kr && rm -f ./* && kermit -Y -i -r", "/dev/null"]);
    const id4 = await raw(kr.address().port);
    await waitConnected(app, id4);
    await sleep(1500);
    await app.invoke("xfer_send", { id: id4, protocol: "kermit", paths: [f1] });
    const x4 = await xferDone(id4);
    assert.match(x4.last, /klar/, x4.last);
    assert.equal(await remoteSha(container, "/tmp/kr/ett.bin"), sha(d1));
    kr.close();
  });
});
