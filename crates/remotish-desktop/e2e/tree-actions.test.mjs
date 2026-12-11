// Trädets anslutnings- och snabbmeny i Remotish (analysen avsnitt 10 punkt 24): Anslut som (ingen,
// tillfällig inloggning, inloggningsuppgift, senast använda), anslut med alternativ/protokoll,
// koppla från och anslut igen från trädet, kopiera lösenord, Ping, genväg med -connect:<id>,
// länkade mappar, sortering och Flytta upp/ned, Fäll ut/ihop, Ångra, LAPS och Administration
// (bara felvägarna – inga riktiga servrar startas om), anslutningshistorik i en Rocket-databas och
// synkrollerna (CSV, AD, VMware/Hyper-V) med objektens roller (ny synkmapp, Roller…), AD-synkens
// typer (OU, grupp) mot Samba-AD, Ångra en rad i taget, senast använda/profiler i miljöns InternalSettings,
// sessionsvyns SessionWatcher-intervall, objektstatusens intervall/bilder och miljöns NetworkSettings.
//
//   REMOTISH_TEST_SSH="värd,port,användare,lösenord"   SSH-server i Docker
//   REMOTISH_TEST_MSSQL="värd,port,användare,lösenord" SQL Server i Docker (historiken)
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, existsSync, rmSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import dgram from "node:dgram";
import childProcess from "node:child_process";
import { App, withApp, waitForSession, needServer, sleep, createRocketDb, sqlcmd, localClipboard, withLocalClipboard, repoRoot } from "./harness.mjs";

const treeTexts = `[...document.querySelectorAll("[data-testid=tree-item] .text")].map(e => e.textContent.trim())`;
const waitTree = (app, text) => app.waitFor(`${treeTexts}.includes(${JSON.stringify(text)})`, 15000, `trädet visar ${text}`);
const row = (id) => `[data-testid=tree-item][data-id="${id}"]`;
const tryInvoke = (app, cmd, args) =>
  app.eval(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)}).then((v) => v, (e) => "FEL: " + e)`);
const saveConnection = (app, parent, name, settings) =>
  app.invoke("item_save", { request: { kind: "connection", id: null, parent, name, description: "", externalId: null, settings } });
const saveCredential = (app, parent, name, username, password, extra = {}) =>
  app.invoke("item_save", { request: { kind: "credential", id: null, parent, name, description: "", username, domain: null, alwaysPrompt: false, password, clearPassword: false, ...extra } });
const roots = async (app) => {
  const t = await app.invoke("tree_get");
  return { conns: t.find((n) => n.kind === "folder-connections").id, creds: t.find((n) => n.kind === "folder-credentials").id };
};
/** Öppnar en undermeny i snabbmenyn (klick på raden med `children`). */
const openSub = (app, testid) => app.click(`[data-testid=${testid}]`);
const toast = (app, re, what) => app.waitFor(`[...document.querySelectorAll("[data-testid=toast]")].some(e => ${re}.test(e.textContent))`, 15000, what);

/** En TCP-server som räknar anslutningar (mål för Raw/Telnet). */
async function tcpServer() {
  const accepted = [];
  const s = net.createServer((c) => {
    accepted.push(c.remotePort);
    c.on("error", () => {});
    c.write("hej\r\n");
  });
  await new Promise((r) => s.listen(0, "127.0.0.1", r));
  return { port: s.address().port, accepted, close: () => s.close() };
}

test("Anslut som: tillfällig inloggning, ingen inloggning, inloggningsuppgift och senast använda; koppla från och anslut igen", async (t) => {
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const [host, port, user, password] = ssh;
  await withApp(t, async (app) => {
    const { conns, creds } = await roots(app);
    const wrong = await saveCredential(app, creds, "Fel konto", user, "fel-lösenord");
    const right = await saveCredential(app, creds, "Rätt konto", user, password);
    const id = await saveConnection(app, conns, "ssh-som", { protocol: "Ssh", host, port: Number(port), credential_id: wrong });
    await waitTree(app, "ssh-som");

    // Anslut som → Anpassad…: dialogen för tillfällig inloggning; lösenordet sparas inte.
    await app.contextmenu(row(id));
    await openSub(app, "menu-connect-as");
    await app.click("[data-testid=connect-as-custom]");
    await app.waitForElement("[data-testid=login-username]");
    await app.fill("[data-testid=login-username]", user);
    await app.fill("[data-testid=login-password]", password);
    await app.click("[data-testid=tree-dialog-ok]");
    const s1 = await waitForSession(app, `s => s.connected && s.connection === ${JSON.stringify(id)}`, 30000);
    const opts = await app.invoke("connect_as_options", { id });
    assert.deepEqual(opts.lastUsed[0], { label: `${user} (Anpassad)`, connectAs: { kind: "custom", username: user } }, "senast använda utan lösenord");
    assert.ok(opts.credentials.some((c) => c.name === "Rätt konto"));
    assert.ok(!JSON.stringify(opts).includes(password), "lösenordet finns inte i listan");

    // Koppla från i trädet: sessionen stängs, fliken finns kvar; Anslut igen ansluter i samma flik.
    await app.contextmenu(row(id));
    await app.click("[data-testid=menu-disconnect]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.some(s => s.id === ${s1.id} && s.closed))`, 15000, "frånkopplad");
    // Anslut igen med den sparade (felaktiga) inloggningen ger inte en ansluten session – men
    // "Anslut igen som" med rätt inloggningsuppgift gör det.
    await app.contextmenu(row(id));
    await openSub(app, "menu-reconnect-as");
    // Menyraden (inte trädets rad med samma namn).
    await app.waitFor(`[...document.querySelectorAll("[role=menuitem]")].some(e => e.textContent.trim() === "Rätt konto")`, 5000, "undermenyn");
    await app.eval(`[...document.querySelectorAll("[role=menuitem]")].find(e => e.textContent.trim() === "Rätt konto").click()`);
    await waitForSession(app, `s => s.connected && s.connection === ${JSON.stringify(id)} && s.id !== ${s1.id}`, 30000);
    const after = await app.invoke("connect_as_options", { id });
    assert.equal(after.lastUsed[0].label, "Rätt konto", "inloggningsuppgiften står först bland senast använda");
    assert.deepEqual(after.lastUsed[0].connectAs, { kind: "credential", id: right });
    assert.equal(after.lastUsed.length, 2);

    // Anslut som → Ingen: anslutningen saknar inloggning – Remotish frågar efter lösenordet.
    const req = await app.invoke("connect_as", { id, connectAs: { kind: "none" } });
    assert.ok(req && req.requestId, "lösenordsfråga");
    assert.equal(req.username, null, "ingen användare");
    await app.invoke("cancel_password", { requestId: req.requestId });

    // "Koppla från alla" på mappen.
    const n = await app.invoke("items_disconnect", { ids: [conns] });
    assert.ok(n >= 1, `kopplade från ${n}`);
  });
});

test("Anslut med alternativ och protokoll, standardwebbläsare, kopiera lösenord och Ping", async (t) => {
  const tcp = await tcpServer();
  try {
    await withApp(t, async (app) => {
      const { conns, creds } = await roots(app);
      const cred = await saveCredential(app, creds, "Raw-konto", "kalle", "Hemligt-123");
      const id = await saveConnection(app, conns, "lokal-raw", { protocol: "Raw", host: "127.0.0.1", port: tcp.port, credential_id: cred });
      const bad = await saveConnection(app, conns, "okänd-värd", { protocol: "Raw", host: "namn.invalid", port: 1 });
      await waitTree(app, "lokal-raw");

      // Flik och konsol (konsolen gäller RDP; anslutningen startar ändra).
      assert.equal(await app.invoke("connect_with_options", { id, useIp: false, port: null, console: true, place: 2 }), null);
      // Anslut med protokoll: Telnet mot samma port (protokollmenyn listar redigerarens protokoll).
      await app.contextmenu(row(id));
      await openSub(app, "menu-connect-protocol");
      await app.waitFor(`[...document.querySelectorAll("[role=menuitem]")].some(e => e.textContent.trim() === "Telnet")`, 5000, "protokollmenyn");
      await app.key("Escape");
      assert.equal(await app.invoke("connect_with_protocol", { id, protocol: "Telnet" }), null);
      const deadline = Date.now() + 15000;
      while (tcp.accepted.length < 2 && Date.now() < deadline) await sleep(100);
      assert.ok(tcp.accepted.length >= 2, `båda anslutningarna nådde servern (${tcp.accepted.length})`);

      // Standardwebbläsare utan webbadress: varning om ogiltig webbadress, ingen webbläsare startas.
      assert.match(await tryInvoke(app, "connect_default_browser", { id }), /FEL: .*ingen giltig webbadress/);

      // Kopiera lösenord från anslutningen (den kopplade uppgiften); Windows urklipp sparas och återställs.
      await withLocalClipboard(t, async () => {
        await app.contextmenu(row(id));
        await app.click("[data-testid=menu-copy-content]");
        await app.click("[data-testid=menu-copy-connection-password]");
        await toast(app, /Lösenordet kopierades/, "kopierat");
        assert.equal(await localClipboard.waitFor("Hemligt-123"), "Hemligt-123");
      });
      assert.match(await tryInvoke(app, "connection_copy_password", { id: bad }), /FEL: .*ingen inloggningsuppgift/);

      // Ping (ICMP) mot 127.0.0.1 från menyn: statusmarkeringen i trädet; en okänd värd svarar inte.
      await app.contextmenu(row(id));
      await app.click("[data-testid=menu-ping]");
      await app.waitFor(`document.querySelector(${JSON.stringify(row(id) + " [data-testid=ping-status]")})?.dataset.ok === "true"`, 15000, "ping svarade");
      const r = await app.invoke("items_ping", { ids: [conns] });
      const byName = Object.fromEntries(r.map((p) => [p.name, p]));
      assert.equal(byName["lokal-raw"].ok, true);
      assert.equal(byName["lokal-raw"].address, "127.0.0.1");
      assert.equal(byName["okänd-värd"].ok, false);
      assert.match(byName["okänd-värd"].error, /namn\.invalid/);
    });
  } finally {
    tcp.close();
  }
});

test("Sortera alfabetiskt, Flytta upp/ned, Fäll ut/ihop, länkad mapp och Ångra", async (t) => {
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    const folder = await app.invoke("item_create_folder", { parent: conns, name: "Ordning" });
    const sub = await app.invoke("item_create_folder", { parent: folder, name: "Under" });
    const a = await saveConnection(app, folder, "a-srv", { protocol: "Raw", host: "a" });
    await saveConnection(app, folder, "b-srv", { protocol: "Raw", host: "b" });
    const c = await saveConnection(app, folder, "c-srv", { protocol: "Raw", host: "c" });
    await saveConnection(app, sub, "djup", { protocol: "Raw", host: "d" });
    await waitTree(app, "Ordning");
    const childNames = async () => {
      const walk = (ns) => ns.flatMap((n) => (n.id === folder ? [n] : walk(n.children)));
      return walk(await app.invoke("tree_get"))[0].children.map((n) => n.text);
    };
    assert.deepEqual(await childNames(), ["Under", "a-srv", "b-srv", "c-srv"], "standard: mappar först, alfabetiskt");

    // Fäll ut hela grenen (mappen och undermappen), sedan ihop allt.
    await app.contextmenu(row(folder));
    await openSub(app, "menu-expand");
    await app.click("[data-testid=menu-expand-branch]");
    await waitTree(app, "djup");
    await app.contextmenu(row(folder));
    await openSub(app, "menu-collapse");
    await app.click("[data-testid=menu-collapse-all]");
    await app.waitFor(`!${treeTexts}.includes("a-srv")`, 5000, "ihopfällt");

    // Flytta upp är avstängt när mappen sorteras (MoveUpEnabled = !ParentSort).
    assert.match(await tryInvoke(app, "item_move_step", { id: c, direction: "up" }), /FEL: .*sorteras alfabetiskt/);
    await app.contextmenu(row(folder));
    await app.click("[data-testid=menu-sort-alpha]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("folder_sort_get", { id: ${JSON.stringify(folder)} }).then(v => v === false)`, 5000, "sorteringen av");
    await app.dblclick(row(folder));
    await waitTree(app, "c-srv");
    await app.contextmenu(row(c));
    await app.click("[data-testid=menu-move-up]");
    await app.waitFor(`${treeTexts}.indexOf("c-srv") < ${treeTexts}.indexOf("b-srv")`, 5000, "c-srv flyttades upp");
    assert.deepEqual(await childNames(), ["Under", "a-srv", "c-srv", "b-srv"]);
    assert.equal(await app.invoke("item_move_step", { id: a, direction: "down" }), true);
    assert.deepEqual(await childNames(), ["Under", "c-srv", "a-srv", "b-srv"]);

    // Ångra (UndoLastAction, en tabellrad per klick): flytten ned ångras, sedan ett namnbyte och
    // en borttagning (mappen kommer tillbaka först, innehållet med nästa klick).
    await app.invoke("undo_last");
    assert.deepEqual(await childNames(), ["Under", "a-srv", "c-srv", "b-srv"], "Ångra återställer ordningen");
    await app.invoke("item_rename", { id: a, name: "a-nytt" });
    await waitTree(app, "a-nytt");
    await app.click(row(a));
    await app.eval(`document.querySelector(${JSON.stringify(row(a))}).dispatchEvent(new KeyboardEvent("keydown", { key: "z", ctrlKey: true, bubbles: true }))`);
    await waitTree(app, "a-srv");
    await app.invoke("item_delete", { id: sub });
    await app.waitFor(`!${treeTexts}.includes("Under")`, 5000, "borttagen");
    await app.contextmenu(row(folder));
    await app.click("[data-testid=menu-undo]");
    await waitTree(app, "Under");
    assert.equal(await app.invoke("undo_info").then((i) => i.label), "Återställde ”djup”", "nästa rad är innehållet");
    await app.invoke("undo_last");
    await app.dblclick(row(sub));
    await waitTree(app, "djup");

    // Länkad mapp ("Lägg till länkat objekt" → FolderLink under Favoriter) visar mappens innehåll.
    await app.contextmenu(row(folder));
    await app.click("[data-testid=menu-linked-add]");
    await app.waitFor(
      `window.__TAURI_INTERNALS__.invoke("tree_get").then(t => { const f = t.find(n => n.kind === "folder-favorites"); const l = f && f.children.find(n => n.kind === "folder-link"); return !!l && l.text === "Ordning" && l.children.some(c => c.text === "c-srv"); })`,
      10000,
      "länkad mapp med innehåll",
    );
    // Tomt: inget att ångra efter att allt ångrats.
    while ((await app.invoke("undo_info")).count) await app.invoke("undo_last");
    assert.match(await tryInvoke(app, "undo_last", {}), /FEL: .*Ingen ångra-åtgärd i kön\./);
    // Menyvalet är på även med tom lista och svarar med ett meddelande.
    await app.contextmenu(row(conns));
    await app.click("[data-testid=menu-undo]");
    await toast(app, /Ingen ångra-åtgärd i kön/, "tom ångralista");
  });
});

test("Genväg: skapas med -connect:<id>, och programmet ansluter när det startas med argumentet", async (t) => {
  const tcp = await tcpServer();
  const shortcuts = mkdtempSync(join(tmpdir(), "remotish-lnk-"));
  const dataDir = mkdtempSync(join(tmpdir(), "remotish-e2e-lnk-"));
  let id;
  try {
    await withApp(t, { dataDir, env: { REMOTISH_SHORTCUT_DIR: shortcuts } }, async (app) => {
      const { conns } = await roots(app);
      id = await saveConnection(app, conns, "genväg-srv", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      await waitTree(app, "genväg-srv");
      await app.contextmenu(row(id));
      await app.click("[data-testid=menu-shortcut]");
      await toast(app, /Genväg skapad/, "genvägen");
      assert.ok(existsSync(join(shortcuts, "genväg-srv.lnk")), "genvägen ligger i katalogen");
    });
    // Samma miljö startas med genvägens argument (`-connect:<ItemId>`).
    const app = await App.launch({ dataDir, args: [`-connect:${id}`] });
    try {
      const deadline = Date.now() + 20000;
      while (!tcp.accepted.length && Date.now() < deadline) await sleep(100);
      assert.equal(tcp.accepted.length, 1, "anslutningen startades från argumentet");
    } finally {
      app.close();
    }
  } finally {
    tcp.close();
    for (const d of [shortcuts, dataDir]) {
      try {
        rmSync(d, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
      } catch {
        // appen kan hålla filen en stund efter att den stängts
      }
    }
  }
});

test("LAPS och Administration: kontroller före anrop (inga servrar påverkas)", async (t) => {
  await withApp(t, async (app) => {
    const { conns, creds } = await roots(app);
    const noPw = await saveCredential(app, creds, "Utan lösenord", "adm", "");
    const folder = await app.invoke("item_create_folder", { parent: conns, name: "Servrar" });
    const plain = await saveConnection(app, folder, "admin-utan", { protocol: "Rdp", host: "admintest.invalid" });
    const nopass = await saveConnection(app, folder, "admin-nopw", { protocol: "Rdp", host: "admintest2.invalid", credential_id: noPw });
    const ssh = await saveConnection(app, conns, "laps-ssh", { protocol: "Ssh", host: "lapstest.invalid" });
    await waitTree(app, "Servrar");

    // Administration → Starta om… via menyn: bekräftelse, sedan felet om saknad inloggningsuppgift.
    await app.dblclick(row(folder));
    await waitTree(app, "admin-utan");
    await app.contextmenu(row(plain));
    await openSub(app, "menu-administration");
    await app.click("[data-testid=menu-admin-reboot]");
    await app.waitForElement("[data-testid=confirm-message]");
    await app.click("[data-testid=tree-dialog-ok]");
    await toast(app, /ingen inloggningsuppgift/, "fel utan inloggning");

    const r = await app.invoke("items_admin", { ids: [folder], op: "shutdown", title: null, message: null });
    assert.deepEqual(r.done, []);
    assert.equal(r.errors.length, 2);
    assert.ok(r.errors.some((e) => /admin-nopw.*inget sparat lösenord/.test(e)), r.errors.join("\n"));
    const f = await app.invoke("items_admin", { ids: [folder], op: "logOffAll", title: null, message: null });
    assert.match(f.errors.join(), /Mappar kan bara startas om eller stängas av/);

    // Anslut via LAPS: bara RDP; för RDP körs LAPS-frågan i en dold PowerShell, som här
    // inte hittar någon katalog/dator.
    assert.match(await tryInvoke(app, "connect_via_laps", { id: ssh }), /FEL: .*LAPS gäller bara RDP/);
    assert.match(await tryInvoke(app, "connect_via_laps", { id: plain }), /FEL: .*LAPS/);
  });
});

test("Anslutningshistorik per objekt i en Rocket-databas", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishHist_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const tcp = await tcpServer();
  try {
    await withApp(t, async (app) => {
      await app.click("[data-testid=env-switch]");
      await app.click("text=Rocket-databas (SQL Server)…");
      await app.fill("[data-testid=sql-server]", spec[0]);
      await app.fill("[data-testid=sql-port]", spec[1]);
      await app.fill("[data-testid=sql-database]", db);
      await app.waitFor(`!!document.querySelector("[data-testid=sql-auth] option[value='1']")`, 10000, "autentiseringstyperna");
      await app.fill("[data-testid=sql-auth]", "1");
      await app.fill("[data-testid=sql-user]", spec[2]);
      await app.fill("[data-testid=sql-password]", spec[3]);
      await app.click("[data-testid=sql-ok]");
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "databasen öppnad");
      const { conns } = await roots(app);
      const id = await saveConnection(app, conns, "hist-srv", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      const other = await saveConnection(app, conns, "annan-srv", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      await waitTree(app, "hist-srv");
      await app.invoke("connect", { id, protocol: null });
      await app.invoke("connect", { id: other, protocol: null });
      // Historiken skrivs med proceduren LogsAdd efter anslutningen.
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("item_history", { id: ${JSON.stringify(id)} }).then(r => r.length >= 1)`, 20000, "historikrad");
      const rows = await app.invoke("item_history", { id });
      assert.ok(rows.every((r) => r.itemId === id), "bara objektets egna rader");
      const all = await app.invoke("item_history", { id: conns });
      assert.ok(all.some((r) => r.itemId === other) && all.some((r) => r.itemId === id), "mappen visar alla anslutningar i den");
      await app.contextmenu(row(id));
      await app.click("[data-testid=menu-history]");
      await app.waitForElement("[data-testid=history-row]");
    });
  } finally {
    tcp.close();
  }
});

// ---------- Resten av anslutningsmenyn (analysen avsnitt 10 punkt 26) ----------

/** CDP-anslutning till ett annat fönster i appen (t.ex. ett sessionsfönster). */
async function attachWindow(app, predicate, timeout = 20000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const list = await (await fetch(`http://127.0.0.1:${app.port}/json`)).json();
    for (const p of list.filter((t) => t.type === "page" && !t.url.startsWith("devtools"))) {
      const ws = new WebSocket(p.webSocketDebuggerUrl);
      const ok = await new Promise((r) => ((ws.onopen = () => r(true)), (ws.onerror = () => r(false))));
      if (!ok) continue;
      const v = await evalIn(ws, predicate).catch(() => undefined);
      if (v) return { ws, close: () => ws.close() };
      ws.close();
    }
    await sleep(300);
  }
  throw new Error(`hittade inget fönster där ${predicate}`);
}

let evalSeq = 0;
function evalIn(ws, expression) {
  return new Promise((resolve, reject) => {
    const id = ++evalSeq;
    const timer = setTimeout(() => reject(new Error("tidsgräns")), 5000);
    const on = (m) => {
      const msg = JSON.parse(m.data);
      if (msg.id !== id) return;
      clearTimeout(timer);
      ws.removeEventListener("message", on);
      if (msg.result?.exceptionDetails) reject(new Error(msg.result.exceptionDetails.text));
      else resolve(msg.result?.result?.value);
    };
    ws.addEventListener("message", on);
    ws.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
  });
}

test("Eget fönster (utanför skärmen, utan fokus), utan PAM, flera alternativ med profil, externa program, Bläddra och Kopiera innehåll", async (t) => {
  const tcp = await tcpServer();
  const dir = mkdtempSync(join(tmpdir(), "remotish-extapp-"));
  const marker = join(dir, "extapp.txt");
  try {
    await withApp(t, async (app) => {
      const { conns, creds } = await roots(app);
      const tree = await app.invoke("tree_get");
      const apps = tree.find((n) => n.kind === "folder-applications").id;
      const cred = await saveCredential(app, creds, "Bläddra-konto", "kalle", "Hemligt-9");
      const id = await saveConnection(app, conns, "fönster-raw", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      const other = await saveConnection(app, conns, "andra-raw", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      await waitTree(app, "fönster-raw");
      const accepted = async (n) => {
        const deadline = Date.now() + 15000;
        while (tcp.accepted.length < n && Date.now() < deadline) await sleep(100);
        assert.ok(tcp.accepted.length >= n, `${n} anslutningar nådde servern (${tcp.accepted.length})`);
      };

      // 1. Anslut med alternativ → Eget fönster (ConnectionOptions.Place = 1).
      await app.contextmenu(row(id));
      await openSub(app, "menu-connect-options");
      await app.click("[data-testid=menu-connect-separate]");
      await accepted(1);
      const win = await app.waitFor(`window.__TAURI_INTERNALS__.invoke("session_windows").then(l => l.find(w => w.session !== null && w.visible))`, 20000, "sessionsfönstret");
      // Bakgrundsläget: fönstret ligger utanför skärmen och har inte tagit fokus.
      assert.ok(win.x < -10000 && win.y < -10000, `utanför skärmen: ${JSON.stringify(win)}`);
      assert.equal(win.focused, false, "sessionsfönstret har inte fokus");
      const sid = win.session;
      const info = (await app.invoke("sessions_list")).find((s) => s.id === sid);
      assert.equal(info.window, win.label);
      // Huvudfönstret har ingen flik för sessionen; fönstret visar bara sessionen.
      await app.waitFor(`![...document.querySelectorAll("[data-testid=tab]")].some(e => e.textContent.includes("fönster-raw"))`, 5000, "ingen flik i huvudfönstret");
      const w = await attachWindow(app, `window.__REMOTISH_SESSION__ === ${sid}`);
      try {
        let shown = false;
        const deadline = Date.now() + 15000;
        while (!shown && Date.now() < deadline) {
          shown = await evalIn(w.ws, `(() => { const e = document.querySelector("[data-testid=session-window]"); return !!e && e.dataset.session === "${sid}" && !!e.querySelector(".pane") && !document.querySelector("[data-testid=tree-item]"); })()`);
          if (!shown) await sleep(200);
        }
        assert.ok(shown, "sessionsfönstret visar sessionen utan träd");
        assert.equal(await evalIn(w.ws, "document.hasFocus()"), false, "sessionsfönstret har inte fokus");
      } finally {
        w.close();
      }
      // Stängs sessionen stängs fönstret.
      await app.invoke("session_close", { id: sid });
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("session_windows").then(l => l.length === 0)`, 15000, "fönstret stängdes");

      // 2. Utan PAM (ConnectionOptions.WithoutPlugin): vanlig anslutning, Remotish har inga PAM-insticksprogram.
      await app.contextmenu(row(id));
      await openSub(app, "menu-connect-options");
      await app.click("[data-testid=menu-connect-without-plugin]");
      await accepted(2);
      await app.waitFor(`document.querySelector("[data-testid=status]").textContent.includes("utan PAM")`, 5000, "status utan PAM");

      // 3. Anslut med flera alternativ: två markerade, Telnet i flik, sparas som profil.
      await app.click(row(id));
      await app.eval(`document.querySelector(${JSON.stringify(row(other))}).dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true }))`);
      await app.contextmenu(row(other));
      await openSub(app, "menu-connect-multiple");
      await app.click("[data-testid=multi-custom]");
      await app.waitForElement("[data-testid=multi-names]");
      assert.match(await app.eval(`document.querySelector("[data-testid=multi-names]").textContent`), /fönster-raw.*andra-raw|andra-raw.*fönster-raw/);
      await app.waitFor(`document.querySelectorAll("[data-testid=multi-protocol-value] option").length > 3`, 5000, "protokollen");
      await app.fill("[data-testid=multi-protocol-value]", "Telnet");
      await app.fill("[data-testid=multi-place-value]", "2");
      await app.fill("[data-testid=multi-save-name]", "Telnet i flik");
      await app.click("[data-testid=tree-dialog-ok]");
      await accepted(4);
      const profiles = await app.invoke("multi_options_profiles");
      assert.deepEqual(profiles[0], { name: "Telnet i flik", options: { protocol: "Telnet", connectAs: null, place: 2, console: false, viaIp: false } });
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.filter(s => s.protocol === "Telnet").length === 2)`, 10000, "båda anslutna med Telnet");
      // Färdiga val i undermenyn, utan dialogruta: sparad profil och "Som <uppgift> → I flik" för båda.
      await app.click(row(id));
      await app.eval(`document.querySelector(${JSON.stringify(row(other))}).dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true }))`);
      await app.contextmenu(row(other));
      await openSub(app, "menu-connect-multiple");
      await app.waitFor(`[...document.querySelectorAll("[data-testid=multi-profile-item]")].some(e => e.textContent.includes("Telnet i flik"))`, 5000, "profilen i undermenyn");
      for (const tid of ["multi-tab", "multi-console", "multi-ip", "multi-window", "multi-fullscreen", "multi-custom"]) await app.waitForElement(`[data-testid=${tid}]`);
      await openSub(app, "multi-as");
      await app.click("[data-testid=multi-as-tab]");
      assert.equal(await app.eval(`!!document.querySelector("[role=dialog]")`), false, "ingen dialogruta");
      await accepted(6);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("connect_as_options", { id: ${JSON.stringify(other)} }).then(o => o.lastUsed[0]?.connectAs?.kind === "credential")`, 5000, "ansluten som inloggningsuppgiften");
      // Profilen läses in i dialogen och kan tas bort.
      await app.click(row(id));
      await app.contextmenu(row(id));
      await openSub(app, "menu-connect-multiple");
      await app.click("[data-testid=multi-custom]");
      await app.waitForElement("[data-testid=multi-profile]");
      await app.fill("[data-testid=multi-profile]", "0");
      await app.waitFor(`document.querySelector("[data-testid=multi-protocol]").checked && document.querySelector("[data-testid=multi-place]").checked`, 5000, "profilens värden");
      await app.click("[data-testid=multi-profile-delete]");
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("multi_options_profiles").then(l => l.length === 0)`, 5000, "profilen borttagen");
      await app.key("Escape");

      // 4. Externa program (snabbmenyns Externa program): programmet körs med anslutningens variabler.
      await app.invoke("item_save", {
        request: { kind: "application", id: null, parent: apps, name: "Skriv namn", description: "", externalId: null, settings: { Filename: "cmd.exe", Arguments: `/c echo %Name% %ComputerName%> "${marker}"`, WaitForExit: true, MaxWaitTimeExit: 20 } },
      });
      await app.contextmenu(row(id));
      await openSub(app, "menu-ext-apps");
      await app.click("[data-testid=ext-app-item]");
      await toast(app, /Skriv namn avslutades/, "programmet kördes");
      // cmd skriver i OEM-teckentabellen (ö blir ett annat tecken).
      assert.match(readFileSync(marker, "latin1").trim(), /^f.nster-raw 127\.0\.0\.1$/);
      // För en mapp körs programmet för varje anslutning i den.
      const r = await app.invoke("connect_ext_app", { ids: [conns], app: (await app.invoke("ext_app_menu"))[0].id });
      assert.equal(r.length, 2, r.join());

      // 5. Anslut som → Bläddra… (bläddra bland inloggningsuppgifterna).
      await app.contextmenu(row(other));
      await openSub(app, "menu-connect-as");
      await app.click("[data-testid=connect-as-browse]");
      await app.waitForElement("[data-testid=browse-tree]");
      assert.equal(await app.eval(`document.querySelector("[data-testid=tree-dialog-ok]").disabled`), true, "inget valt");
      await app.click(`[data-testid=browse-item][data-id="${cred}"]`);
      await app.click("[data-testid=tree-dialog-ok]");
      await accepted(7);
      const last = await app.invoke("connect_as_options", { id: other });
      assert.deepEqual(last.lastUsed[0].connectAs, { kind: "credential", id: cred }, "senast använda");

      // 6. Kopiera innehåll från (standardlayouten ShowCopyDetailsFor): undermeny med fyra val.
      assert.deepEqual(await app.invoke("copy_menu_settings"), { submenu: true, password: true, username: true, destination: true, ip: true, connectAsBrowse: true, multipleOptions: true });
      await app.contextmenu(row(id));
      await openSub(app, "menu-copy-content");
      for (const tid of ["menu-copy-connection-password", "menu-copy-username", "menu-copy-destination", "menu-copy-ip"]) await app.waitForElement(`[data-testid=${tid}]`);
      await app.key("Escape");
    });
  } finally {
    tcp.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Sessionsvyn (bara felvägar), Shadow-kommandot och Synka nu för en KeePass-synkmapp", async (t) => {
  await withApp(t, async (app) => {
    const { conns, creds } = await roots(app);
    const noPw = await saveCredential(app, creds, "Sess utan lösenord", "adm", "");
    const plain = await saveConnection(app, conns, "sess-utan", { protocol: "Rdp", host: "sesstest.invalid" });
    const nopass = await saveConnection(app, conns, "sess-nopw", { protocol: "Rdp", host: "sesstest2.invalid", credential_id: noPw });
    const shadow = await saveConnection(app, conns, "sess-shadow", { protocol: "Rdp", host: "srv01.corp.local", port: 3390 });
    await waitTree(app, "sess-utan");

    // Administration → Uppdatera sessioner (sessionsnoder): kontrollerna före WTS-anropen.
    await app.contextmenu(row(plain));
    await openSub(app, "menu-administration");
    await app.click("[data-testid=menu-admin-sessions]");
    await toast(app, /ingen inloggningsuppgift/, "sessioner utan inloggning");
    assert.match(await tryInvoke(app, "server_sessions", { id: nopass }), /FEL: .*inget sparat lösenord/);
    assert.match(await tryInvoke(app, "server_session_logoff", { id: plain, session: 2 }), /FEL: .*ingen inloggningsuppgift/);
    assert.match(await tryInvoke(app, "server_session_message", { id: nopass, session: 2, title: null, message: "hej" }), /FEL: .*inget sparat lösenord/);
    // "Visa sessionsinformation" (SessionInfoDialog) och sessionsdialogen: samma kontroller.
    assert.match(await tryInvoke(app, "server_session_info", { id: nopass, session: 2 }), /FEL: .*inget sparat lösenord/);
    assert.equal(await app.eval(`document.querySelectorAll("[data-testid=session-node]").length`), 0, "inga sessionsnoder efter fel");
    await app.contextmenu(row(nopass));
    await openSub(app, "menu-administration");
    await app.click("[data-testid=menu-admin-sessions-dialog]");
    await toast(app, /inget sparat lösenord/, "sessionsdialogen utan lösenord");
    // Shadow: mstsc-kommandot (i bakgrundsläget startas mstsc inte).
    assert.equal(await app.invoke("server_session_shadow", { id: shadow, session: 5 }), "mstsc.exe /v:srv01.corp.local:3390 /shadow:5 /control");

    // Synka nu: KeePass-synken körs igen med den sparade källan.
    const fixture = join(repoRoot, "crates/remotish-sync/tests/fixtures/v1.kdbx");
    const out = await app.invoke("sync_keepass", { form: { path: fixture, password: "Remotish-KP-4!", keyfile: "", folder: "KeePass-synk" } });
    const folderNode = async () => (await app.invoke("tree_get")).find((n) => n.kind === "folder-credentials").children.find((n) => n.text === "KeePass-synk");
    const f = await folderNode();
    assert.equal(f.syncSource, "keepass");
    assert.equal(f.rights.syncRun, true);
    const src = await app.invoke("sync_source_get", { id: out.folder });
    assert.equal(src.kind, "keePass");
    assert.equal(src.hasPassword, true);
    assert.ok(!JSON.stringify(src).includes("Remotish-KP-4!"), "lösenordet skickas inte till webbvyn");
    const walk = (n) => (n.kind === "credential" ? [n] : n.children.flatMap(walk));
    const before = walk(f);
    assert.ok(before.length >= 2);
    await app.invoke("item_delete", { id: before[0].id });
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => !JSON.stringify(t).includes(${JSON.stringify(before[0].id)}))`, 5000, "borttagen");
    await waitTree(app, "KeePass-synk");
    await app.contextmenu(row(out.folder));
    await app.click("[data-testid=menu-sync-now]");
    await toast(app, /KeePass-synk: .*1 nya/, "synkad igen");
    assert.equal(walk(await folderNode()).length, before.length, "posten återskapades");
    assert.match(await tryInvoke(app, "sync_now", { id: conns }), /FEL: .*ingen synkmapp/);
  });
});

/** Öppnar en Rocket-databas via dialogen (SQL-inloggning). */
async function openRocketDb(app, spec, db) {
  await app.click("[data-testid=env-switch]");
  await app.click("text=Rocket-databas (SQL Server)…");
  await app.fill("[data-testid=sql-server]", spec[0]);
  await app.fill("[data-testid=sql-port]", spec[1]);
  await app.fill("[data-testid=sql-database]", db);
  await app.waitFor(`!!document.querySelector("[data-testid=sql-auth] option[value='1']")`, 10000, "autentiseringstyperna");
  await app.fill("[data-testid=sql-auth]", "1");
  await app.fill("[data-testid=sql-user]", spec[2]);
  await app.fill("[data-testid=sql-password]", spec[3]);
  await app.click("[data-testid=sql-ok]");
  await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "databasen öppnad");
}

test("Rocket-databas: Check-Out/Check-In, låst/ansluten av annan, återställning, PasswordCopied och HideOptionsToShowPwd", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishLock_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const NIL = "00000000-0000-0000-0000-000000000000";
  const GS = "1BF121C1-EFC4-4851-9407-D652D3B7C5BF";
  const b64 = (o) => Buffer.from(JSON.stringify(o), "utf8").toString("base64");
  const KALLE = "7E57B000-0000-0000-0000-000000000001";
  // Miljöns LockStatusSettings (EnvironmentSettings_LockStatus) och en annan användare i Users.
  sqlcmd(
    spec,
    db,
    `EXEC PropertiesSet '${GS}', '${NIL}', '4099EFED-24A9-40F9-AFD1-AF7662025A5F', N'${b64({ ActivateTracking: true, RequireCommentOnCheckout: true, LogClientInfo: true, ActionOnLocked: 2, ActionOnConnected: 1 })}';
     INSERT INTO Users (UserId, Type, Name, Domain, Sid, ExtraTag) VALUES ('${KALLE}', 0, N'kalle', N'CORP', N'S-1-5-21-9-9-9-1001', N'');`,
  );
  const q = (sql) => sqlcmd(spec, db, `SET NOCOUNT ON; ${sql}`).trim();
  const tcp = await tcpServer();
  try {
    await withApp(t, async (app) => {
      await openRocketDb(app, spec, db);
      const { conns, creds } = await roots(app);
      const pwCred = await saveCredential(app, creds, "Lås-konto", "kalle", "Hemligt-77");
      const a = await saveConnection(app, conns, "lås-a", { protocol: "Raw", host: "127.0.0.1", port: tcp.port, credential_id: pwCred });
      const b = await saveConnection(app, conns, "lås-b", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      const c = await saveConnection(app, conns, "lås-c", { protocol: "Raw", host: "127.0.0.1", port: tcp.port });
      await waitTree(app, "lås-c");
      // Andra användarens rader med ItemStateSet: B utcheckad, C ansluten.
      q(`EXEC ItemStateSet '${b}', 1, '${KALLE}', '2026-11-24 08:00', '9999-12-31 23:59:59.997', N'kalles jobb', 0, N'Client:PC9';
         EXEC ItemStateSet '${c}', 0, '${KALLE}', '2026-11-24 08:00', '9999-12-31 23:59:59.997', N'', 0, N''`);
      assert.equal(await app.invoke("item_states_refresh"), true, "spårningen är på");
      const stateOf = (id) => `document.querySelector(${JSON.stringify(row(id) + " [data-testid=item-state]")})`;
      await app.waitFor(`${stateOf(b)}?.dataset.state === "checkout" && ${stateOf(b)}.dataset.mine === "false" && ${stateOf(c)}?.dataset.state === "connected"`, 10000, "statusen i trädet");
      assert.match(await app.eval(`${stateOf(b)}.title`), /Utcheckad av kalle@CORP: kalles jobb/);

      // Utcheckad av någon annan: ActionOnLocked = Blocked.
      assert.match(await tryInvoke(app, "connect", { id: b, protocol: null }), /FEL: .*utcheckad exklusivt för användaren ”kalle@CORP”.*avbröts/);
      // Ansluten av någon annan: ActionOnConnected = Warning → frågan, sedan ansluts den.
      const n0 = tcp.accepted.length;
      await app.dblclick(row(c));
      await app.waitForElement("[data-testid=confirm-message]");
      assert.match(await app.eval(`document.querySelector("[data-testid=confirm-message]").textContent`), /redan ansluten av användaren ”kalle@CORP”/);
      await app.click("[data-testid=tree-dialog-ok]");
      const until = Date.now() + 15000;
      while (tcp.accepted.length <= n0 && Date.now() < until) await sleep(100);
      assert.ok(tcp.accepted.length > n0, "anslöt efter ja");

      // Checka ut A (ConnectionCheckOutDialog): anledning krävs (RequireCommentOnCheckout).
      await app.contextmenu(row(a));
      await app.click("[data-testid=menu-check]");
      await app.waitForElement("[data-testid=checkout-comment]");
      assert.equal(await app.eval(`document.querySelector("[data-testid=tree-dialog-ok]").disabled`), true, "OK kräver en anledning");
      await app.fill("[data-testid=checkout-comment]", "Patchning");
      await app.click("[data-testid=checkout-auto]");
      await app.click("[data-testid=tree-dialog-ok]");
      await app.waitFor(`${stateOf(a)}?.dataset.state === "checkout" && ${stateOf(a)}.dataset.mine === "true"`, 10000, "A utcheckad av mig");
      const rowA = () => q(`SELECT CAST(StateType AS nvarchar) + '|' + Comment + '|' + CAST(AutoCheckin AS nvarchar) + '|' + ExtraTag FROM ItemState WHERE ItemId = '${a}'`);
      const waitRow = async (want, what) => {
        const deadline = Date.now() + 10000;
        while (rowA() !== want && Date.now() < deadline) await sleep(200);
        assert.equal(rowA(), want, what);
      };
      await waitRow(`1|Patchning|1|Client:${process.env.COMPUTERNAME}`, "ItemState-raden");
      const me = q(`SELECT UserId FROM ItemState WHERE ItemId = '${a}'`);
      // Anslut A: cachen blir CheckoutAndConnected (proceduren byter inte typ i databasen).
      await app.invoke("connect", { id: a, protocol: null });
      await app.waitFor(`${stateOf(a)}?.dataset.state === "checkoutAndConnected"`, 10000, "utcheckad och ansluten");
      await sleep(500);
      assert.equal(rowA().split("|")[0], "1", "databasen står kvar på Checkout (ItemStateSet)");
      // Koppla från: "Auto Check in on next disconnect" checkar in.
      await app.invoke("items_disconnect", { ids: [a] });
      await app.waitFor(`!${stateOf(a)}`, 15000, "incheckad");
      await waitRow("", "raden borttagen");
      await app.waitFor(
        `window.__TAURI_INTERNALS__.invoke("logs_get", { logType: 2 }).then(l => { const d = l.filter(h => h.itemId === ${JSON.stringify(a)}).map(h => { try { return JSON.parse(atob(h.details)); } catch { return {}; } }); return d.some(x => x.ActionType === 4 && x.Comment === "Patchning") && d.some(x => x.ActionType === 5 && x.Comment === "Auto Check In"); })`,
        10000,
        "historiken: Checkout och Auto Check In",
      );

      // Checka ut och in igen från menyn (utan automatisk incheckning).
      assert.equal(await app.invoke("item_check_toggle", { id: a, comment: "Kort", autoCheckin: false }), "Utcheckad");
      await app.waitFor(`${stateOf(a)}?.dataset.state === "checkout"`, 10000, "utcheckad");
      await app.contextmenu(row(a));
      await app.waitFor(`[...document.querySelectorAll("[data-testid=menu-check]")].some(e => e.textContent.includes("Checka in"))`, 5000, "Checka in");
      await app.click("[data-testid=menu-check]");
      await app.waitFor(`!${stateOf(a)}`, 10000, "incheckad");

      // Administratören (behörigheterna av) återställer kalles utcheckning.
      await app.contextmenu(row(b));
      await app.waitFor(`[...document.querySelectorAll("[data-testid=menu-check]")].some(e => e.textContent.includes("Återställ utcheckning"))`, 5000, "återställ");
      await app.click("[data-testid=menu-check]");
      await app.waitForElement("[data-testid=confirm-message]");
      await app.click("[data-testid=tree-dialog-ok]");
      await app.waitFor(`!${stateOf(b)}`, 10000, "B återställd");
      // Min kvarglömda Connected-rad utan öppen session: "Återställ ansluten".
      await app.invoke("items_disconnect", { ids: [c] });
      await sleep(1500);
      q(`EXEC ItemStateRemove '${c}'; EXEC ItemStateSet '${c}', 0, '${me}', '2026-11-24 08:00', '9999-12-31 23:59:59.997', N'', 0, N''`);
      await app.invoke("item_states_refresh");
      await app.waitFor(`${stateOf(c)}?.dataset.mine === "true"`, 10000, "C ansluten av mig");
      await app.contextmenu(row(c));
      await app.click("[data-testid=menu-check-reset]");
      await app.click("[data-testid=tree-dialog-ok]");
      await app.waitFor(`!${stateOf(c)}`, 10000, "C återställd");
      const empty = Date.now() + 10000;
      while (q(`SELECT COUNT(*) FROM ItemState`) !== "0" && Date.now() < empty) await sleep(200);
      assert.equal(q(`SELECT COUNT(*) FROM ItemState`), "0");

      // Kopiera lösenord: ändringsloggen får "PasswordCopied"; inget att kopiera tömmer urklippet.
      await withLocalClipboard(t, async () => {
        await app.invoke("connection_copy_password", { id: a });
        assert.equal(await localClipboard.waitFor("Hemligt-77"), "Hemligt-77");
        assert.match(await tryInvoke(app, "connection_copy_password", { id: b }), /FEL: .*ingen inloggningsuppgift.*Urklippet tömdes/);
        assert.equal(await localClipboard.waitFor(""), "", "urklippet tömt");
      });
      await app.waitFor(
        `window.__TAURI_INTERNALS__.invoke("logs_get", { logType: 1 }).then(l => l.some(e => e.itemName === "Lås-konto" && JSON.parse(atob(e.details)).ResourceId === "PasswordCopied"))`,
        10000,
        "PasswordCopied i ändringsloggen",
      );

      // CommonEnvSettings.HideOptionsToShowPwd: visa/kopiera lösenord stängs av.
      q(`EXEC PropertiesSet '${GS}', '${NIL}', 'D26BE8F5-DD84-4846-832C-1A9EF8EE1ABF', N'${b64({ HideOptionsToShowPwd: true })}'`);
      await openRocketDb(app, spec, db);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => { const j = JSON.stringify(t); return j.includes("lås-a") && !j.includes('"copyPassword":true') && !j.includes('"revealPassword":true'); })`, 20000, "inga lösenordsval");
      await waitTree(app, "lås-a");
      assert.match(await tryInvoke(app, "connection_copy_password", { id: a }), /FEL: .*HideOptionsToShowPwd/);
      assert.match(await tryInvoke(app, "credential_reveal_password", { id: pwCred }), /FEL: .*HideOptionsToShowPwd/);
      await app.contextmenu(row(a));
      await openSub(app, "menu-copy-content");
      assert.equal(await app.eval(`document.querySelector("[data-testid=menu-copy-connection-password]").disabled`), true, "Kopiera lösenord avstängt");
      await app.key("Escape");
    });
  } finally {
    tcp.close();
  }
});

test("Rocket-databas: synkroller (CSV, AD, VMware/Hyper-V), objektstatusens intervall och bilder, Wake-on-LAN med miljöns NetworkSettings, sessionsinformation (felväg)", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishRocketSync_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const NIL = "00000000-0000-0000-0000-000000000000";
  const GS = "1BF121C1-EFC4-4851-9407-D652D3B7C5BF";
  const CSV_BLOCK = "FF0A76E6-8E37-45DD-B407-35FC622E477D";
  const AD_BLOCK = "DBA2D051-05DB-4CBC-826A-D4370562D3DF";
  const b64 = (o) => Buffer.from(JSON.stringify(o), "utf8").toString("base64");
  const unb64 = (s) => JSON.parse(Buffer.from(s, "base64").toString("utf8"));
  const q = (sql) => sqlcmd(spec, db, `SET NOCOUNT ON; ${sql}`).trim();
  // sqlcmd kortar långa kolumner: blocket hämtas i delar.
  const waitQ = async (sql, expected, what) => {
    const end = Date.now() + 10000;
    let v = q(sql);
    while (v.toUpperCase() !== expected.toUpperCase() && Date.now() < end) {
      await sleep(200);
      v = q(sql);
    }
    assert.equal(v.toUpperCase(), expected.toUpperCase(), what);
  };
  const block = (id, role, user = NIL) => {
    const where = `FROM ItemProperties WHERE ItemId = '${id}' AND RolePropertyId = '${role}' AND UserId = '${user}'`;
    const len = Number(q(`SELECT LEN(Data) ${where}`));
    let data = "";
    for (let i = 1; i <= len; i += 200) data += q(`SELECT SUBSTRING(Data, ${i}, 200) ${where}`);
    return unb64(data);
  };
  const KALLE = "7E57C000-0000-0000-0000-000000000001";
  const dir = mkdtempSync(join(tmpdir(), "remotish-rocket-sync-"));
  const csv1 = join(dir, "servrar.csv");
  const csv2 = join(dir, "servrar2.csv");
  writeFileSync(csv1, "ConnectionName;ConnectionDestination;ConnectionDescription;FolderName\nweb01;web01.corp.local;Webbserver;\ndb01;db01.corp.local;Databas;Servrar\nfel rad\n");
  writeFileSync(csv2, "ConnectionName,ConnectionDestination\nweb01,web02.corp.local\n");
  // Lokal UDP-lyssnare för Wake-on-LAN med miljöns NetworkSettings (WOLMethod 1 = Subnät, WOLPort).
  const udp = dgram.createSocket("udp4");
  const packets = [];
  udp.on("message", (m) => packets.push(m));
  await new Promise((r) => udp.bind(0, "127.0.0.1", r));
  // Miljöns inställningar: LockStatusSettings med RefreshInterval 1 min och OverrideNavigationImage,
  // NetworkSettings och en annan användare.
  q(`EXEC PropertiesSet '${GS}', '${NIL}', '4099EFED-24A9-40F9-AFD1-AF7662025A5F', N'${b64({ ActivateTracking: true, OverrideNavigationImage: true, RefreshInterval: 1, ActionOnLocked: 2, ActionOnConnected: 1 })}';
     EXEC PropertiesSet '${GS}', '${NIL}', 'A36D80ED-11D5-4FBD-B75A-AE966B1F5EBD', N'${b64({ WOLMethod: 1, WOLPort: udp.address().port })}';
     INSERT INTO Users (UserId, Type, Name, Domain, Sid, ExtraTag) VALUES ('${KALLE}', 0, N'kalle', N'CORP', N'S-1-5-21-9-9-9-1001', N'');`);
  try {
    await withApp(t, async (app) => {
      await openRocketDb(app, spec, db);
      const { conns, creds } = await roots(app);
      const mk = (name) => app.invoke("item_create_folder", { parent: conns, name, private: null });
      const fCsv = await mk("CSV-synk");
      const fVm = await mk("VMware-synk");
      const fHv = await mk("Hyper-V-synk");
      const fAd = await mk("AD-synkroll");
      const noPw = await saveCredential(app, creds, "AD utan lösenord", "Administrator", "");
      const wol = await saveConnection(app, conns, "wol-miljö", { protocol: "Rdp", host: "127.0.0.1", mac_address: "de-ad-be-ef-00-07" });
      // Block och roller i Rocket-databasens format (base64-JSON, BaseItemRolesAdd).
      q(`EXEC PropertiesSet '${fCsv}', '${NIL}', '${CSV_BLOCK}', N'${b64({ SourceFile: csv1, DeleteOption: 0, CompareField: 0, Delimiter: ";", ImportOnly: false, MessageImport: false, LastSync: "0001-01-01T00:00:00" })}';
         EXEC BaseItemRolesAdd '${fCsv}', '672A00BA-4FEB-4EBD-BEB5-DE1BAEB339CD';
         EXEC PropertiesSet '${fVm}', '${NIL}', '1D40B289-C6AE-4C7E-A10B-BFD1A975538D', N'${b64({ EsxHost: "vc01.corp.local", CredId: NIL, SyncType: 0, DeleteOption: 0, LastSync: "0001-01-01T00:00:00" })}';
         EXEC BaseItemRolesAdd '${fVm}', '821D20FE-FAD3-466B-AF21-1E52EEE67238';
         EXEC PropertiesSet '${fHv}', '${NIL}', '37AF349F-BD29-48FD-A042-748DA81FD9B6', N'${b64({ HyperVHost: "hv01.corp.local", CredId: NIL, DeleteOption: 0, LastSync: "0001-01-01T00:00:00" })}';
         EXEC BaseItemRolesAdd '${fHv}', '4971E26E-0508-425E-B1CB-DE593C53E046';
         EXEC PropertiesSet '${fAd}', '${NIL}', '${AD_BLOCK}', N'${b64({ SyncType: 0, OU: "DC=remotish,DC=test", CredentialsId: noPw, Protocol: 0, UseSsl: false, SingleOU: true })}';
         EXEC BaseItemRolesAdd '${fAd}', '44D6D3EB-F22E-48CD-B5AD-B20A9F09EE83';`);
      // Miljön läses om (blocken lades till utanför Remotish).
      await openRocketDb(app, spec, db);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => JSON.stringify(t).includes('"syncSource":"rocket-hyperv"'))`, 20000, "synkblocken lästa");
      await waitTree(app, "CSV-synk");
      const node = async (id) => {
        const walk = (ns) => ns.flatMap((n) => [n, ...walk(n.children)]);
        return walk(await app.invoke("tree_get")).find((n) => n.id === id);
      };
      assert.deepEqual([(await node(fCsv)).syncSource, (await node(fVm)).syncSource, (await node(fHv)).syncSource, (await node(fAd)).syncSource], ["rocket-csv", "rocket-vmware", "rocket-hyperv", "rocket-ad"]);

      // CSV: "Synka nu" kör CSV-synken med blockets fil.
      await app.contextmenu(row(fCsv));
      await app.click("[data-testid=menu-sync-now]");
      await toast(app, /CSV-synk: 2 hittade, 2 nya, 0 ändrade, 0 borttagna, 1 rader hoppades över/, "CSV synkad");
      const csvKids = (await node(fCsv)).children;
      assert.deepEqual(csvKids.map((n) => n.text).sort(), ["Servrar", "web01"]);
      assert.equal(csvKids.find((n) => n.text === "Servrar").children[0].text, "db01");
      assert.equal(csvKids.find((n) => n.text === "web01").host, "web01.corp.local");
      // Blocket skrivs tillbaka i databasens format med LastSync; ändringsloggen får "SyncSuccessful".
      const after = block(fCsv, CSV_BLOCK);
      assert.match(after.LastSync, /^20\d\d-\d\d-\d\dT.*Z$/, "LastSync");
      assert.deepEqual([after.SourceFile, after.Delimiter, after.DeleteOption, after.CompareField], [csv1, ";", 0, 0], "övriga fält orörda");
      await app.waitFor(
        `window.__TAURI_INTERNALS__.invoke("logs_get", { logType: 1 }).then(l => l.some(e => e.itemName === "CSV-synk" && JSON.parse(atob(e.details)).ResourceId === "SyncSuccessful"))`,
        10000,
        "SyncSuccessful i ändringsloggen",
      );

      // Synkinställningar: ny fil, kommatecken och "Behåll" skrivs i databasens format.
      await app.contextmenu(row(fCsv));
      await app.click("[data-testid=menu-rocket-sync]");
      await app.waitForElement("[data-testid=rocket-sync-file]");
      assert.equal(await app.eval(`document.querySelector("[data-testid=rocket-sync-kind]").dataset.kind`), "csv");
      await app.fill("[data-testid=rocket-sync-file]", csv2);
      await app.fill("[data-testid=rocket-sync-delimiter]", ",");
      await app.fill("[data-testid=rocket-sync-delete]", "2");
      await app.click("[data-testid=tree-dialog-ok]");
      await toast(app, /Synkinställningarna sparades/, "sparat");
      const edited = block(fCsv, CSV_BLOCK);
      assert.deepEqual([edited.SourceFile, edited.Delimiter, edited.DeleteOption, edited.LastSync], [csv2, ",", 2, after.LastSync]);
      const out2 = await app.invoke("sync_now", { id: fCsv });
      assert.deepEqual([out2.found, out2.added, out2.updated, out2.removed], [1, 0, 1, 0], "web01 ändrad, Servrar behålls (Nothing)");
      assert.equal((await node(fCsv)).children.find((n) => n.text === "web01").host, "web02.corp.local");

      // VMware och Hyper-V: inställningarna läses, men synken kräver servrarna.
      await app.contextmenu(row(fVm));
      await app.click("[data-testid=menu-sync-now]");
      await toast(app, /VMware ”vc01\.corp\.local”.*kräver/, "VMware kräver vCenter");
      assert.match(await tryInvoke(app, "sync_now", { id: fHv }), /FEL: .*Hyper-V-värden ”hv01\.corp\.local”.*kräver/);
      const hv = await app.invoke("rocket_sync_get", { id: fHv });
      assert.deepEqual([hv.sync.kind, hv.sync.host], ["hyperV", "hv01.corp.local"]);
      assert.match(hv.requires, /kräver/);
      assert.match(await tryInvoke(app, "rocket_sync_set", { id: fHv, form: { kind: "csv", sourceFile: "x", delimiter: ";", deleteOption: 0, importOnly: false, messageImport: false } }), /FEL: .*annan synkroll än mappens/);

      // AD: inloggningsuppgiften saknar sparat lösenord → lösenordsdialogen.
      const ask = await app.invoke("sync_now", { id: fAd });
      assert.deepEqual([ask.passwordFor, ask.found], ["AD utan lösenord", 0], "lösenordet behövs, inget synkat");
      await app.contextmenu(row(fAd));
      await app.click("[data-testid=menu-sync-now]");
      await app.waitForElement("[data-testid=sync-password]");
      assert.match(await app.eval(`document.querySelector("[data-testid=tree-dialog]").textContent`), /Lösenord för inloggningsuppgiften: AD utan lösenord/);
      await app.key("Escape");
      const adSpec = process.env.REMOTISH_TEST_AD?.split(",");
      if (adSpec && adSpec.length >= 4) {
        // Mot Samba-AD: servern tas ur Remotish källa på mappen (domänen remotish.test löses inte upp
        // här), allt annat ur miljöns block.
        const [url, user, password, ...base] = adSpec;
        const cred = await saveCredential(app, creds, "AD-konto", user, password);
        const r0 = await app.invoke("sync_ad", { form: { url, user, password, baseDn: base.join(","), includeDisabled: false, noTlsVerify: true, ouSubfolders: false, folder: "AD-synkroll", protocol: "Rdp" } });
        assert.equal(r0.folder, fAd, "samma mapp");
        q(`EXEC PropertiesSet '${fAd}', '${NIL}', '${AD_BLOCK}', N'${b64({ SyncType: 0, OU: base.join(","), ExcludeOU: ["System", "Users", "Builtin", "ForeignSecurityPrincipals", "Program Data", "Managed Service Accounts"].map((c) => `CN=${c},${base.join(",")}`).join("||"), CredentialsId: cred, Protocol: 3, UseSsl: false, SingleOU: true, IncludeStructure: true, SyncDeactivatedObjects: true, LastSync: "0001-01-01T00:00:00" })}'`);
        await openRocketDb(app, spec, db);
        await app.waitFor(`window.__TAURI_INTERNALS__.invoke("rocket_sync_get", { id: ${JSON.stringify(fAd)} }).then(i => i?.sync?.credentialsId === ${JSON.stringify(cred)})`, 20000, "AD-blocket läst");
        await waitTree(app, "AD-synkroll");
        const out = await app.invoke("sync_now", { id: fAd });
        assert.ok(out.found >= 1, `datorer hittade: ${JSON.stringify(out)}`);
        assert.match(block(fAd, AD_BLOCK).LastSync, /^20/, "AD-blockets LastSync");
        // OU-strukturen (IncludeStructure): containrarna blir mappar med objectGuid (decimala byte) som ExternalId.
        const dcs = (await node(fAd)).children.find((n) => n.text === "Domain Controllers");
        assert.ok(dcs && dcs.children.length >= 1, "Domain Controllers med domänkontrollanten");
        assert.match(q(`SELECT ExternalId FROM Items WHERE ItemId = '${dcs.id}'`), /^\d{16,}$/, "objectGuid som decimala byte");

        // Ny AD-synkmapp av typen Grupp (_Groups) med FQDN som namn, och lösenordsfrågan för en
        // uppgift som alltid frågar (AlwaysPromptForPassword).
        // Gruppen med domänkontrollanten som medlem (primärgruppen syns inte i `member`).
        const adContainer = process.env.REMOTISH_TEST_AD_CONTAINER ?? "remotish-ad";
        const grpName = `RemotishE2E${Date.now().toString(36)}`;
        const docker = (...a) => childProcess.execFileSync("docker", ["exec", adContainer, ...a], { windowsHide: true, encoding: "utf8" });
        docker("samba-tool", "group", "add", grpName);
        t.after(() => {
          try {
            docker("samba-tool", "group", "delete", grpName);
          } catch {}
        });
        docker("samba-tool", "group", "addmembers", grpName, "DC1$");
        const prompt = await saveCredential(app, creds, "AD fråga", user, "", { alwaysPrompt: true });
        const fGrp = await app.invoke("rocket_sync_folder_create", {
          parent: conns,
          name: "AD-grupp",
          form: { kind: "ad", syncType: 1, ou: `CN=${grpName},CN=Users,${base.join(",")}`, excludeOu: "", credentialsId: prompt, useSsl: false, protocol: "Rdp", includeStructure: true, syncDeactivatedObjects: true, deleteOption: 0, syncOnlyOsType: 0, nameMapping: 2 },
        });
        await waitQ(`SELECT COUNT(*) FROM ItemRoles WHERE ItemId = '${fGrp}'`, "1", "AD-gruppens roll sparad");
        q(`EXEC PropertiesSet '${fGrp}', '${NIL}', '5A3C1E2B-7F40-4D2B-9B61-52454D4F5404', N'${JSON.stringify({ kind: "ad", url, user: "", password: null, baseDn: "", includeDisabled: false, noTlsVerify: true, ouSubfolders: false, protocol: null })}'`);
        await openRocketDb(app, spec, db);
        await waitTree(app, "AD-grupp");
        await app.contextmenu(row(fGrp));
        await app.click("[data-testid=menu-sync-now]");
        await app.waitForElement("[data-testid=sync-password]");
        await app.fill("[data-testid=sync-password]", password);
        await app.click("[data-testid=tree-dialog-ok]");
        await toast(app, /AD-grupp: [1-9]\d* hittade/, "gruppen synkad med lösenordet som frågades");
        const grp = (await node(fGrp)).children;
        assert.ok(grp.length >= 1 && grp.every((n) => n.kind === "connection" && /\./.test(n.text)), `gruppens medlemmar med FQDN: ${grp.map((n) => n.text)}`);

        // Utan inloggningsuppgift: den inloggades Windows-identitet, som Samba-domänen inte känner.
        await app.invoke("rocket_sync_set", { id: fGrp, form: { kind: "ad", syncType: 1, ou: `CN=${grpName},CN=Users,${base.join(",")}`, excludeOu: "", credentialsId: null, useSsl: false, protocol: "Rdp", includeStructure: true, syncDeactivatedObjects: true, deleteOption: 0, syncOnlyOsType: 0, nameMapping: 2 } });
        assert.match(await tryInvoke(app, "sync_now", { id: fGrp }), /FEL: .*fel vid läsning från Active Directory.*Windows-identitet/);
      } else t.diagnostic("REMOTISH_TEST_AD saknas – AD-synken mot en katalog hoppas över");

      // Ny synkmapp med roll (Ny mapp + rollen i egenskapsdialogen): mappen, ItemRoles-raden
      // och blocket med standardfälten, och Synka nu kör den.
      await app.contextmenu(row(conns));
      await app.click("[data-testid=menu-new-sync-folder]");
      await app.waitForElement("[data-testid=rocket-sync-name]");
      await app.fill("[data-testid=rocket-sync-name]", "CSV ny");
      await app.fill("[data-testid=rocket-sync-role]", "csv");
      await app.fill("[data-testid=rocket-sync-file]", csv1);
      await app.click("[data-testid=tree-dialog-ok]");
      await toast(app, /Synkmappen ”CSV ny” skapades/, "skapad");
      await waitTree(app, "CSV ny");
      await waitQ(`SELECT COUNT(*) FROM Items WHERE Text = N'CSV ny'`, "1", "mappen sparad");
      const fNew = q(`SELECT ItemId FROM Items WHERE Text = N'CSV ny'`).toLowerCase();
      await waitQ(`SELECT RoleId FROM ItemRoles WHERE ItemId = '${fNew}'`, "672A00BA-4FEB-4EBD-BEB5-DE1BAEB339CD", "rollen Sync_Csv");
      assert.deepEqual(block(fNew, CSV_BLOCK), { SourceFile: csv1, DeleteOption: 0, CompareField: 0, Delimiter: ";", ImportOnly: false, MessageImport: false, LastSync: "0001-01-01T00:00:00" });
      assert.equal((await node(fNew)).syncSource, "rocket-csv");
      const outNew = await app.invoke("sync_now", { id: fNew });
      assert.deepEqual([outNew.found, outNew.added], [2, 2]);

      // Roller…: rollen visas och tas bort med blocket; Ångra lägger tillbaka en rad i taget.
      await app.contextmenu(row(fNew));
      await app.click("[data-testid=menu-roles]");
      await app.waitFor(`document.querySelector("[data-testid=role-row]")?.dataset.kind === "csv"`, 5000, "rollen visas");
      await app.click("[data-testid=role-remove]");
      await app.waitForElement("[data-testid=roles-empty]");
      await app.key("Escape");
      await waitQ(`SELECT COUNT(*) FROM ItemRoles WHERE ItemId = '${fNew}'`, "0", "BaseItemRolesRemove");
      await waitQ(`SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '${fNew}' AND RolePropertyId = '${CSV_BLOCK}'`, "0", "PropertiesRemove");
      assert.equal((await node(fNew)).syncSource ?? null, null, "ingen synkmapp utan roll");
      await app.invoke("undo_last");
      await waitQ(`SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '${fNew}' AND RolePropertyId = '${CSV_BLOCK}'`, "1", "första Ångra: blocket");
      assert.equal(q(`SELECT COUNT(*) FROM ItemRoles WHERE ItemId = '${fNew}'`), "0");
      assert.equal(await app.invoke("undo_info").then((i) => i.label), "La tillbaka den senast borttagna rollen");
      await app.invoke("undo_last");
      await waitQ(`SELECT COUNT(*) FROM ItemRoles WHERE ItemId = '${fNew}'`, "1", "andra Ångra: rollen (BaseItemRolesAdd)");
      assert.equal((await node(fNew)).syncSource, "rocket-csv");
      // En roll till via dialogen: Hyper-V med standardblocket; mappen har redan en synkroll.
      assert.match(await tryInvoke(app, "item_role_add", { id: fNew, kind: "hyperV" }), /FEL: .*har redan rollen CSV-synk/);
      const fHv2 = await app.invoke("item_create_folder", { parent: conns, name: "HV ny", private: null });
      await app.invoke("item_role_add", { id: fHv2, kind: "hyperV" });
      await waitQ(`SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '${fHv2}' AND RolePropertyId = '37AF349F-BD29-48FD-A042-748DA81FD9B6'`, "1", "Hyper-V-blocket");
      assert.deepEqual(block(fHv2, "37AF349F-BD29-48FD-A042-748DA81FD9B6"), { HyperVHost: "", CredId: NIL, CompareField: 0, DeleteOption: 0, IgnoreDestination: false, FlatSync: false, LastSync: "0001-01-01T00:00:00" });
      assert.deepEqual((await app.invoke("item_roles_get", { id: fHv2 })).map((r) => [r.kind, r.rocketName]), [["hyperV", "HyperV"]]);

      // Senast använda och profiler i miljöns InternalSettings (användarens rad i UserSettings_Internal).
      const INTERNAL = "AE7C7018-9DE0-4861-B53C-6D7B8AD8836F";
      await app.invoke("connect_multiple_options", { ids: [], options: { protocol: null, connectAs: null, place: 2, console: true, viaIp: false }, saveAs: "Delad profil" }).catch(() => null);
      await waitQ(`SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '${GS}' AND RolePropertyId = '${INTERNAL}'`, "1", "InternalSettings sparade");
      const me = q(`SELECT TOP 1 UserId FROM ItemProperties WHERE ItemId = '${GS}' AND RolePropertyId = '${INTERNAL}'`);
      assert.match(me, /^[0-9A-F-]{36}$/i, "personlig rad för användaren");
      const internal = block(GS, INTERNAL, me);
      assert.equal(internal.MultipleConnectionOptions[0].Name, "Delad profil");
      assert.deepEqual([internal.MultipleConnectionOptions[0].ConnectionOptions.SetPlace, internal.MultipleConnectionOptions[0].ConnectionOptions.Place, internal.MultipleConnectionOptions[0].ConnectionOptions.Console], [true, 2, true]);
      // En profil som redan finns i miljön syns i Remotish.
      internal.MultipleConnectionOptions.unshift({ Name: "Från miljön", ConnectionOptions: { ...internal.MultipleConnectionOptions[0].ConnectionOptions, SetConnectIP: true, SetPlace: false } });
      internal.LastUsedCredsItems = [{ Id: noPw, DisplayName: "AD utan lösenord", Props: null }];
      q(`EXEC PropertiesSet '${GS}', '${me}', '${INTERNAL}', N'${b64(internal)}'`);
      await openRocketDb(app, spec, db);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("multi_options_profiles").then(l => l.length === 2)`, 20000, "miljön omläst med den sparade profilen");
      await waitTree(app, "CSV ny");
      const prof = await app.invoke("multi_options_profiles");
      assert.deepEqual(prof.map((p) => p.name), ["Från miljön", "Delad profil"]);
      assert.equal(prof[0].options.viaIp, true);
      assert.deepEqual((await app.invoke("connect_as_options", { id: wol })).lastUsed, [{ label: "AD utan lösenord", connectAs: { kind: "credential", id: noPw } }]);
      await app.invoke("multi_options_profile_delete", { index: 0 });
      const until2 = Date.now() + 10000;
      while (block(GS, INTERNAL, me).MultipleConnectionOptions[0].Name !== "Delad profil" && Date.now() < until2) await sleep(200);
      assert.equal(block(GS, INTERNAL, me).MultipleConnectionOptions[0].Name, "Delad profil", "borttagen i miljön");

      // Sessionsvyn: SessionWatcher med ConnectionSettings.SessionRefreshInterval (ms) uppdaterar de
      // bevakade anslutningarna av sig själv (här felvägen: ingen inloggningsuppgift).
      q(`EXEC PropertiesSet '${GS}', '${NIL}', 'CBCBEDD6-258B-4CA3-A149-075EB1D8EC16', N'${b64({ SessionRefreshInterval: 700 })}'`);
      await openRocketDb(app, spec, db);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("session_refresh_interval").then(v => v === 700)`, 20000, "SessionRefreshInterval läst");
      await waitTree(app, "wol-miljö");
      await app.waitFor(`document.querySelector(${JSON.stringify(row(wol))})?.dataset.sessionInterval === "700"`, 20000, "webbvyns SessionWatcher med intervallet");
      await app.contextmenu(row(wol));
      await openSub(app, "menu-administration");
      await app.click("[data-testid=menu-admin-sessions]");
      await app.waitFor(`Number(document.querySelector(${JSON.stringify(row(wol))})?.dataset.sessionRefreshes) >= 2`, 15000, "två automatiska uppdateringar");
      q(`EXEC PropertiesSet '${GS}', '${NIL}', 'CBCBEDD6-258B-4CA3-A149-075EB1D8EC16', N'${b64({ SessionRefreshInterval: 0 })}'`);

      // Objektstatus: RefreshInterval (minuter) och OverrideNavigationImage.
      assert.equal(await app.invoke("item_state_refresh_interval"), 60000, "RefreshInterval 1 min");
      q(`EXEC ItemStateSet '${wol}', 1, '${KALLE}', '2026-11-24 08:00', '9999-12-31 23:59:59.997', N'', 0, N''`);
      assert.equal(await app.invoke("item_states_refresh"), true);
      const img = `document.querySelector(${JSON.stringify(row(wol) + " [data-testid=item-state-image]")})`;
      await app.waitFor(`${img}?.dataset.image === "forbidden"`, 10000, "bilden Connection_Forbidden ersätter nodens bild");
      q(`EXEC ItemStateRemove '${wol}'`);

      // Wake-on-LAN med miljöns NetworkSettings och ändringsloggposten "WakeOnLAN".
      assert.deepEqual(await app.invoke("settings_wake_on_lan"), { method: "Subnet", port: udp.address().port, fromEnvironment: true });
      const r = await app.invoke("items_wake_on_lan", { ids: [wol] });
      assert.deepEqual(r.sent, ["wol-miljö"]);
      const until = Date.now() + 5000;
      while (!packets.length && Date.now() < until) await sleep(50);
      assert.equal(packets[0]?.length, 102, "magiska paketet på miljöns port");
      await app.waitFor(
        `window.__TAURI_INTERNALS__.invoke("logs_get", { logType: 1 }).then(l => l.some(e => e.itemName === "wol-miljö" && JSON.parse(atob(e.details)).ResourceId === "WakeOnLAN"))`,
        10000,
        "WakeOnLAN i ändringsloggen",
      );
      await app.invoke("settings_set_wake_on_lan", { settings: { method: "Standard", port: 4009 } });
      const net = block(GS, "A36D80ED-11D5-4FBD-B75A-AE966B1F5EBD");
      assert.deepEqual([net.WOLMethod, net.WOLPort], [0, 4009], "skrivet i miljöns NetworkSettings");

      // "Visa sessionsinformation": kontrollerna före WTS-anropen.
      assert.match(await tryInvoke(app, "server_session_info", { id: wol, session: 2 }), /FEL: .*ingen inloggningsuppgift/);
    });
  } finally {
    udp.close();
    rmSync(dir, { recursive: true, force: true });
    try {
      sqlcmd(spec, "master", `IF DB_ID('${db}') IS NOT NULL BEGIN ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]; END`);
    } catch {}
  }
});

test("Dialogrutor och menyer ryms i fönstret: lång dialog (Ny synkmapp) scrollar, knapparna syns", async (t) => {
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    // Ett lågt fönster (som en liten skärm) – dialogen är högre än så.
    await app.cdp.send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 560, deviceScaleFactor: 1, mobile: false });
    try {
      await app.contextmenu(row(conns));
      // Menyn ryms (väntar ut öppningsanimationen).
      await app.waitFor(`(() => { const r = document.querySelector("[role=menu]").getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; })()`, 3000, "snabbmenyn ryms i fönstret");
      await app.click("[data-testid=menu-new-sync-folder]");
      await app.waitForElement("[role=dialog]");
      await app.fill("[data-testid=rocket-sync-role]", "ad");
      // Synkfälten (roll, synktyp, Custom1–3 …) laddas asynkront.
      await app.waitFor(`document.querySelectorAll("[role=dialog] .body input, [role=dialog] .body select").length >= 12`, 10000, "synkdialogens fält");
      await sleep(300);
      const geo = await app.eval(`(() => {
        const d = document.querySelector("[role=dialog]");
        const body = d.querySelector(".body");
        const r = d.getBoundingClientRect();
        const ok = document.querySelector("[data-testid=tree-dialog-ok]")?.getBoundingClientRect();
        return { top: r.top, bottom: r.bottom, h: innerHeight, scroll: body.scrollHeight, client: body.clientHeight, okBottom: ok?.bottom };
      })()`);
      t.diagnostic(JSON.stringify(geo));
      assert.ok(geo.top >= 0 && geo.bottom <= geo.h, `dialogen går utanför fönstret: ${JSON.stringify(geo)}`);
      assert.ok(geo.scroll > geo.client, `innehållet ska scrolla inne i dialogen: ${JSON.stringify(geo)}`);
      assert.ok(geo.okBottom !== undefined && geo.okBottom <= geo.h, `OK-knappen syns: ${JSON.stringify(geo)}`);
      // Sista fältet nås genom att scrolla ned.
      const last = await app.eval(`(() => {
        const d = document.querySelector("[role=dialog]");
        const body = d.querySelector(".body");
        body.scrollTop = body.scrollHeight;
        const fields = body.querySelectorAll("input, select, textarea");
        const r = fields[fields.length - 1].getBoundingClientRect();
        const b = body.getBoundingClientRect();
        return { top: r.top, bottom: r.bottom, bodyTop: b.top, bodyBottom: b.bottom };
      })()`);
      assert.ok(last.bottom <= last.bodyBottom + 1 && last.top >= last.bodyTop - 1, `sista fältet syns efter scroll: ${JSON.stringify(last)}`);
    } finally {
      await app.cdp.send("Emulation.clearDeviceMetricsOverride");
    }
  });
});

test("Anslutningslistan scrollar när anslutningarna inte ryms i fönstret", async (t) => {
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    for (let i = 0; i < 60; i++) {
      await saveConnection(app, conns, `scroll-${String(i).padStart(2, "0")}`, { protocol: "Raw", host: "127.0.0.1", port: 1 });
    }
    await app.cdp.send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 560, deviceScaleFactor: 1, mobile: false });
    try {
      await waitTree(app, "scroll-59");
      await sleep(300);
      const geo = await app.eval(`(() => {
        const tree = document.querySelector("[role=tree]");
        const side = document.querySelector(".sidebar").getBoundingClientRect();
        const r = tree.getBoundingClientRect();
        return { h: innerHeight, sideBottom: side.bottom, treeBottom: r.bottom, scroll: tree.scrollHeight, client: tree.clientHeight };
      })()`);
      t.diagnostic(JSON.stringify(geo));
      assert.ok(geo.sideBottom <= geo.h && geo.treeBottom <= geo.h, `sidopanelen går utanför fönstret: ${JSON.stringify(geo)}`);
      assert.ok(geo.scroll > geo.client, `listan ska kunna scrollas: ${JSON.stringify(geo)}`);
      // Sista anslutningen nås genom att scrolla ned.
      const last = await app.eval(`(() => {
        const tree = document.querySelector("[role=tree]");
        tree.scrollTop = tree.scrollHeight;
        const items = [...tree.querySelectorAll("[data-testid=tree-item]")];
        const r = items[items.length - 1].getBoundingClientRect();
        const b = tree.getBoundingClientRect();
        return { bottom: r.bottom, treeBottom: b.bottom, text: items[items.length - 1].textContent.trim() };
      })()`);
      assert.ok(last.bottom <= last.treeBottom + 1, `sista raden syns efter scroll: ${JSON.stringify(last)}`);
    } finally {
      await app.cdp.send("Emulation.clearDeviceMetricsOverride");
    }
  });
});

test("Avbryt i lösenordsfrågan när flera anslutningar startas avbryter alla, inte bara den första", async (t) => {
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    const ids = [];
    for (const name of ["lösen-a", "lösen-b", "lösen-c"]) ids.push(await saveConnection(app, conns, name, { protocol: "Ssh", host: "127.0.0.1", port: 1 }));
    await waitTree(app, "lösen-c");
    await app.click(row(ids[0]));
    for (const id of ids.slice(1)) await app.eval(`document.querySelector(${JSON.stringify(row(id))}).dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true }))`);
    await app.contextmenu(row(ids[2]));
    await app.click("text=Anslut alla");
    await app.waitForElement("[data-testid=password-input]", 15000);
    assert.match(await app.eval(`document.querySelector("[data-testid=password-queued]")?.textContent ?? ""`), /2 anslutningar till väntar/);
    assert.equal(await app.eval(`document.querySelector("[data-testid=password-cancel]").textContent.trim()`), "Avbryt alla");
    await app.click("[data-testid=password-cancel]");
    await sleep(1000);
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=password-input]")`), false, "inga fler lösenordsfrågor efter Avbryt");
    const open = (await app.invoke("sessions_list")).filter((s) => ids.includes(s.connection));
    assert.equal(open.length, 0, `inga sessioner startades: ${JSON.stringify(open)}`);
  });
});

/** Markerar raderna (första med klick, resten med Ctrl+klick). */
async function selectRows(app, ids) {
  await app.click(row(ids[0]));
  for (const id of ids.slice(1)) await app.eval(`document.querySelector(${JSON.stringify(row(id))}).dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true }))`);
}

test("Flera markerade: användare och lösenord anges en gång och används för alla (Anslut alla som, och lösenordsfrågan)", async (t) => {
  const tcp = await tcpServer();
  try {
    await withApp(t, async (app) => {
      const { conns } = await roots(app);
      const ids = [];
      for (const name of ["en-gång-a", "en-gång-b", "en-gång-c"]) ids.push(await saveConnection(app, conns, name, { protocol: "Ssh", host: "127.0.0.1", port: tcp.port }));
      await waitTree(app, "en-gång-c");
      const reached = async (n, what) => {
        const deadline = Date.now() + 15000;
        while (tcp.accepted.length < n && Date.now() < deadline) await sleep(100);
        assert.equal(tcp.accepted.length, n, what);
      };
      const noPrompt = async () => {
        await sleep(800);
        assert.equal(await app.eval(`!!document.querySelector("[data-testid=password-input], [data-testid=login-password]")`), false, "inga fler inloggningsfrågor");
      };

      // 1. Anslut alla som → Anpassad…: en inloggningsruta för alla tre, ingen lösenordsfråga per server.
      await selectRows(app, ids);
      await app.contextmenu(row(ids[2]));
      await openSub(app, "menu-connect-all-as");
      await app.click("[data-testid=connect-as-custom]");
      await app.waitForElement("[data-testid=login-password]");
      assert.match(await app.eval(`document.querySelector("[role=dialog]").textContent`), /3 markerade/);
      await app.fill("[data-testid=login-username]", "kalle");
      await app.fill("[data-testid=login-password]", "Hemligt-1");
      await app.click("[data-testid=tree-dialog-ok]");
      await reached(3, "alla tre ansluter med samma inloggning");
      await noPrompt();
      for (const id of ids) {
        const last = await app.invoke("connect_as_options", { id });
        assert.deepEqual(last.lastUsed[0]?.connectAs, { kind: "custom", username: "kalle" }, `senast använda för ${id}`);
      }
      for (const s of await app.invoke("sessions_list")) await app.invoke("session_close", { id: s.id });

      // 2. Anslut alla utan sparat lösenord: lösenordet anges en gång ("Använd för alla" är förvalt).
      await selectRows(app, ids);
      await app.contextmenu(row(ids[2]));
      await app.click("text=Anslut alla");
      await app.waitForElement("[data-testid=password-input]", 15000);
      assert.equal(await app.eval(`document.querySelector("[data-testid=password-for-all]").checked`), true, "Använd för alla är förvalt");
      assert.equal(await app.eval(`document.querySelector("[data-testid=password-ok]").textContent.trim()`), "Anslut alla");
      await app.fill("[data-testid=password-user]", "kalle");
      await app.fill("[data-testid=password-input]", "Hemligt-2");
      await app.click("[data-testid=password-ok]");
      await reached(6, "alla tre ansluter efter en lösenordsfråga");
      await noPrompt();
    });
  } finally {
    tcp.close();
  }
});

test("Högerklick på en anslutning visar en kort meny; Visa fler alternativ och Skift+högerklick visar hela menyn", async (t) => {
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    const id = await saveConnection(app, conns, "kort-meny", { protocol: "Ssh", host: "127.0.0.1", port: 1 });
    await waitTree(app, "kort-meny");
    const labels = `[...document.querySelectorAll("[role=menu] [role=menuitem]")].map(e => e.querySelector(".lbl").textContent.trim())`;

    await app.contextmenu(row(id), { full: false });
    await app.waitForElement("[data-testid=menu-more]");
    const short = await app.eval(labels);
    assert.deepEqual(short.slice(0, 3), ["Anslut", "Öppna SFTP", "Anslut som"], short.join(", "));
    assert.ok(short.length <= 12, `kort meny: ${short.length} rader`);
    assert.ok(!short.includes("Anslut med alternativ") && !short.includes("Administration") && !short.includes("Klipp ut"), short.join(", "));
    assert.equal(short.at(-1), "Visa fler alternativ");

    // Visa fler alternativ: hela menyn på samma plats, utan Visa fler alternativ.
    await app.click("[data-testid=menu-more]");
    await app.waitForElement("[data-testid=menu-connect-options]");
    const full = await app.eval(labels);
    assert.ok(full.length > short.length + 10, `hela menyn: ${full.length} rader`);
    assert.ok(full.includes("Administration") && full.includes("Klipp ut") && !full.includes("Visa fler alternativ"), full.join(", "));
    await app.eval(`document.dispatchEvent(new KeyboardEvent("keydown", {key: "Escape"})); window.dispatchEvent(new KeyboardEvent("keydown", {key: "Escape"}))`);
    await app.waitFor(`!document.querySelector("[role=menu]")`, 5000, "menyn stängd");

    // Skift+högerklick: hela menyn direkt.
    await app.contextmenu(row(id), { full: true });
    await app.waitForElement("[data-testid=menu-connect-options]");
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=menu-more]")`), false);
    assert.equal((await app.eval(labels)).length, full.length);
  });
});

test("Flermarkering flyttar inte trädet; sökrutan markerar allt vid dubbelklick och har en rensaknapp", async (t) => {
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    const a = await saveConnection(app, conns, "hopp-a", { protocol: "Ssh", host: "127.0.0.1", port: 1 });
    const b = await saveConnection(app, conns, "hopp-b", { protocol: "Ssh", host: "127.0.0.1", port: 1 });
    await waitTree(app, "hopp-b");
    const top = (id) => app.eval(`Math.round(document.querySelector(${JSON.stringify(row(id))}).getBoundingClientRect().top)`);
    const treeTop = () => app.eval(`Math.round(document.querySelector("[role=tree]").getBoundingClientRect().top)`);
    await app.click(row(a));
    const before = { a: await top(a), tree: await treeTop() };
    await selectRows(app, [a, b]);
    await app.waitForElement("[data-testid=multi-count]");
    assert.deepEqual({ a: await top(a), tree: await treeTop() }, before, "trädet ligger kvar när rutan visas");
    await app.click("[data-testid=multi-count] button");
    await app.waitFor(`!document.querySelector("[data-testid=multi-count]")`, 5000, "rutan borta");
    assert.deepEqual({ a: await top(a), tree: await treeTop() }, before, "trädet ligger kvar när rutan försvinner");

    // Sökrutan: ingen rensaknapp när den är tom; dubbelklick markerar hela texten; krysset rensar.
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=tree-search-clear]")`), false);
    await app.fill("[data-testid=tree-search]", "hopp a b");
    await app.waitForElement("[data-testid=tree-search-clear]");
    await app.eval(`(() => { const el = document.querySelector("[data-testid=tree-search]"); el.focus(); el.setSelectionRange(1, 2); el.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); })()`);
    assert.deepEqual(await app.eval(`(() => { const el = document.querySelector("[data-testid=tree-search]"); return [el.selectionStart, el.selectionEnd]; })()`), [0, 8]);
    await app.click("[data-testid=tree-search-clear]");
    await app.waitFor(`document.querySelector("[data-testid=tree-search]").value === "" && !document.querySelector("[data-testid=tree-search-clear]")`, 5000, "sökningen rensad");
    await waitTree(app, "hopp-a");
  });
});

test("Dölj panelen automatiskt: visas när pekaren vilar på ikonen och döljs när pekaren lämnar den eller en anslutning öppnas", async (t) => {
  const tcp = await tcpServer();
  t.after(() => tcp.close());
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    const id = await saveConnection(app, conns, "dold-panel", { protocol: "Ssh", host: "127.0.0.1", port: tcp.port });
    await waitTree(app, "dold-panel");
    const visible = `getComputedStyle(document.querySelector("[data-testid=sidebar]")).visibility === "visible"`;
    const mainLeft = () => app.eval(`Math.round(document.querySelector("main.main").getBoundingClientRect().left)`);
    const fire = (sel, type) => app.eval(`document.querySelector(${JSON.stringify(sel)}).dispatchEvent(new MouseEvent(${JSON.stringify(type)}))`);
    const pinnedLeft = await mainLeft();
    assert.ok(pinnedLeft > 200, `fäst panel tar plats (${pinnedLeft})`);

    await app.click("[data-testid=sidebar-pin]");
    await app.waitFor(`document.querySelector("[data-testid=sidebar]").dataset.autohide === "true" && !(${visible})`, 5000, "panelen döljs");
    assert.ok((await mainLeft()) < 60, "flikytan tar panelens plats");

    // Pekaren på ikonen visar panelen ovanpå flikarna; när den lämnar döljs den.
    await fire("[data-testid=rail-connections]", "mouseenter");
    await app.waitFor(visible, 5000, "panelen visas");
    assert.ok((await mainLeft()) < 60, "panelen ligger ovanpå, flikytan flyttas inte");
    await fire("[data-testid=rail-connections]", "mouseleave");
    await app.waitFor(`!(${visible})`, 5000, "panelen döljs när pekaren lämnar");

    // En anslutning från panelen döljer den.
    await fire("[data-testid=rail-connections]", "mouseenter");
    await fire("[data-testid=sidebar]", "mouseenter");
    await app.waitFor(visible, 5000, "panelen visas");
    await app.dblclick(row(id));
    await app.waitFor(`!(${visible})`, 15000, "panelen döljs när anslutningen öppnas");
    // Utan inloggning frågar Remotish efter lösenordet; panelen är redan dold.
    await app.waitForElement("[data-testid=password-cancel]", 15000);
    await app.click("[data-testid=password-cancel]");

    // Ctrl+B visar panelen; fäst den igen.
    await app.eval(`window.dispatchEvent(new KeyboardEvent("keydown", { key: "b", ctrlKey: true }))`);
    await app.waitFor(visible, 5000, "Ctrl+B visar panelen");
    await app.click("[data-testid=sidebar-pin]");
    await app.waitFor(`document.querySelector("[data-testid=sidebar]").dataset.autohide === "false"`, 5000, "fäst igen");
    assert.equal(await mainLeft(), pinnedLeft);
    assert.equal(await app.eval(`localStorage.getItem("remotish-sidebar-autohide")`), "0");
  });
});

test("Ctrl+K: den markerade anslutningen erbjuder senast använda inloggning (Skift+Enter, Tab byter)", async (t) => {
  const tcp = await tcpServer();
  try {
    await withApp(t, async (app) => {
      const { conns, creds } = await roots(app);
      const drift = await saveCredential(app, creds, "Drift-admin", "drift", "pw1");
      const annan = await saveCredential(app, creds, "Annan", "annan", "pw2");
      const x = await saveConnection(app, conns, "pal-x", { protocol: "Telnet", host: "127.0.0.1", port: tcp.port });
      const y = await saveConnection(app, conns, "pal-y", { protocol: "Telnet", host: "127.0.0.1", port: tcp.port });
      await waitTree(app, "pal-y");
      // Senast använda: först Drift-admin, sedan Annan (står först).
      await app.invoke("connect_as", { id: x, connectAs: { kind: "credential", id: drift } });
      await app.invoke("connect_as", { id: x, connectAs: { kind: "credential", id: annan } });
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("connect_as_options", { id: ${JSON.stringify(y)} }).then(o => o.lastUsed.length === 2)`, 10000, "två senast använda");

      await app.click("button.new-tab");
      await app.waitForElement("[data-testid=palette-input]");
      await app.fill("[data-testid=palette-input]", "pal-y");
      const chip = `document.querySelector("[data-testid=palette-connect-as]")?.textContent`;
      await app.waitFor(`${chip}?.includes("som Annan") && ${chip}.includes("1/2")`, 10000, "som Annan");
      await app.key("Tab");
      await app.waitFor(`${chip}?.includes("som Drift-admin") && ${chip}.includes("2/2")`, 5000, "Tab byter");
      assert.equal(await app.eval(`document.activeElement?.dataset.testid`), "palette-input", "fokus stannar i sökrutan");
      await app.key("Enter", { shift: true });
      await app.waitFor(`!document.querySelector("[data-testid=palette-input]")`, 5000, "paletten stängs");
      await waitForSession(app, `s => s.connection === ${JSON.stringify(y)}`, 15000);
      const after = await app.invoke("connect_as_options", { id: y });
      assert.deepEqual(after.lastUsed[0].connectAs, { kind: "credential", id: drift }, "ansluten som Drift-admin");

      // Vanlig Enter ansluter som förut (anslutningens egen inloggning).
      await app.click("button.new-tab");
      await app.waitForElement("[data-testid=palette-input]");
      await app.fill("[data-testid=palette-input]", "pal-x");
      await app.waitFor(`${chip}?.includes("som Drift-admin")`, 10000, "senast använda först");
    });
  } finally {
    tcp.close();
  }
});

test("Ctrl+K: klick på som … visar alla inloggningar (senast använda och sparade) och Anpassad…", async (t) => {
  const tcp = await tcpServer();
  try {
    await withApp(t, async (app) => {
      const { conns, creds } = await roots(app);
      const used = await saveCredential(app, creds, "Använd", "a", "pw1");
      const other = await saveCredential(app, creds, "Oanvänd", "o", "pw2");
      const x = await saveConnection(app, conns, "val-x", { protocol: "Telnet", host: "127.0.0.1", port: tcp.port });
      await waitTree(app, "val-x");
      await app.invoke("connect_as", { id: x, connectAs: { kind: "credential", id: used } });
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("connect_as_options", { id: ${JSON.stringify(x)} }).then(o => o.lastUsed.length === 1)`, 10000, "senast använda");

      await app.click("button.new-tab");
      await app.waitForElement("[data-testid=palette-input]");
      await app.fill("[data-testid=palette-input]", "val-x");
      await app.waitFor(`document.querySelector("[data-testid=palette-connect-as]")?.textContent.includes("som Använd")`, 10000, "som Använd");
      await app.click("[data-testid=palette-connect-as]");
      const items = await app.waitFor(`(() => { const l = [...document.querySelectorAll("[data-testid=palette-as-item]")].map(e => e.textContent.trim()); return l.length ? l : null; })()`, 5000, "listan");
      assert.deepEqual(items, ["Användsenast använd", "Oanvänd"], "senast använda först (med märkning), sedan övriga sparade");
      assert.ok(await app.eval(`!!document.querySelector("[data-testid=palette-as-custom]")`), "Anpassad…");
      // Tangentbord: ↓ till Oanvänd, Enter ansluter som den.
      await app.key("ArrowDown");
      await app.key("Enter");
      await app.waitFor(`!document.querySelector("[data-testid=palette-input]")`, 5000, "paletten stängs");
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("connect_as_options", { id: ${JSON.stringify(x)} }).then(o => o.lastUsed[0]?.connectAs?.id === ${JSON.stringify(other)})`, 10000, "ansluten som Oanvänd");
    });
  } finally {
    tcp.close();
  }
});
