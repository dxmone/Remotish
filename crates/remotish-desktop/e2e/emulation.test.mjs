// Helhetstester för terminalemuleringarna (funktionslistan i docs/intern, rad 38, 39,
// 50, 54 och 62): lokala testservrar skickar VT220-, SCO ANSI-, Wyse- och TVI-sekvenser och
// testerna kontrollerar skärmen (backendens `term_screen` och xterm.js), tangenterna som når
// servern och DA-svaren. TN3270E körs mot en falsk TN3270-server i testet (RFC 2355).
// Dessutom klocka, "Display tab as", "Strip 8th bit", lägesväxlingsfiltret, radbrytning av och
// ny loggfil vid midnatt (med testklockan, REMOTISH_TEST_CLOCK=1).

import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import { withApp, sleep, needServer } from "./harness.mjs";

const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;

const screen = (app, id) => app.invoke("term_screen", { id });
async function waitScreen(app, id, text, timeout = 20000) {
  return app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${id}}).then(t => t.includes(${JSON.stringify(text)}))`, timeout, `skärm ${id} visar ${text}`);
}

/** Rå TCP-server som samlar mottagna bytes per anslutning; `onConnect(sock, n)` får skriva. */
function rawServer(onConnect = () => {}) {
  return new Promise((resolve) => {
    const conns = [];
    const server = net.createServer((sock) => {
      const c = { sock, data: Buffer.alloc(0) };
      conns.push(c);
      sock.on("data", (d) => (c.data = Buffer.concat([c.data, d])));
      sock.on("error", () => {});
      onConnect(sock, conns.length);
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

async function waitData(server, pred, what, timeout = 15000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (server.conns.some((c) => pred(c.data))) return;
    await sleep(100);
  }
  throw new Error(`väntade på ${what}; fick ${JSON.stringify(server.conns.map((c) => c.data.toString("latin1")))}`);
}

/** Startar en Raw-session mot servern med givna terminalinställningar. */
async function startRaw(app, srv, title, terminal, extra = {}) {
  const id = await app.invoke("term_start", { title, settings: { protocol: "Raw", host: "127.0.0.1", port: srv.address().port, terminal, ...extra }, password: null });
  await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${id})?.connected)`, 20000, `session ${id} ansluten`);
  // Vyn har fått anslutningens inställningar (emulering, klocka) när term_info svarar.
  await app.waitFor(`!!window.__remotishTerms?.[${id}]`, 10000, `xterm-vy för ${id}`);
  return id;
}

async function activateSession(app, id) {
  await app.eval(`(() => { const p = document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]'); const tabs = [...document.querySelectorAll('[data-testid=tab]')]; const panes = [...document.querySelectorAll('[data-testid=pane]')]; tabs[panes.indexOf(p)].click(); })()`);
  await app.waitFor(`!document.querySelector('[data-testid=terminal-tab][data-session="${id}"]').closest('[data-testid=pane]').classList.contains("hidden")`, 5000, `fliken ${id} visas`);
  await app.eval(`window.__remotishTerms[${id}].focus()`);
  await app.waitFor(`document.activeElement?.classList.contains("xterm-helper-textarea") && document.activeElement.closest('[data-session]')?.dataset.session === "${id}"`, 5000, `terminal ${id} får fokus`);
  // term_info (emuleringen) har nått vyn.
  await sleep(300);
}

/** Tangent i webbvyn via CDP (aldrig systemets tangentbord), även Home/End/PageUp/Insert, som
 *  harness.key() inte känner till. */
const VK = { Enter: 13, Escape: 27, Tab: 9, Backspace: 8, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Home: 36, End: 35, PageUp: 33, PageDown: 34, Insert: 45, Delete: 46 };
async function press(app, key, { ctrl = false, shift = false, alt = false } = {}) {
  const modifiers = (alt ? 1 : 0) | (ctrl ? 2 : 0) | (shift ? 8 : 0);
  const f = /^F(\d+)$/.exec(key);
  const base = { modifiers, key, code: key, windowsVirtualKeyCode: f ? 111 + Number(f[1]) : VK[key] };
  await app.cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...base });
  if (key === "Enter" && !ctrl && !alt) await app.cdp.send("Input.dispatchKeyEvent", { type: "char", text: "\r", ...base });
  await app.cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
}

/** Tangent på den numeriska delen via CDP (aldrig systemets tangentbord). */
async function numpad(app, code, key, vk) {
  const base = { key, code, windowsVirtualKeyCode: vk, location: 3 };
  await app.cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...base });
  if (key.length === 1) await app.cdp.send("Input.dispatchKeyEvent", { type: "char", text: key, ...base });
  await app.cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
}

/** Det som servern tagit emot sedan `mark()`. */
function since(srv) {
  const start = srv.conns[0].data.length;
  return () => srv.conns[0].data.subarray(start);
}

async function expectKey(app, srv, press, want, what) {
  const got = since(srv);
  await press();
  const end = Date.now() + 8000;
  while (Date.now() < end) {
    if (got().equals(Buffer.from(want, "latin1"))) return;
    await sleep(60);
  }
  throw new Error(`${what}: väntade ${JSON.stringify(want)}, fick ${JSON.stringify(got().toString("latin1"))}`);
}

/** Färg i xterm.js-cellen (palettindex) för rad och kolumn. */
function xtermCell(app, id, row, col) {
  return app.eval(`(() => { const b = window.__remotishTerms[${id}].buffer.active; const c = b.getLine(b.baseY + ${row}).getCell(${col}); return { ch: c.getChars(), fg: c.isFgDefault() ? -1 : c.getFgColor(), bg: c.isBgDefault() ? -1 : c.getBgColor(), inverse: !!c.isInverse() }; })()`);
}

function xtermRow(app, id, row) {
  return app.eval(`(() => { const b = window.__remotishTerms[${id}].buffer.active; return b.getLine(b.baseY + ${row})?.translateToString(true) ?? ""; })()`);
}

test("VT-emuleringar: DA per emulering, VT220 8-bitars C1, DECSCA/DECSED, S8C1T och tangenter", async (t) => {
  const servers = [];
  const make = async (onConnect) => {
    const s = await rawServer(onConnect);
    servers.push(s);
    return s;
  };
  try {
    await withApp(t, OPTS, async (app) => {
      // Primär och sekundär DA för varje emulering (frågan besvaras av Remotish, inte xterm.js).
      const want = {
        vt100: "\x1b[?1;2c",
        vt102: "\x1b[?6c",
        vt320: "\x1b[?63;1;2;6;7;8;9c\x1b[>24;10;0c",
        linux: "\x1b[?6c",
        ansi: "\x1b[?1;2c",
        scoansi: "",
        // Xterm-läge enligt vttest i ncurses terminfo.src (posten scrt),
        // https://invisible-island.net/datafiles/current/terminfo.src.gz – exakt ett svar per fråga.
        xterm: "\x1b[?62;1;2;6;7;8;9c\x1b[>1;136;0c",
      };
      for (const [emu, reply] of Object.entries(want)) {
        const srv = await make((sock) => sock.write(`DA-${emu}\r\n\x1b[c\x1b[>c`));
        const id = await startRaw(app, srv, `DA ${emu}`, { emulation: emu });
        await waitScreen(app, id, `DA-${emu}`);
        if (reply) await waitData(srv, (d) => d.toString("latin1") === reply, `DA för ${emu}`);
        else await sleep(800);
        assert.equal(srv.conns[0].data.toString("latin1"), reply, `DA-svar för ${emu}`);
      }

      // VT220: 8-bitars CSI (0x9B) i UTF-8-strömmen, DECSCA + DECSED, DA och sekundär DA.
      const srv = await make((sock) =>
        sock.write(Buffer.concat([Buffer.from("VT220 KLAR\r\n"), Buffer.from([0x9b]), Buffer.from("31mROD"), Buffer.from([0x9b]), Buffer.from("0m\r\n"), Buffer.from("\x1b[c\x1b[>c")])),
      );
      const id = await startRaw(app, srv, "VT220", { emulation: "vt220" });
      await waitScreen(app, id, "ROD");
      await waitData(srv, (d) => d.toString("latin1") === "\x1b[?62;1;2;6;7;8;9c\x1b[>1;10;0c", "VT220 DA och sekundär DA");
      // xterm.js fick ESC [ 31 m: röd förgrund.
      await app.waitForTerm(id, "ROD");
      const red = await xtermCell(app, id, 1, 0);
      assert.equal(red.ch, "R");
      assert.equal(red.fg, 1, "8-bitars CSI 31 m gav röd text i webbvyn");
      // DECSCA skyddar, DECSED raderar bara oskyddat (i backenden och i xterm.js).
      srv.conns[0].sock.write(Buffer.concat([Buffer.from([0x9b]), Buffer.from('4;1H'), Buffer.from([0x9b]), Buffer.from('1"qSKYDDAT'), Buffer.from([0x9b]), Buffer.from('0"q FRITT\r\nRAD5'), Buffer.from([0x9b]), Buffer.from("4;1H"), Buffer.from([0x9b]), Buffer.from("?2J")]));
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${id}}).then(t => t.includes("SKYDDAT") && !t.includes("FRITT") && !t.includes("RAD5"))`, 10000, "selektiv radering i backenden");
      await app.waitFor(`(() => { const b = window.__remotishTerms[${id}].buffer.active; const s = [...Array(8).keys()].map(i => b.getLine(b.baseY + i)?.translateToString(true) ?? "").join("|"); return s.includes("SKYDDAT") && !s.includes("FRITT") && !s.includes("RAD5"); })()`, 10000, "selektiv radering i xterm.js");

      // Tangenter enligt en vanlig vt220-tangentmappning (vt220.key).
      await activateSession(app, id);
      await expectKey(app, srv, () => press(app, "F6"), "\x1b[17~", "F6");
      await expectKey(app, srv, () => press(app, "F12"), "\x1b[24~", "F12");
      await expectKey(app, srv, () => press(app, "F3", { shift: true }), "\x1b[25~", "Skift+F3 = F13");
      await expectKey(app, srv, () => press(app, "Insert"), "\x1b[1~", "Insert = Find");
      await expectKey(app, srv, () => press(app, "Delete"), "\x1b[4~", "Delete = Select");
      await expectKey(app, srv, () => press(app, "ArrowUp"), "\x1b[A", "upp");
      await expectKey(app, srv, () => numpad(app, "Numpad7", "7", 0x67), "7", "numerisk 7");
      await expectKey(app, srv, () => numpad(app, "NumpadSubtract", "-", 0x6d), "\x1bOS", "numeriskt minus = PF4");
      // DECKPAM och DECCKM från servern: applikationsläge.
      srv.conns[0].sock.write("\x1b=\x1b[?1hAPPLAGE\r\n");
      await waitScreen(app, id, "APPLAGE");
      await expectKey(app, srv, () => numpad(app, "Numpad7", "7", 0x67), "\x1bOw", "numerisk 7 i applikationsläge");
      await expectKey(app, srv, () => press(app, "ArrowUp"), "\x1bOA", "upp i applikationsläge");
      // F1 (Hold Screen) skickar inget.
      const before = srv.conns[0].data.length;
      await press(app, "F1");
      await sleep(400);
      assert.equal(srv.conns[0].data.length, before, "F1 är lokal i VT220");
      // S8C1T: svar och tangenter med 8-bitars C1.
      const mark = since(srv);
      srv.conns[0].sock.write("\x1b G\x1b[c");
      await app.waitFor("true");
      const end = Date.now() + 8000;
      while (Date.now() < end && !mark().equals(Buffer.from("\x9b?62;1;2;6;7;8;9c", "latin1"))) await sleep(60);
      assert.equal(mark().toString("latin1"), "\x9b?62;1;2;6;7;8;9c", "DA med 8-bitars CSI efter S8C1T");
      await expectKey(app, srv, () => press(app, "F7"), "\x9b18~", "F7 med 8-bitars CSI");
    });
  } finally {
    for (const s of servers) s.close();
  }
});

test("SCO ANSI och Linux: färgsekvenser och funktionstangenter", async (t) => {
  const sco = await rawServer((sock) => sock.write("\x1b[=4F\x1b[=1GSCO-FARG\x1b[0m OK\r\n"));
  const linux = await rawServer((sock) => sock.write("LINUX KLAR\r\n"));
  try {
    await withApp(t, OPTS, async (app) => {
      const id = await startRaw(app, sco, "SCO", { emulation: "scoansi" });
      await waitScreen(app, id, "SCO-FARG OK");
      await app.waitForTerm(id, "SCO-FARG");
      // SCO-färg 4 (röd i PC-ordning) = ANSI 1, bakgrund 1 (blå) = ANSI 4.
      const c = await xtermCell(app, id, 0, 0);
      assert.deepEqual([c.ch, c.fg, c.bg], ["S", 1, 4]);
      await activateSession(app, id);
      await expectKey(app, sco, () => press(app, "F1"), "\x1b[M", "F1");
      await expectKey(app, sco, () => press(app, "F12"), "\x1b[X", "F12");
      await expectKey(app, sco, () => press(app, "F1", { shift: true }), "\x1b[Y", "Skift+F1");
      await expectKey(app, sco, () => press(app, "F2", { ctrl: true }), "\x1b[l", "Ctrl+F2");
      await expectKey(app, sco, () => press(app, "PageUp"), "\x1b[I", "PageUp");
      await expectKey(app, sco, () => press(app, "Home"), "\x1b[H", "Home");
      await expectKey(app, sco, () => press(app, "Insert"), "\x1b[L", "Insert");

      const lid = await startRaw(app, linux, "Linux", { emulation: "linux" });
      await waitScreen(app, lid, "LINUX KLAR");
      await activateSession(app, lid);
      await expectKey(app, linux, () => press(app, "F1"), "\x1b[[A", "Linux F1");
      await expectKey(app, linux, () => press(app, "F5"), "\x1b[[E", "Linux F5");
      await expectKey(app, linux, () => press(app, "Home"), "\x1b[1~", "Linux Home");
      await expectKey(app, linux, () => press(app, "End"), "\x1b[4~", "Linux End");
    });
  } finally {
    sco.close();
    linux.close();
  }
});

test("Wyse 50/60 och TVI910/925: översatta sekvenser, identifiering och tangenter", async (t) => {
  const wy50 = await rawServer((sock) => sock.write("\x1a\x1b=%*TOPP\x1b=7 BOTTEN\x1b=\" A\x1bG4INV\x1bG0B\x1b=# \x1bH\x022::3\x1bH\x03\x1e\x1b=  HEM\x1bFSTATUS\r\x1b \x1b?"));
  const wy60 = await rawServer((sock) => sock.write("\x1b=  WYSE60\x1b "));
  const tvi = await rawServer((sock) => sock.write("\x1b=  TVI925\x16\x08NED\x1b=\" RAD3\x1bjUPP\x1b=$ RADERA\x1b=$ \x1bT"));
  try {
    await withApp(t, OPTS, async (app) => {
      const id = await startRaw(app, wy50, "Wyse 50", { emulation: "wy50" });
      await waitScreen(app, id, "BOTTEN");
      const s = (await screen(app, id)).split("\n");
      assert.equal(s[0].trimEnd(), "HEM", "^^ hem och ESC = rad kolumn");
      assert.equal(s[5].trimEnd(), `${" ".repeat(10)}TOPP`, "ESC = % * → rad 6, kolumn 11");
      assert.equal(s[23].trimEnd(), "BOTTEN");
      assert.equal(s[2].trimEnd(), "A INV B", "inbäddat attribut tar en position");
      assert.equal(s[3].trimEnd(), "┌──┐", "Wyse-grafik");
      assert.ok(!s.join("\n").includes("STATUS"), "statusraden visas inte");
      // Samma bild i xterm.js; INV omvänd.
      await app.waitForTerm(id, "┌──┐");
      assert.equal((await xtermRow(app, id, 5)).trimEnd(), `${" ".repeat(10)}TOPP`);
      assert.equal((await xtermCell(app, id, 2, 3)).inverse, true);
      assert.equal((await xtermCell(app, id, 2, 6)).inverse, false);
      // ESC SPACE: terminal-id.
      // ESC SPACE: terminal-id; ESC ?: markören efter "HEM" (rad 1, kolumn 4 → ' ' '#', CR).
      await waitData(wy50, (d) => d.toString("latin1") === "50\r #\r", "Wyse 50-id och läs markören");
      await activateSession(app, id);
      await expectKey(app, wy50, () => press(app, "F1"), "\x01@\r", "F1");
      await expectKey(app, wy50, () => press(app, "F2", { shift: true }), "\x01a\r", "Skift+F2");
      await expectKey(app, wy50, () => press(app, "ArrowUp"), "\x0b", "upp");
      await expectKey(app, wy50, () => press(app, "ArrowDown"), "\x0a", "ned");
      await expectKey(app, wy50, () => press(app, "ArrowRight"), "\x0c", "höger");
      await expectKey(app, wy50, () => press(app, "Delete"), "\x1bW", "Delete = ESC W");
      await expectKey(app, wy50, () => press(app, "Backspace"), "\x08", "Backsteg = ^H");

      const id60 = await startRaw(app, wy60, "Wyse 60", { emulation: "wy60" });
      await waitScreen(app, id60, "WYSE60");
      await waitData(wy60, (d) => d.toString("latin1") === "60\r", "Wyse 60-id");
      // Wyse 60-sidor: ESC K nästa sida (tom), ESC J tillbaka; webbvyn ritas om från den sparade sidan.
      await app.waitForTerm(id60, "WYSE60");
      wy60.conns[0].sock.write("\x1bK\x1b=! SIDA1");
      await app.waitFor(`(() => { const b = window.__remotishTerms[${id60}].buffer.active; const s = [...Array(4).keys()].map(i => b.getLine(b.baseY + i)?.translateToString(true) ?? "").join("|"); return s.includes("SIDA1") && !s.includes("WYSE60"); })()`, 10000, "sida 1 i webbvyn");
      wy60.conns[0].sock.write("\x1bJ");
      await app.waitFor(`(() => { const b = window.__remotishTerms[${id60}].buffer.active; const s = [...Array(4).keys()].map(i => b.getLine(b.baseY + i)?.translateToString(true) ?? "").join("|"); return s.includes("WYSE60") && !s.includes("SIDA1"); })()`, 10000, "sida 0 åter i webbvyn");
      const back = (await screen(app, id60)).split("\n");
      assert.equal(back[0].trimEnd(), "WYSE60");
      assert.ok(!back.join("\n").includes("SIDA1"), "backenden visar sida 0");

      const tid = await startRaw(app, tvi, "TVI925", { emulation: "tvi925" });
      await waitScreen(app, tid, "UPP");
      const ts = (await screen(app, tid)).split("\n");
      assert.equal(ts[0].trimEnd(), "TVI925");
      assert.equal(ts[1].trimEnd(), "    UPPD", "^V ned, ^H vänster, ESC j upp");
      assert.equal(ts[2].trimEnd(), "RAD3");
      assert.equal(ts[4].trimEnd(), "", "ESC T raderade raden");
      await activateSession(app, tid);
      await expectKey(app, tvi, () => press(app, "ArrowDown"), "\x16", "TVI925 ned = ^V");
      await expectKey(app, tvi, () => press(app, "F3"), "\x01B\r", "TVI925 F3");
    });
  } finally {
    wy50.close();
    wy60.close();
    tvi.close();
  }
});

// ---------------------------------------------------------------------------
// TN3270E mot en falsk TN3270-server
// ---------------------------------------------------------------------------

const IAC = 255, SB = 250, SE = 240, DO = 253, WILL = 251, EOR = 239, TN3270E = 40;
const EBC = new Map();
for (const [from, to, start] of [["A", "I", 0xc1], ["J", "R", 0xd1], ["S", "Z", 0xe2], ["a", "i", 0x81], ["j", "r", 0x91], ["s", "z", 0xa2], ["0", "9", 0xf0]]) {
  for (let c = from.charCodeAt(0); c <= to.charCodeAt(0); c++) EBC.set(String.fromCharCode(c), start + c - from.charCodeAt(0));
}
for (const [c, e] of [[" ", 0x40], ["=", 0x7e], [">", 0x6e], [".", 0x4b], ["!", 0x5a], ["-", 0x60]]) EBC.set(c, e);
const EBC_REV = new Map([...EBC].map(([c, e]) => [e, c]));
const ebc = (s) => [...s].map((c) => EBC.get(c) ?? 0x6f);
const unebc = (bytes) => bytes.map((b) => EBC_REV.get(b) ?? "?").join("");
const CODES = [0x40, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0x4a, 0x4b, 0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0x60, 0x61, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f];
const addr = (a) => [CODES[(a >> 6) & 0x3f], CODES[a & 0x3f]];
const unaddr = (b1, b2) => ((b1 & 0x3f) << 6) | (b2 & 0x3f);
const SBA = (a) => [0x11, ...addr(a)];
const SF = (attr) => [0x1d, attr];

/** En falsk TN3270E-server: förhandlar (RFC 2355), skickar en inloggningsbild och svarar på AID. */
function tn3270Server() {
  return new Promise((resolve) => {
    const state = { records: [], negotiation: [], seq: 0 };
    const server = net.createServer((sock) => {
      state.sock = sock;
      let buf = [];
      let rec = [];
      const send = (bytes) => sock.write(Buffer.from(bytes));
      const record = (data) => {
        const out = [0, 0, 0, (state.seq >> 8) & 0xff, state.seq++ & 0xff, ...data].flatMap((b) => (b === IAC ? [IAC, IAC] : [b]));
        send([...out, IAC, EOR]);
      };
      const screen = (title, withInput) => {
        const d = [0xf5, 0xc3, ...SBA(0), ...SF(0xe8), ...ebc(title)];
        if (withInput) d.push(...SBA(80), ...SF(0x60), ...ebc("USERID ===>"), ...SF(0x40), 0x13, ...SBA(100), ...SF(0x60));
        d.push(...SBA(23 * 80), ...SF(0x60), ...ebc("PF3=SLUT PA1=AVBRYT"));
        record(d);
      };
      state.screen = screen;
      sock.on("data", (chunk) => {
        buf.push(...chunk);
        for (;;) {
          const i = buf.indexOf(IAC);
          if (i < 0 || i + 1 >= buf.length) {
            if (i < 0) {
              rec.push(...buf);
              buf = [];
            }
            return;
          }
          rec.push(...buf.slice(0, i));
          const cmd = buf[i + 1];
          if (cmd === IAC) {
            rec.push(IAC);
            buf = buf.slice(i + 2);
          } else if (cmd === EOR) {
            const r = rec;
            rec = [];
            buf = buf.slice(i + 2);
            // 3270-DATA: AID, markör, SBA + fältdata.
            const data = r.slice(5);
            const fields = [];
            for (let k = 3; k < data.length; ) {
              if (data[k] === 0x11) {
                fields.push({ addr: unaddr(data[k + 1], data[k + 2]), text: [] });
                k += 3;
              } else {
                fields.at(-1)?.text.push(data[k]);
                k++;
              }
            }
            const aid = data[0];
            state.records.push({ header: r.slice(0, 5), aid, cursor: data.length >= 3 ? unaddr(data[1], data[2]) : null, fields: fields.map((f) => ({ addr: f.addr, text: unebc(f.text) })), raw: data });
            if (aid === 0x7d) screen(`VALKOMMEN ${unebc(fields[0]?.text ?? []).toUpperCase()}`, false);
            else if (aid === 0xf3) screen("HEJDA", false);
            else if (aid === 0x6c) screen("PA1 MOTTAGEN", false);
          } else if (cmd === SB) {
            const end = buf.findIndex((b, k) => k > i && b === SE && buf[k - 1] === IAC);
            if (end < 0) return;
            const sb = buf.slice(i + 2, end - 1);
            buf = buf.slice(end + 1);
            state.negotiation.push(sb);
            if (sb[0] === TN3270E && sb[1] === 2 && sb[2] === 7) {
              // DEVICE-TYPE REQUEST → IS … CONNECT LU0042.
              send([IAC, SB, TN3270E, 2, 4, ...Buffer.from(String.fromCharCode(...sb.slice(3))), 1, ...Buffer.from("LU0042"), IAC, SE]);
            } else if (sb[0] === TN3270E && sb[1] === 3 && sb[2] === 7) {
              // FUNCTIONS REQUEST → IS (samma lista), sedan inloggningsbilden.
              send([IAC, SB, TN3270E, 3, 4, ...sb.slice(3), IAC, SE]);
              screen("REMOTISH TN3270", true);
            }
          } else {
            if (i + 2 >= buf.length) return;
            const opt = buf[i + 2];
            buf = buf.slice(i + 3);
            state.negotiation.push([cmd, opt]);
            if (cmd === WILL && opt === TN3270E) send([IAC, SB, TN3270E, 8, 2, IAC, SE]);
          }
        }
      });
      sock.on("error", () => {});
      send([IAC, DO, TN3270E]);
    });
    server.state = state;
    const close = server.close.bind(server);
    server.close = () => {
      state.sock?.destroy();
      return close();
    };
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

test("TN3270E: förhandling, fält, lokal redigering, Enter/PF3/PA1 mot en falsk TN3270-server", async (t) => {
  const srv = await tn3270Server();
  try {
    await withApp(t, OPTS, async (app) => {
      const id = await app.invoke("term_start", { title: "TN3270", settings: { protocol: "Telnet", host: "127.0.0.1", port: srv.address().port, terminal: { emulation: "tn3270" } }, password: null });
      await waitScreen(app, id, "USERID ===>");
      // TN3270E med enhetstypen IBM-3278-2-E och LU från servern (statusraden).
      await waitScreen(app, id, "TN3270E IBM-3278-2-E LU=LU0042");
      assert.ok(srv.state.negotiation.some((n) => n[0] === TN3270E && n[1] === 2 && String.fromCharCode(...n.slice(3)) === "IBM-3278-2-E"), "DEVICE-TYPE REQUEST IBM-3278-2-E");
      await app.waitForTerm(id, "REMOTISH TN3270");
      // Lokal redigering: texten hamnar i det oskyddade fältet; inget skickas förrän en AID.
      await app.waitFor(`!!window.__remotishTerms?.[${id}]`, 5000);
      await activateSession(app, id);
      await app.type("alice");
      await waitScreen(app, id, "USERID ===> alice");
      await press(app, "Enter");
      await sleep(600);
      assert.equal(srv.state.records.length, 0, "Enter = ny rad, ingen sändning (tn3270.key)");
      // Skift+Enter = ENTER: AID 0x7D, markören och det ändrade fältet (EBCDIC).
      await press(app, "Enter", { shift: true });
      await waitScreen(app, id, "VALKOMMEN ALICE");
      const r = srv.state.records[0];
      assert.equal(r.aid, 0x7d);
      assert.deepEqual(r.fields, [{ addr: 93, text: "alice" }]);
      assert.deepEqual(r.header, [0, 0, 0, 0, 0], "TN3270E-huvud (3270-DATA)");
      await app.waitForTerm(id, "VALKOMMEN ALICE");
      // PF3 (F3) och PA1 (Alt+F1, kort läsning).
      await press(app, "F3");
      await waitScreen(app, id, "HEJDA");
      assert.equal(srv.state.records[1].aid, 0xf3);
      await press(app, "F1", { alt: true });
      await waitScreen(app, id, "PA1 MOTTAGEN");
      assert.deepEqual(srv.state.records[2].raw, [0x6c], "PA1 skickar bara AID");
    });
  } finally {
    srv.close();
  }
});

test("klocka, Display tab as, Strip 8th bit och lägesväxlingsfiltret", async (t) => {
  const srv = await rawServer((sock, n) => {
    if (n === 1) sock.write(Buffer.concat([Buffer.from("a\tb\r\n"), Buffer.from([0xc8, 0xc5, 0xca]), Buffer.from("\r\n\x1b[?1049hHUVUDSKARM\x1b[?1h\x1b[?7l\x1b[?25l\r\n")]));
    else sock.write("TYST\r\n");
  });
  try {
    await withApp(t, OPTS, async (app) => {
      const id = await startRaw(app, srv, "Avancerat", {
        tab_display: "<TAB>",
        strip_8th_bit: true,
        bell_audible: true,
        bell_visual: true,
        mode_switch: { columns_132: true, cursor_keys: false, keypad: true, line_wrap: false, alt_screen: false },
      });
      await waitScreen(app, id, "HUVUDSKARM");
      const s = await screen(app, id);
      assert.ok(s.includes("a<TAB>b"), `Display tab as: ${s}`);
      assert.ok(s.includes("HEJ"), "Strip 8th bit: 0xC8 0xC5 0xCA = HEJ");
      await app.waitForTerm(id, "HUVUDSKARM");
      // Alternativ skärm, piltangentsläge och radbrytning filtrerades bort; markörvisningen gick igenom.
      const modes = await app.eval(`(() => { const t = window.__remotishTerms[${id}]; return { buffer: t.buffer.active.type, appCursor: t.modes.applicationCursorKeysMode, wrap: t.modes.wraparoundMode }; })()`);
      assert.deepEqual(modes, { buffer: "normal", appCursor: false, wrap: true });
      assert.ok((await app.eval(`window.__remotishTerms[${id}].buffer.active.getLine(0).translateToString(true)`)).includes("a<TAB>b"), "huvudskärmen i webbvyn");
      await activateSession(app, id);
      await expectKey(app, srv, () => press(app, "ArrowUp"), "\x1b[A", "DECCKM ignorerades");

      // Klocka: ljud och blink räknas (ljudet spelas inte i bakgrundsfönstret).
      srv.conns[0].sock.write("\x07");
      await app.waitFor(`window.__remotishBells?.[${id}]?.visual === 1 && window.__remotishBells?.[${id}]?.audible === 1`, 10000, "ljud- och blinkande klocka");
      // Utan ljud och blink: inget räknas.
      const id2 = await startRaw(app, srv, "Tyst", { bell_audible: false, bell_visual: false });
      await waitScreen(app, id2, "TYST");
      await app.waitForTerm(id2, "TYST");
      await sleep(300);
      srv.conns[1].sock.write("\x07TYST2\r\n");
      await app.waitForTerm(id2, "TYST2");
      assert.deepEqual(await app.eval(`window.__remotishBells?.[${id2}] ?? { audible: 0, visual: 0 }`), { audible: 0, visual: 0 });
    });
  } finally {
    srv.close();
  }
});

test("Line wrap av: långa rader bryts inte (backend och xterm.js)", async (t) => {
  const line = Array.from({ length: 400 }, (_, i) => String.fromCharCode(65 + (i % 26))).join("");
  const srv = await rawServer();
  try {
    await withApp(t, OPTS, async (app) => {
      const off = await startRaw(app, srv, "Utan radbrytning", { line_wrap: false });
      const on = await startRaw(app, srv, "Med radbrytning", { line_wrap: true });
      // Raden skickas när vyerna kopplats och backendens terminal har webbvyns storlek.
      await sleep(800);
      for (const c of srv.conns) c.sock.write(`${line}\r\nNASTA\r\n`);
      for (const id of [off, on]) await app.waitForTerm(id, "NASTA");
      const rows = async (id) => (await screen(app, id)).split("\n");
      const offRows = await rows(off);
      const cols = await app.eval(`window.__remotishTerms[${off}].cols`);
      assert.equal(offRows[0].length, cols, "backenden har webbvyns bredd");
      assert.ok(cols < 400, `fönstret är smalare än raden (${cols})`);
      assert.equal(offRows[0], line.slice(0, cols - 1) + line.at(-1), "sista kolumnen skrivs över");
      assert.equal(offRows[1].trimEnd(), "NASTA");
      assert.equal((await xtermRow(app, off, 0)), line.slice(0, cols - 1) + line.at(-1), "samma i xterm.js");
      assert.equal((await xtermRow(app, off, 1)).trimEnd(), "NASTA");
      // Med radbrytning fortsätter raden på nästa rad.
      const onRows = await rows(on);
      assert.equal(onRows[1].slice(0, 5), line.slice(cols, cols + 5));
    });
  } finally {
    srv.close();
  }
});

test("ny loggfil vid midnatt med testklockan", async (t) => {
  const srv = await rawServer((sock) => sock.write("FORE MIDNATT\r\n"));
  const dir = mkdtempSync(join(tmpdir(), "remotish-midnatt-"));
  const pad = (n) => String(n).padStart(2, "0");
  const day = (d) => `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}`;
  const iso = (d, time) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${time}`;
  const today = new Date();
  const tomorrow = new Date(today.getFullYear(), today.getMonth(), today.getDate() + 1);
  const read = (p) => (existsSync(p) ? readFileSync(p, "utf8") : "");
  async function waitFile(p, text) {
    const end = Date.now() + 15000;
    while (Date.now() < end) {
      if (read(p).includes(text)) return;
      await sleep(150);
    }
    throw new Error(`${p} fick inte ${text}: ${JSON.stringify(read(p))}`);
  }
  try {
    await withApp(t, { env: { ...OPTS.env, REMOTISH_TEST_CLOCK: "1" } }, async (app) => {
      assert.match(await app.invoke("term_test_clock", { at: iso(today, "23:59:57") }), new RegExp(`^${iso(today, "23:59:5")}`));
      const id = await startRaw(app, srv, "Midnatt", { log_file: join(dir, "%H-%Y%M%D.log"), log_new_at_midnight: true, log_timestamps: false });
      const first = join(dir, `127.0.0.1-${day(today)}.log`);
      const second = join(dir, `127.0.0.1-${day(tomorrow)}.log`);
      await waitFile(first, "FORE MIDNATT");
      // Klockan passerar midnatt: en ny fil med nästa dags datum.
      await app.invoke("term_test_clock", { at: iso(tomorrow, "00:00:02") });
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_info", {id: ${id}}).then(i => i?.logPath?.endsWith(${JSON.stringify(`-${day(tomorrow)}.log`)}))`, 10000, "loggen bytte fil");
      srv.conns[0].sock.write("EFTER MIDNATT\r\n");
      await waitFile(second, "EFTER MIDNATT");
      assert.ok(!read(first).includes("EFTER MIDNATT"), "gamla filen får inget efter midnatt");
      assert.ok(!read(second).includes("FORE MIDNATT"));
      await app.invoke("term_test_clock", { at: null });
    });
  } finally {
    srv.close();
  }
});

test("TN3270 mot en riktig stordator (MVS 3.8j TK4- på Hercules): logon, fält och PF3 i appen", async (t) => {
  const s = needServer(t, "REMOTISH_TEST_TN3270");
  if (!s) return;
  const [host, port] = s;
  await withApp(t, OPTS, async (app) => {
    // Modell 3: TK4-:s TSO-meny skriver med Erase/Write Alternate (32 rader).
    const id = await app.invoke("term_start", { title: "TK4-", settings: { protocol: "Telnet", host, port: Number(port), terminal: { emulation: "tn3270-3" } }, password: null });
    await waitScreen(app, id, "Tur(n)key System", 60000);
    await waitScreen(app, id, "IBM-3278-3-E", 10000);
    await activateSession(app, id);
    const text = () => screen(app, id);
    const until = async (pred, what, timeout = 60000) => {
      const end = Date.now() + timeout;
      let last = "";
      while (Date.now() < end) {
        last = await text();
        if (pred(last) && !last.includes("X SYSTEM")) return last;
        await sleep(250);
      }
      throw new Error(`${what}; skärm:\n${last}`);
    };
    // Logonbilden (VTAM), annars Clear + Reset och LOGON som en användare gör.
    let scr = await until((x) => x.includes("Logon ===>") || x.includes("Device number"), "Hercules- eller logonbild");
    const endLogon = Date.now() + 20000;
    while (!scr.includes("Logon ===>") && Date.now() < endLogon) {
      await sleep(500);
      scr = await text();
    }
    if (scr.includes("Logon ===>")) {
      await app.type("HERC02");
    } else {
      await press(app, "Escape", { shift: true });
      await sleep(1500);
      await press(app, "Escape");
      await app.type("LOGON HERC02");
    }
    await press(app, "Enter", { shift: true });
    await until((x) => /PASSWORD/i.test(x), "lösenordsfrågan");
    await app.type("CUL8TR");
    assert.ok(!(await text()).includes("CUL8TR"), "lösenordet visas inte");
    await press(app, "Enter", { shift: true });
    // Meddelanden (***) bekräftas med Enter; TK4- startar sin TSO-meny ("TSO Applications") med
    // Erase/Write Alternate, alltså 32 rader i modell 3: statusraden hamnar då på rad 33. PF3
    // avslutar menyn.
    const statusRow = (x) => x.split("\n").findIndex((l) => l.includes(" 4B TN3270"));
    let tall = false;
    for (let i = 0; i < 8; i++) {
      scr = await until((x) => x.includes("***") || x.includes("READY") || x.includes("PF3=Terminate"), "efter inloggningen", 60000);
      if (scr.includes("READY")) break;
      if (scr.includes("PF3=Terminate")) {
        tall ||= statusRow(scr) === 32;
        await press(app, "F3");
      } else await press(app, "Enter", { shift: true });
      await sleep(1500);
    }
    // Logga alltid ut (annars är användaren upptagen i TK4- tills systemet startas om).
    try {
      assert.ok(scr.includes("READY"), `TSO READY efter PF3:\n${scr}`);
      assert.ok(tall, `TSO-menyn använde 32 rader (modell 3):\n${scr}`);
    } finally {
      for (let i = 0; i < 3 && !(await text()).includes("READY"); i++) {
        await press(app, "F3");
        await sleep(1500);
      }
      // TSO skriver READY i flera poster; vänta tills skärmen är stilla och tangentbordet upplåst.
      await sleep(2000);
      await until((x) => x.includes("READY"), "READY före LOGOFF", 30000);
      await app.type("LOGOFF");
      await waitScreen(app, id, "LOGOFF", 10000);
      await press(app, "Enter", { shift: true });
    }
    await until((x) => x.includes("Logon ===>") || x.includes("LOGGED OFF") || x.includes("Device number"), "utloggad", 60000);
  });
});
