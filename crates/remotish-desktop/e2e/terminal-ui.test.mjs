// Helhetstester för terminalfunktionerna i gränssnittet (funktionslistan i docs/intern, crt_ui.rs):
// flikgrupper och sida vid sida (#68), Klona session (#69), kommandofönstret med chattläge (#66),
// Close/Clear on disconnect (#15), Paste as Quotation (#83), Default-session (#72), export/import
// som SecureCRT-kompatibel XML (#74), inloggningsåtgärder med \s/\w, Hide, initial vagnretur och inloggningsskript
// (#12), FileOpenDialog i appens skriptvärd (#94) och utskrift till PDF (#77).
//
// Inga fönster visas: appen körs i bakgrundsläget, filväljare besvaras av testkroken
// (`dialog_test_answers`) och utskrift går bara till fil med Microsoft Print to PDF.

import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, readFileSync, existsSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import net from "node:net";
import { execFileSync } from "node:child_process";
import { withApp, withLocalClipboard, localClipboard, sleep } from "./harness.mjs";

const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const E = "[data-testid=pane]:not(.hidden) ";
const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;
const tab = (id) => `[data-testid=tab][data-session="${id}"]`;
const pane = (id) => `[data-testid=pane][data-key="s${id}"]`;
const treeTexts = `[...document.querySelectorAll("[data-testid=tree-item] .text")].map(e => e.textContent.trim())`;
const row = (id) => `[data-testid=tree-item][data-id="${id}"]`;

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

async function waitScreen(app, id, text, timeout = 20000) {
  return app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${id}}).then(t => t.includes(${JSON.stringify(text)}))`, timeout, `skärm ${id} visar ${text}`);
}

async function startReady(app, title, extra, terminal) {
  const id = await startCmd(app, title, extra, terminal);
  await waitConnected(app, id);
  await waitScreen(app, id, ">");
  return id;
}

const rect = (app, sel) => app.eval(`(() => { const r = document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect(); return { x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height) }; })()`);
const visiblePanes = (app) => app.eval(`[...document.querySelectorAll("[data-testid=pane]:not(.hidden)")].map(p => p.dataset.key)`);

async function menu(app, target, item) {
  // Terminalens snabbmeny är kort; hela menyn (Skift+högerklick) har resten.
  await app.contextmenu(target, String(target).includes("data-testid=terminal]") ? { full: true } : undefined);
  await app.click(`[data-testid=${item}]`);
}

/** En rå TCP-server som samlar mottagna bytes per anslutning; `onConnect(sock, n, conn)` får skriva. */
function rawServer(onConnect = () => {}) {
  return new Promise((resolve) => {
    const conns = [];
    const server = net.createServer((sock) => {
      const c = { sock, data: Buffer.alloc(0) };
      conns.push(c);
      sock.on("data", (d) => {
        c.data = Buffer.concat([c.data, d]);
        c.onData?.(c);
      });
      sock.on("error", () => {});
      onConnect(sock, conns.length, c);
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
    if (server.conns.some((c) => pred(c.data.toString("latin1")))) return;
    await sleep(100);
  }
  throw new Error(`väntade på ${what}; fick ${JSON.stringify(server.conns.map((c) => c.data.toString("latin1")))}`);
}

async function connsRoot(app) {
  return (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections").id;
}

function saveConnection(app, parent, name, settings, description = "") {
  return app.invoke("item_save", { request: { kind: "connection", id: null, parent, name, description, externalId: null, settings } });
}

test("flikgrupper och sida vid sida: ny grupp till höger, dra mellan grupper, rutnät, under/bredvid varandra, överlappande", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const a = await startReady(app, "Grupp-A");
    const b = await startReady(app, "Grupp-B");
    const c = await startReady(app, "Grupp-C");
    // Text som ska finnas kvar när flikytorna flyttas (terminalen startas inte om).
    await app.invoke("term_input", { id: b, data: "echo BEHALL_%COMPUTERNAME:~0,0%B\r" });
    await app.waitForTerm(b, "BEHALL_B");

    // Flikens snabbmeny → ny flikgrupp till höger (som att dra fliken till högerkanten).
    await menu(app, tab(b), "menu-group-right");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.groups === "2"`, 5000, "två flikgrupper");
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(tab(b))}).closest("[data-testid=tab-group]").dataset.group`), "2");
    const shown = await visiblePanes(app);
    assert.ok(shown.includes(`s${b}`) && shown.length === 2, `två flikytor syns: ${shown}`);
    const ra = await rect(app, `[data-testid=pane]:not(.hidden):not([data-key="s${b}"])`);
    const rb = await rect(app, pane(b));
    assert.ok(Math.abs(ra.x + ra.w - rb.x) <= 2 && Math.abs(ra.y - rb.y) <= 2 && Math.abs(ra.w - rb.w) <= 2, `bredvid varandra: ${JSON.stringify([ra, rb])}`);
    assert.ok((await app.termText(b)).includes("BEHALL_B"), "terminalen i den nya gruppen behöll sin text");

    // Båda grupperna går att skriva i (terminalerna lever).
    await app.click(tab(b));
    await app.eval(`window.__remotishTerms[${b}].focus()`);
    await app.type("echo HOGER_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    await app.waitForTerm(b, "HOGER_OK");

    // Dra flik C till grupp 2 (HTML5 dra och släpp i webbvyn).
    await app.eval(`(() => {
      const dt = new DataTransfer();
      const src = document.querySelector(${JSON.stringify(tab(c))});
      const dst = document.querySelector('[data-testid=tab-group][data-group="2"]');
      src.dispatchEvent(new DragEvent("dragstart", { bubbles: true, dataTransfer: dt }));
      dst.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: dt }));
      dst.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: dt }));
      src.dispatchEvent(new DragEvent("dragend", { bubbles: true, dataTransfer: dt }));
    })()`);
    await app.waitFor(`document.querySelector(${JSON.stringify(tab(c))}).closest("[data-testid=tab-group]").dataset.group === "2"`, 5000, "C i grupp 2");
    // Flikfält och flikytor har samma ordning (grupp för grupp).
    const order = await app.eval(`[...document.querySelectorAll("[data-testid=tab]")].map(t => t.dataset.key).join() === [...document.querySelectorAll("[data-testid=pane]")].map(p => p.dataset.key).join()`);
    assert.ok(order, "flikar och flikytor i samma ordning");

    // Dra A till nederkanten: ny grupp nedanför.
    await app.eval(`(() => {
      const dt = new DataTransfer();
      const src = document.querySelector(${JSON.stringify(tab(a))});
      const area = document.querySelector("[data-testid=tab-area]");
      const r = area.getBoundingClientRect();
      src.dispatchEvent(new DragEvent("dragstart", { bubbles: true, dataTransfer: dt }));
      area.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: dt, clientX: r.left + r.width / 2, clientY: r.bottom - 5 }));
      area.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: dt, clientX: r.left + r.width / 2, clientY: r.bottom - 5 }));
    })()`);
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.dir === "column" && document.querySelector(${JSON.stringify(tab(a))}).closest("[data-testid=tab-group]").dataset.group === "3"`, 5000, "A i en ny grupp nedanför");
    const pa = await rect(app, pane(a));
    const pc = await rect(app, `[data-testid=pane]:not(.hidden)[data-key^="s"]:not([data-key="s${a}"])`);
    assert.ok(pa.y > pc.y && Math.abs(pa.x - pc.x) <= 2, `under varandra: ${JSON.stringify([pc, pa])}`);

    // "Samla i en flikgrupp".
    await menu(app, tab(a), "menu-group-single");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.groups === "1"`, 5000, "en flikgrupp");
    assert.equal((await visiblePanes(app)).length, 1);

    // Ordna: rutnät – alla tre sessionerna syns samtidigt i 2×2.
    await app.click("[data-testid=layout-menu]");
    await app.click("[data-testid=layout-grid]");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.layout === "grid"`, 5000, "rutnät");
    const grid = await Promise.all([a, b, c].map((id) => rect(app, pane(id))));
    assert.deepEqual((await visiblePanes(app)).sort(), [`s${a}`, `s${b}`, `s${c}`].sort(), "bara sessionerna syns");
    const xs = new Set(grid.map((r) => r.x));
    const ys = new Set(grid.map((r) => r.y));
    assert.ok(xs.size === 2 && ys.size === 2, `rutnät 2×2: ${JSON.stringify(grid)}`);
    // Klick i en ruta gör den aktiv.
    await app.eval(`document.querySelector(${JSON.stringify(pane(c))}).dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }))`);
    await app.waitFor(`document.querySelector(${JSON.stringify(pane(c))}).classList.contains("tile-active")`, 5000, "C aktiv");
    for (const id of [a, b, c]) assert.ok((await app.termText(id)).includes(">"), `terminal ${id} lever`);

    // Under varandra och bredvid varandra.
    await app.click("[data-testid=layout-menu]");
    await app.click("[data-testid=layout-tile-v]");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.layout === "tile-v"`, 5000, "under varandra");
    const v = await Promise.all([a, b, c].map((id) => rect(app, pane(id))));
    assert.ok(new Set(v.map((r) => r.x)).size === 1 && new Set(v.map((r) => r.y)).size === 3, `under varandra: ${JSON.stringify(v)}`);
    await app.click("[data-testid=layout-menu]");
    await app.click("[data-testid=layout-tile-h]");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.layout === "tile-h"`, 5000, "bredvid varandra");
    const h = await Promise.all([a, b, c].map((id) => rect(app, pane(id))));
    assert.ok(new Set(h.map((r) => r.y)).size === 1 && new Set(h.map((r) => r.x)).size === 3, `bredvid varandra: ${JSON.stringify(h)}`);

    // Överlappande: förskjutna, den aktiva överst.
    await app.click("[data-testid=layout-menu]");
    await app.click("[data-testid=layout-cascade]");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.layout === "cascade"`, 5000, "överlappande");
    const cas = await Promise.all([a, b, c].map((id) => rect(app, pane(id))));
    assert.ok(cas[0].x < cas[1].x && cas[1].x < cas[2].x && cas[0].y < cas[1].y, `förskjutna: ${JSON.stringify(cas)}`);
    await app.click(tab(a));
    await app.waitFor(`Number(getComputedStyle(document.querySelector(${JSON.stringify(pane(a))})).zIndex) > Number(getComputedStyle(document.querySelector(${JSON.stringify(pane(c))})).zIndex)`, 5000, "aktiv överst");

    // Tillbaka till flikar: en flikyta åt gången, texten finns kvar.
    await app.click("[data-testid=layout-menu]");
    await app.click("[data-testid=layout-tabs]");
    await app.waitFor(`document.querySelector("[data-testid=tab-area]").dataset.layout === "tabs"`, 5000, "flikar");
    assert.equal((await visiblePanes(app)).length, 1);
    assert.ok((await app.termText(b)).includes("HOGER_OK"));
  });
});

test("Klona session: flikens och terminalens snabbmeny öppnar en ny flik med samma session", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const a = await startReady(app, "Original", {}, { scrollback: 3210 });
    await menu(app, tab(a), "menu-clone-session");
    const clone = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id !== ${a} && s.title === "Original" && s.connected)?.id)`, 20000, "klonen ansluten");
    await waitScreen(app, clone, ">");
    await app.waitForElement(tab(clone));
    // Samma inställningar (rullningshistoriken följer med).
    assert.equal((await app.invoke("term_info", { id: clone })).scrollback, 3210);
    await app.eval(`window.__remotishTerms[${clone}].focus()`);
    await app.type("echo KLON_%COMPUTERNAME:~0,0%OK");
    await app.key("Enter");
    await app.waitForTerm(clone, "KLON_OK");
    assert.ok(!(await app.termText(a)).includes("KLON_OK"), "originalet är en egen session");

    // Terminalens snabbmeny ("Fler åtgärder") har också Klona session.
    await app.click(tab(a));
    await app.contextmenu(`${E}[data-testid=terminal][data-session="${a}"]`, { full: true });
    await app.click("[data-testid=menu-clone-terminal]");
    await app.waitFor(`${sessionsJs}.then(l => l.filter(s => s.title === "Original" && s.connected).length === 3)`, 20000, "tre sessioner");
  });
});

test("kommandofönstret: skicka till alla, chattläget skickar varje tangent direkt och synkas med crt.CommandWindow", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "remotish-cw-"));
  await withApp(t, OPTS, async (app) => {
    const a = await startReady(app, "CW-A");
    const b = await startReady(app, "CW-B");
    await app.click(tab(b));
    if (!(await app.eval(`!!document.querySelector(${JSON.stringify(E + "[data-testid=command-window]")})`))) await app.click(`${E}[data-testid=toggle-command-window]`);
    await app.waitForElement(`${E}[data-testid=command-window]`);

    // Skicka till alla sessioner.
    await app.click(`${E}[data-testid=send-all]`);
    await app.fill(`${E}[data-testid=command-input]`, "echo ALLA_%COMPUTERNAME:~0,0%OK");
    await app.click(`${E}[data-testid=command-send]`);
    await waitScreen(app, a, "ALLA_OK");
    await waitScreen(app, b, "ALLA_OK");

    // Chattläget: tecknen går iväg direkt (innan Enter) och fältet töms.
    await app.click(`${E}[data-testid=command-chat]`);
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=command-chat]")}).getAttribute("aria-pressed")`), "true");
    await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=command-input]")}).focus()`);
    await app.type("echo CHATT_%COMPUTERNAME:~0,0%");
    await waitScreen(app, a, "echo CHATT_%COMPUTERNAME:~0,0%");
    await waitScreen(app, b, "echo CHATT_%COMPUTERNAME:~0,0%");
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=command-input]")}).value`), "", "fältet töms i chattläget");
    await app.type("X");
    await app.key("Enter");
    await waitScreen(app, a, "CHATT_X");
    await waitScreen(app, b, "CHATT_X");
    // Ctrl+C blir ETX i båda sessionerna (cmd visar ^C).
    await app.type("ping -n 60 127.0.0.1");
    await app.key("Enter");
    await waitScreen(app, a, "127.0.0.1:");
    await app.key("c", { ctrl: true });
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${a}}).then(t => /\\^C|Control-C/.test(t))`, 15000, "Ctrl+C i A");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_screen", {id: ${b}}).then(t => /\\^C|Control-C/.test(t))`, 15000, "Ctrl+C i B");

    // Skript ser gränssnittets läge i crt.CommandWindow, och skriptets ändringar syns i gränssnittet.
    const out = join(dir, "cw.txt");
    const py = join(dir, "cw.py");
    writeFileSync(
      py,
      `# $language = "Python3"
cw = crt.CommandWindow
open(${JSON.stringify(out)}, "w").write("%s %s %s" % (cw.Visible, cw.SendToAllSessions, cw.SendCharactersImmediately))
cw.SendCharactersImmediately = False
cw.SendToAllSessions = False
`,
    );
    await app.invoke("script_run_file", { path: py, args: null });
    await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=command-chat]")}).getAttribute("aria-pressed") === "false"`, 15000, "chattläget av från skriptet");
    await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=send-active]")}).getAttribute("aria-checked") === "true"`, 5000, "aktiv session från skriptet");
    assert.equal(readFileSync(out, "utf8"), "True True True");
  });
  rmSync(dir, { recursive: true, force: true });
});

test("Close och Clear on disconnect per session", async (t) => {
  const srv = await rawServer((sock, n) => {
    sock.write(`SKARM_${n}_TEXT\r\n`);
    setTimeout(() => sock.end(), 1500);
  });
  try {
    await withApp(t, OPTS, async (app) => {
      const raw = (title, terminal) => app.invoke("term_start", { title, settings: { protocol: "Raw", host: "127.0.0.1", port: srv.address().port, terminal }, password: null });
      const keep = await raw("Behåll", {});
      await app.waitForTerm(keep, "SKARM_1_TEXT");
      const clear = await raw("Töm", { clear_on_disconnect: true });
      await app.waitForTerm(clear, "SKARM_2_TEXT");
      const close = await raw("Stäng", { close_on_disconnect: true });
      await app.waitForTerm(close, "SKARM_3_TEXT");

      // Utan alternativ: fliken står kvar med texten och "Återanslut".
      await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${keep})?.closed)`, 15000, "Behåll frånkopplad");
      assert.ok((await app.termText(keep)).includes("SKARM_1_TEXT"));
      // Clear on disconnect: skärmen och bufferten töms, fliken står kvar.
      await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${clear})?.closed)`, 15000, "Töm frånkopplad");
      await app.waitFor(`(() => { const t = window.__remotishTerms[${clear}]; const b = t.buffer.active; let s = ""; for (let i = 0; i < b.length; i++) s += b.getLine(i).translateToString(true); return !s.includes("SKARM_2_TEXT"); })()`, 10000, "skärmen tömd");
      assert.ok(!(await app.invoke("term_screen", { id: clear })).includes("SKARM_2_TEXT"), "backendens skärm tömd");
      assert.ok(await app.eval(`!!document.querySelector(${JSON.stringify(tab(clear))})`), "fliken står kvar");
      // Close on disconnect: fliken stängs.
      await app.waitFor(`!document.querySelector(${JSON.stringify(tab(close))})`, 15000, "fliken stängd");
      assert.ok(!(await app.invoke("sessions_list")).some((s) => s.id === close), "sessionen är borta");
      assert.ok(await app.eval(`!!document.querySelector(${JSON.stringify(tab(keep))})`));
    });
  } finally {
    srv.close();
  }
});

test("Paste as Quotation: mellan citattecken (standard) och med prefix per rad", async (t) => {
  const srv = await rawServer();
  try {
    await withLocalClipboard(t, async () => {
      await withApp(t, OPTS, async (app) => {
        const id = await app.invoke("term_start", { title: "Citat", settings: { protocol: "Raw", host: "127.0.0.1", port: srv.address().port }, password: null });
        await waitConnected(app, id);
        localClipboard.set("första raden\r\nandra raden");
        await app.click(tab(id));
        await menu(app, `${E}[data-testid=terminal][data-session="${id}"]`, "menu-paste-quoted");
        await waitData(srv, (d) => Buffer.from(d, "latin1").toString("utf8").includes('"första raden\randra raden"'), "texten mellan citattecken");

        // Inställningar: "> " först på varje rad (citattecken, utan text mellan).
        await app.eval(`[...document.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === "Inställningar").click()`);
        await app.waitForElement(`${E}[data-testid=pref-quote-chars]`);
        await app.fill(`${E}[data-testid=pref-quote-chars]`, "> ");
        await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_prefs_get").then(p => p.quoteChars === "> ")`, 5000, "citattecken sparade");
        await app.click(`${E}[data-testid=pref-quote-between]`);
        await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_prefs_get").then(p => p.quoteBetween === false)`, 5000, "prefix per rad sparat");
        await app.click(tab(id));
        await menu(app, `${E}[data-testid=terminal][data-session="${id}"]`, "menu-paste-quoted");
        await waitData(srv, (d) => Buffer.from(d, "latin1").toString("utf8").includes("> första raden\r> andra raden"), "prefix på varje rad");
      });
    });
  } finally {
    srv.close();
  }
});

test("Default-session: mall för nya anslutningar och snabbanslutning, mappens arv gäller ovanpå", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const root = await connsRoot(app);
    const tpl = await saveConnection(app, root, "Mallsession", { protocol: "Ssh", host: "mallvärd", username: "mallanv", terminal: { scrollback: 4321, color_scheme: "Solarized Dark", close_on_disconnect: true } });
    await app.waitFor(`${treeTexts}.includes("Mallsession")`, 15000, "trädet visar mallen");
    await menu(app, row(tpl), "menu-default-session");
    const stored = await app.waitFor(`window.__TAURI_INTERNALS__.invoke("default_session_get")`, 5000, "mallen sparad");
    assert.equal(stored.host, "", "målet ingår inte i mallen");
    assert.equal(stored.terminal.scrollback, 4321);

    // Inställningssidan visar mallen.
    await app.eval(`[...document.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === "Inställningar").click()`);
    await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=default-session-state]")})?.textContent.includes("4321")`, 10000, "mallen i inställningarna");

    // Ny anslutning i redigeraren utgår från mallen.
    await app.contextmenu(row(root));
    await app.click("text=Ny anslutning…");
    await app.waitForElement(`${E}[data-testid=edit-color-scheme]`, 10000);
    await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=edit-color-scheme]")}).value === "Solarized Dark"`, 5000, "färgschemat från mallen");
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=edit-close-on-disconnect]")}).checked`), true);
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=edit-host]")})?.value ?? ""`), "");
    await app.fill(`${E}[data-testid=edit-name]`, "Från mallen");
    await app.fill(`${E}[data-testid=edit-host]`, "ny-värd");
    await app.click(`${E}[data-testid=edit-save]`);
    await app.waitFor(`${treeTexts}.includes("Från mallen")`, 15000, "ny anslutning sparad");
    const created = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections").children.find((n) => n.text === "Från mallen");
    const det = await app.invoke("item_get", { id: created.id });
    assert.equal(det.connection.terminal.scrollback, 4321);
    assert.equal(det.connection.host, "ny-värd");

    // Snabbanslutning utgår också från mallen.
    await app.invoke("quick_connect", { text: "cmd" });
    const q = await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.title === "cmd" && s.connected)?.id)`, 20000, "snabbanslutningen");
    assert.equal((await app.invoke("term_info", { id: q })).scrollback, 4321);

    // Mappens arv (A5m) gäller ovanpå mallen: en del som ärvs tar mappens värden.
    const folder = await app.invoke("item_create_folder", { parent: root, name: "Arvmapp" });
    await app.invoke("item_save", { request: { kind: "folder", id: folder, name: "Arvmapp", description: "", settings: { protocol: "LocalShell", host: "", shell_path: "cmd.exe", terminal: { scrollback: 999 } } } });
    const inFolder = await saveConnection(app, folder, "I mappen", { ...stored, host: "localhost" });
    assert.equal((await app.invoke("item_get", { id: inFolder })).connection.terminal.scrollback, 4321, "egna värden från mallen");
    await app.invoke("item_save", { request: { kind: "connection", id: inFolder, parent: null, name: "I mappen", description: "", externalId: null, settings: { ...stored, host: "localhost" }, usage: [{ section: "protocol", usage: 1 }] } });
    assert.equal((await app.invoke("item_get", { id: inFolder })).connection.terminal.scrollback, 999, "ärvd del: mappens värde");

    // Återställ: ingen mall.
    await app.eval(`[...document.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === "Inställningar").click()`);
    await app.click(`${E}[data-testid=default-session-reset]`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("default_session_get").then(s => s === null)`, 5000, "mallen borta");
  });
});

test("export och import av sessioner som SecureCRT-XML", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "remotish-xml-"));
  await withApp(t, OPTS, async (app) => {
    const root = await connsRoot(app);
    const folder = await app.invoke("item_create_folder", { parent: root, name: "Nätverk" });
    const sub = await app.invoke("item_create_folder", { parent: folder, name: "Kärna & kant" });
    await saveConnection(app, folder, "router1", { protocol: "Ssh", host: "10.1.1.1", port: 2222, username: "admin", terminal: { emulation: "vt100", close_on_disconnect: true }, logon: { initial_cr: true } }, "Kärnrouter\nRack 4");
    await saveConnection(app, sub, "switch<2>", { protocol: "Telnet", host: "sw2.example", port: 2323 });
    await app.waitFor(`${treeTexts}.includes("Nätverk")`, 15000, "mappen i trädet");

    // Export från mappens snabbmeny; filväljaren besvaras av testkroken (ingen dialog visas).
    const path = join(dir, "export.xml");
    await app.invoke("dialog_test_answers", { answers: [path] });
    await menu(app, row(folder), "menu-export-xml");
    await app.waitFor(`document.querySelector("[data-testid=status]").textContent.includes("Exporterade 2")`, 10000, "exporterat");
    const xml = readFileSync(path, "utf8");
    assert.match(xml, /^<\?xml version="1.0" encoding="UTF-8"\?>\n<VanDyke version="3.0">\n\t<key name="Sessions">/);
    assert.match(xml, /<key name="Nätverk">[\s\S]*<key name="Kärna &amp; kant">[\s\S]*<key name="switch&lt;2&gt;">/);
    assert.match(xml, /<string name="Protocol Name">SSH2<\/string>/);
    assert.match(xml, /<dword name="\[SSH2\] Port">2222<\/dword>/);
    assert.match(xml, /<dword name="Port">2323<\/dword>/);
    assert.match(xml, /<string name="Emulation">VT100<\/string>/);
    assert.match(xml, /<dword name="Close On Disconnect">1<\/dword>/);
    assert.match(xml, /<dword name="Send Initial Carriage Return">1<\/dword>/);
    assert.match(xml, /<array name="Description">\s*<string>Kärnrouter<\/string>\s*<string>Rack 4<\/string>/);
    assert.doesNotMatch(xml, /password/i);
    // Som i SecureCRT:s egen export (fixturen securecrt-9.6-export.xml): "Is Session" först, tomma
    // värden som <string name=".."/>, "Answerback" med "Use Answerback", portforwardtabellen V2.
    assert.match(xml, /<key name="router1">\n\t+<dword name="Is Session">1<\/dword>\n/);
    assert.match(xml, /<dword name="Use Answerback">0<\/dword>\n\t+<string name="Answerback"\/>/);
    assert.match(xml, /<array name="Port Forward Table V2"\/>/);
    assert.doesNotMatch(xml, /><\/string>|\r/);

    // Import via Importera-menyn på startsidan (filen skrivs i fältet).
    const handmade = join(dir, "securecrt.xml");
    writeFileSync(
      handmade,
      `﻿<?xml version="1.0" encoding="UTF-8"?>
<VanDyke version="3.0">
\t<key name="Sessions">
\t\t<key name="Default"><string name="Hostname">mall</string></key>
\t\t<key name="Labb">
\t\t\t<key name="__FolderData__"><string name="Folder List"></string></key>
\t\t\t<key name="srv1">
\t\t\t\t<string name="Protocol Name">SSH2</string>
\t\t\t\t<string name="Hostname">192.0.2.10</string>
\t\t\t\t<dword name="[SSH2] Port">22</dword>
\t\t\t\t<string name="Username">root</string>
\t\t\t\t<dword name="Clear On Disconnect">1</dword>
\t\t\t\t<binary name="Normal Font v2">00 11 22 33</binary>
\t\t\t\t<dword name="Use Global Print Settings">1</dword>
\t\t\t</key>
\t\t</key>
\t</key>
</VanDyke>
`,
    );
    // Fixturen bygger på en riktig SecureCRT 9.6.3-export (källor i filen).
    const fixture = join(dirname(fileURLToPath(import.meta.url)), "..", "tests", "fixtures", "securecrt-9.6-export.xml");
    for (const [file, name] of [
      [path, "Tillbaka"],
      [handmade, "Från SecureCRT"],
      [fixture, "Riktig export"],
    ]) {
      await app.click("[data-testid=env-switch]");
      await app.click("[data-testid=menu-import-xml]");
      await app.fill("[data-testid=import-path]", file);
      await app.fill("[data-testid=import-folder]", name);
      await app.click("[data-testid=import-ok]");
      await app.waitFor(`${treeTexts}.includes(${JSON.stringify(name)})`, 15000, `trädet visar ${name}`);
    }
    const tree = await app.invoke("tree_get");
    const conns = tree.find((n) => n.kind === "folder-connections");
    const back = conns.children.find((n) => n.text === "Tillbaka").children.find((n) => n.text === "Nätverk");
    const r1 = back.children.find((n) => n.text === "router1");
    const sw = back.children.find((n) => n.text === "Kärna & kant").children.find((n) => n.text === "switch<2>");
    const d1 = await app.invoke("item_get", { id: r1.id });
    assert.equal(d1.description, "Kärnrouter\nRack 4");
    assert.deepEqual([d1.connection.protocol, d1.connection.host, d1.connection.port, d1.connection.username, d1.connection.terminal.emulation, d1.connection.terminal.close_on_disconnect, d1.connection.logon.initial_cr], ["Ssh", "10.1.1.1", 2222, "admin", "vt100", true, true]);
    const d2 = await app.invoke("item_get", { id: sw.id });
    assert.deepEqual([d2.connection.protocol, d2.connection.host, d2.connection.port], ["Telnet", "sw2.example", 2323]);
    const lab = conns.children.find((n) => n.text === "Från SecureCRT").children;
    assert.deepEqual(lab.map((n) => n.text), ["Labb"], "Default-mallen importeras inte som session");
    const srv1 = lab[0].children.find((n) => n.text === "srv1");
    const d3 = await app.invoke("item_get", { id: srv1.id });
    assert.deepEqual([d3.connection.host, d3.connection.username, d3.connection.terminal.clear_on_disconnect], ["192.0.2.10", "root", true]);
    await app.waitFor(`[...document.querySelectorAll("[data-testid=toast]")].some(t => t.textContent.includes("Use Global Print Settings"))`, 5000, "okända alternativ nämns");
    // Den riktiga exporten: mappar, sessioner, "Use"-flaggor och portforwards.
    const real = conns.children.find((n) => n.text === "Riktig export").children;
    assert.deepEqual(real.map((n) => n.text), ["Labb"], "Default och Default_LocalShell importeras inte");
    const labb = real[0].children;
    const router = labb.find((n) => n.text === "Kärna & kant").children.find((n) => n.text === "router1");
    const r = await app.invoke("item_get", { id: router.id });
    assert.deepEqual([r.connection.host, r.connection.port, r.connection.username, r.connection.terminal.answerback, r.description], ["192.0.2.1", 2222, "testuser", "remotish\\r", 'Kärnrouter\nRack 4 "A"']);
    const sw2 = await app.invoke("item_get", { id: labb.find((n) => n.text === "switch <2>").id });
    assert.deepEqual([sw2.connection.protocol, sw2.connection.port, sw2.connection.terminal.answerback ?? null], ["Telnet", 2323, null], "Use Answerback = 0");
    const tunnel = await app.invoke("item_get", { id: labb.find((n) => n.text === "tunnel").id });
    assert.equal(tunnel.connection.port_forwards.length, 5, JSON.stringify(tunnel.connection.port_forwards));
  });
  rmSync(dir, { recursive: true, force: true });
});

test("inloggningsåtgärder: \\s och \\w, initial vagnretur, inloggningsskript – och redigeraren (Dölj, skript, Close/Clear)", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "remotish-logon-"));
  const srv = await rawServer((sock, n, c) => {
    sock.write("Välkommen\r\nlogin: ");
    let step = 0;
    c.onData = (cc) => {
      const s = cc.data.toString("latin1");
      if (step === 0 && /\r[^\r]*kalle\r/.test(s)) {
        step = 1;
        sock.write("Password: ");
      } else if (step === 1 && s.includes("hemligt!\r")) {
        step = 2;
        sock.write("\r\nInloggad\r\n$ ");
      }
    };
  });
  try {
    await withApp(t, OPTS, async (app) => {
      const script = join(dir, "inloggning.py");
      writeFileSync(
        script,
        `# $language = "Python3"
crt.Screen.Send("SKRIPT %s %d\\r" % (crt.Arguments[0], crt.Arguments.Count))
`,
      );
      const id = await app.invoke("term_start", {
        title: "Inloggning",
        settings: {
          protocol: "Raw",
          host: "127.0.0.1",
          port: srv.address().port,
          username: "kalle",
          logon_actions: [
            ["login:", "\\s"],
            ["Password:", "\\w"],
          ],
          logon: { initial_cr: true, hide: [false, true], script, script_args: '"ARG ETT" två' },
        },
        password: "hemligt!",
      });
      await waitConnected(app, id);
      // Först en vagnretur, sedan användarnamnet (\s), lösenordet (\w) och sist skriptets rad.
      await waitData(srv, (d) => d.includes("SKRIPT ARG ETT 2\r"), "skriptets rad", 30000);
      const got = srv.conns[0].data.toString("latin1");
      assert.equal(got, "\rkalle\rhemligt!\rSKRIPT ARG ETT 2\r");
      await app.waitForTerm(id, "Inloggad");

      // Redigeraren: Dölj visar svaret som lösenordsfält; övriga Logon Actions och Close/Clear sparas.
      const root = await connsRoot(app);
      await app.contextmenu(row(root));
      await app.click("text=Ny anslutning…");
      await app.waitForElement(`${E}[data-testid=logon-add]`, 10000);
      await app.fill(`${E}[data-testid=edit-name]`, "Logon-UI");
      await app.fill(`${E}[data-testid=edit-host]`, "srv.example");
      await app.click(`${E}[data-testid=logon-add]`);
      await app.fill(`${E}[data-testid=logon-expect-0]`, "assword:");
      await app.fill(`${E}[data-testid=logon-send-0]`, "\\w");
      assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=logon-send-0]")}).type`), "text");
      await app.click(`${E}[data-testid=logon-hide-0]`);
      await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=logon-send-0]")}).type === "password"`, 5000, "svaret döljs");
      await app.click(`${E}[data-testid=logon-initial-cr]`);
      await app.fill(`${E}[data-testid=logon-script]`, script);
      await app.fill(`${E}[data-testid=logon-script-args]`, "A B");
      await app.click(`${E}[data-testid=edit-close-on-disconnect]`);
      await app.click(`${E}[data-testid=edit-clear-on-disconnect]`);
      await app.click(`${E}[data-testid=edit-save]`);
      await app.waitFor(`${treeTexts}.includes("Logon-UI")`, 15000, "sparad");
      const saved = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections").children.find((n) => n.text === "Logon-UI");
      const c = (await app.invoke("item_get", { id: saved.id })).connection;
      assert.deepEqual(c.logon_actions, [["assword:", "\\w"]]);
      assert.deepEqual([c.logon.hide, c.logon.initial_cr, c.logon.script, c.logon.script_args], [[true], true, script, "A B"]);
      assert.deepEqual([c.terminal.close_on_disconnect, c.terminal.clear_on_disconnect], [true, true]);
    });
  } finally {
    srv.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("FileOpenDialog i appens skriptvärd: testkroken svarar i bakgrundsläget, tom kö = Avbryt", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "remotish-fod-"));
  await withApp(t, OPTS, async (app) => {
    const id = await startReady(app, "Dialog");
    await app.click(tab(id));
    const chosen = join(dir, "vald fil.txt");
    const out = join(dir, "svar.txt");
    const py = join(dir, "dialog.py");
    writeFileSync(
      py,
      `# $language = "Python3"
a = crt.Dialog.FileOpenDialog("Välj en fil", "Öppna", "", "Text (*.txt)|*.txt||")
b = crt.Dialog.FileOpenDialog("Igen", "Öppna", "standard.txt", "")
open(${JSON.stringify(out)}, "w", encoding="utf-8").write(a + "|" + b)
`,
    );
    await app.invoke("dialog_test_answers", { answers: [chosen] });
    await app.invoke("script_run_file", { path: py, args: null });
    const end = Date.now() + 20000;
    while (!existsSync(out) && Date.now() < end) await sleep(150);
    assert.equal(readFileSync(out, "utf8"), `${chosen}|`, "första svaret från kroken, andra avbrutet");
    // Utanför bakgrundsläget går kroken inte att använda (kontrolleras i Rust); här finns inget dialogfönster.
    const dialogs = execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", `@(Get-Process -Id ${app.proc.pid} | ForEach-Object { $_.MainWindowTitle }) -join '|'`], { encoding: "utf8" });
    assert.doesNotMatch(dialogs, /Välj en fil|Igen/);
  });
  rmSync(dir, { recursive: true, force: true });
});

test("utskrift av skärm och markering till PDF med Microsoft Print to PDF, crt.ActivePrinter och Screen.Print", async (t) => {
  const printers = execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", "(Get-Printer).Name -join '|'"], { encoding: "utf8" });
  if (!printers.includes("Microsoft Print to PDF")) {
    t.skip("Microsoft Print to PDF finns inte");
    return;
  }
  const dir = mkdtempSync(join(tmpdir(), "remotish-print-"));
  const waitPdf = async (p) => {
    const end = Date.now() + 60000;
    while (Date.now() < end) {
      if (existsSync(p) && statSync(p).size > 500) {
        await sleep(300);
        const head = readFileSync(p).subarray(0, 5).toString("latin1");
        if (head === "%PDF-") return readFileSync(p);
      }
      await sleep(250);
    }
    throw new Error(`ingen PDF: ${p}`);
  };
  await withApp(t, OPTS, async (app) => {
    const id = await startReady(app, "Utskrift");
    await app.invoke("term_input", { id, data: "echo UTSKRIFT_%COMPUTERNAME:~0,0%OK\r" });
    await waitScreen(app, id, "UTSKRIFT_OK");
    await app.click(tab(id));

    // Skärmen: dialogen med skrivare och fil.
    const screenPdf = join(dir, "skärm.pdf");
    await menu(app, `${E}[data-testid=terminal][data-session="${id}"]`, "menu-print-screen");
    await app.waitForElement("[data-testid=print-printer]");
    await app.waitFor(`[...document.querySelectorAll("[data-testid=print-printer] option")].some(o => o.value === "Microsoft Print to PDF")`, 10000, "skrivarlistan");
    await app.fill("[data-testid=print-printer]", "Microsoft Print to PDF");
    if (!(await app.eval(`document.querySelector("[data-testid=print-to-file]").checked`))) await app.click("[data-testid=print-to-file]");
    await app.fill("[data-testid=print-output]", screenPdf);
    await app.click("[data-testid=print-ok]");
    const pdf1 = await waitPdf(screenPdf);
    assert.ok(/\/Type\s*\/Page\b/.test(pdf1.toString("latin1")), "minst en sida");

    // Markeringen.
    const selPdf = join(dir, "markering.pdf");
    await app.eval(`window.__remotishTerms[${id}].selectAll()`);
    await menu(app, `${E}[data-testid=terminal][data-session="${id}"]`, "menu-print-selection");
    await app.waitForElement("[data-testid=print-output]");
    assert.match(await app.eval(`document.querySelector(".panel")?.textContent ?? ""`), /markerade/);
    await app.fill("[data-testid=print-output]", selPdf);
    await app.click("[data-testid=print-ok]");
    await waitPdf(selPdf);

    // Skript: crt.ActivePrinter är den valda skrivaren och Screen.Print skriver till samma fil.
    rmSync(selPdf);
    const out = join(dir, "skrivare.txt");
    const py = join(dir, "print.py");
    writeFileSync(
      py,
      `# $language = "Python3"
open(${JSON.stringify(out)}, "w", encoding="utf-8").write(crt.ActivePrinter)
crt.Screen.Print()
crt.Session.Print()
`,
    );
    await app.invoke("script_run_file", { path: py, args: null });
    await waitPdf(selPdf);
    assert.equal(readFileSync(out, "utf8"), "Microsoft Print to PDF");
  });
  rmSync(dir, { recursive: true, force: true });
});
