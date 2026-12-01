// Miljöfunktioner i det nya gränssnittet: redigera flera objekt samtidigt (Multi-Edit) med
// massåtgärder i trädet, portabel version, offlineläge med ändringar och synk, samt personliga
// värden och arv av egenskapsblock (ItemPropertiesUsage) i Rocket-databaser.
//
//   REMOTISH_TEST_MSSQL="värd,port,användare,lösenord"   SQL Server i Docker (container remotish-mssql)
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, existsSync, readFileSync, readdirSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import dgram from "node:dgram";
import net from "node:net";
import { App, withApp, waitForSession, needServer, sleep, sqlcmd, createRocketDb, localClipboard, withLocalClipboard } from "./harness.mjs";

const E = "[data-testid=pane]:not(.hidden) ";
const treeTexts = `[...document.querySelectorAll("[data-testid=tree-item] .text")].map(e => e.textContent.trim())`;
const waitTree = (app, text) => app.waitFor(`${treeTexts}.includes(${JSON.stringify(text)})`, 15000, `trädet visar ${text}`);
const row = (id) => `[data-testid=tree-item][data-id="${id}"]`;

/** Klick på en trädrad med modifierare (som användaren Ctrl/Skift-klickar). */
const clickWith = (app, id, mods) =>
  app.eval(`document.querySelector(${JSON.stringify(row(id))}).dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: ${!!mods.ctrl}, shiftKey: ${!!mods.shift} }))`);

const selectedIds = (app) => app.eval(`[...document.querySelectorAll("[data-testid=tree-item][aria-selected=true]")].map(e => e.dataset.id)`);

/** Anropar ett kommando och returnerar "ok" eller felmeddelandet. */
const tryInvoke = (app, cmd, args) =>
  app.eval(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)}).then(() => "ok", (e) => "FEL: " + e)`);

async function findNode(app, text) {
  const walk = (ns) => {
    for (const n of ns) {
      if (n.text === text) return n;
      const f = walk(n.children);
      if (f) return f;
    }
    return null;
  };
  return walk(await app.invoke("tree_get"));
}

/** Skapar en anslutning direkt i backenden (förberedelse). */
const saveConnection = (app, parent, name, settings) =>
  app.invoke("item_save", { request: { kind: "connection", id: null, parent, name, description: "", externalId: null, settings } });

const NIL = "00000000-0000-0000-0000-000000000000";
const GLOBAL_SETTINGS = "1BF121C1-EFC4-4851-9407-D652D3B7C5BF";
const PERMISSIONS_BLOCK = "2924F6D4-8AB0-4EA4-8FE7-1BB078EC86B7";
const BASE_SECURITY = "AC6BCB25-281B-4304-AF85-0583CF7F689C";

/** Den inloggade Windows-användarens SID (`whoami /user`). */
function mySid() {
  const whoami = join(process.env.SystemRoot ?? "C:\\Windows", "System32", "whoami.exe");
  const line = execFileSync(whoami, ["/user", "/fo", "csv", "/nh"]).toString().trim();
  return line.split(",").pop().replaceAll('"', "");
}

test("Multi-Edit: tre anslutningar får gemensamma fält, flyttas, blir favoriter, ansluts och tas bort samtidigt", async (t) => {
  await withApp(t, async (app) => {
    const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
    const servers = await app.invoke("item_create_folder", { parent: root.id, name: "Servrar" });
    const archive = await app.invoke("item_create_folder", { parent: root.id, name: "Arkiv" });
    const ids = [];
    for (const i of [1, 2, 3]) ids.push(await saveConnection(app, servers, `srv${i}`, { protocol: "Rdp", host: `srv${i}`, username: "adm" }));
    await waitTree(app, "Servrar");
    await app.dblclick(row(servers));
    await waitTree(app, "srv3");

    // Klick + Skift-klick markerar ett intervall; Ctrl-klick tar bort och lägger till.
    await app.click(row(ids[0]));
    await clickWith(app, ids[2], { shift: true });
    assert.deepEqual((await selectedIds(app)).sort(), [...ids].sort(), "Skift-klick markerar srv1–srv3");
    await app.waitForElement("[data-testid=multi-count]");
    await clickWith(app, ids[1], { ctrl: true });
    assert.deepEqual((await selectedIds(app)).sort(), [ids[0], ids[2]].sort(), "Ctrl-klick avmarkerar srv2");
    // Tangentbordet: fokus på srv1, Skift+Pil ned två gånger.
    await app.click(row(ids[0]));
    await app.eval(`document.querySelector(${JSON.stringify(row(ids[0]))}).focus()`);
    await app.key("ArrowDown", { shift: true });
    await app.key("ArrowDown", { shift: true });
    assert.deepEqual((await selectedIds(app)).sort(), [...ids].sort(), "Skift+Pil ned markerar tre");

    // Snabbmenyn för markeringen → Redigera 3 objekt. Bara ikryssade fält skrivs.
    await app.contextmenu(row(ids[1]));
    await app.click("text=Redigera 3 objekt");
    await app.waitForElement("[data-testid=multi-edit][data-kind=connection]");
    assert.equal(await app.eval(`document.querySelector("[data-testid=me-Text]")`), null, "namnet går inte att multi-redigera");
    await app.fill("[data-testid=me-BaseDestination]", "%Destination%.corp.local");
    await app.fill("[data-testid=me-Port]", "3390");
    await app.click("[data-testid=me-RdpClipboard]");
    assert.equal(await app.eval(`document.querySelector("[data-testid=me-check-BaseDestination]").checked`), true, "att ändra ett fält kryssar i det");
    await app.click("[data-testid=me-save]");
    await app.waitFor(`!document.querySelector("[data-testid=multi-edit]")`, 10000, "dialogen stängs");
    for (const [i, id] of ids.entries()) {
      const d = await app.invoke("item_get", { id });
      assert.equal(d.name, `srv${i + 1}`, "namnen ändras inte");
      assert.equal(d.connection.host, `srv${i + 1}.corp.local`, "%Destination% = objektets gamla värd");
      assert.equal(d.connection.port, 3390);
      assert.equal(d.connection.rdp.redirect_clipboard, true, "kryssrutan Dela urklipp sattes på i alla");
      assert.equal(d.connection.username, "adm", "fält som inte kryssats i lämnas orörda");
    }

    // Alla tre blir favoriter med ett menyval.
    await app.contextmenu(row(ids[0]));
    await app.click("text=Lägg till i favoriter");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => t.find(n => n.kind === "folder-favorites").children.length === 3)`, 10000, "tre favoriter");

    // Klipp ut alla tre och klistra in i Arkiv (en sparning).
    await app.contextmenu(row(ids[0]));
    await app.click("text=Klipp ut");
    await app.contextmenu(row(archive));
    await app.click("text=Klistra in");
    await app.waitFor(
      `window.__TAURI_INTERNALS__.invoke("tree_get").then(t => { const c = t.find(n => n.kind === "folder-connections"); const a = c.children.find(n => n.text === "Arkiv"); return a && a.children.length === 3; })`,
      10000,
      "alla tre ligger i Arkiv",
    );
    for (const id of ids) assert.equal((await app.invoke("item_get", { id })).parentId, archive);

    // Ta bort två samtidigt med Delete; deras favoriter försvinner också (BaseItemRemove).
    // Klistra in fällde ut Arkiv.
    await waitTree(app, "srv1");
    await app.click(row(ids[0]));
    await clickWith(app, ids[1], { ctrl: true });
    await app.eval(`document.querySelector(${JSON.stringify(row(ids[1]))}).focus()`);
    await app.key("Delete");
    await app.waitFor(`document.body.innerText.includes("Ta bort 2 objekt?")`, 5000, "bekräftelsen för två objekt");
    await app.click("[data-testid=prompt-ok]");
    await app.waitFor(`!${treeTexts}.includes("srv1") && !${treeTexts}.includes("srv2")`, 10000, "srv1 och srv2 borta");
    assert.ok((await app.eval(treeTexts)).includes("srv3"));
    const favs = (await app.invoke("tree_get")).find((n) => n.kind === "folder-favorites").children;
    assert.equal(favs.length, 1, "favoriterna för borttagna objekt togs bort");

    // Anslut alla: två lokala skal i en mapp startas med ett menyval på mappen och anslutningarna.
    const shells = await app.invoke("item_create_folder", { parent: root.id, name: "Skal" });
    const s1 = await saveConnection(app, shells, "skal1", { protocol: "LocalShell", host: "localhost", shell_path: "cmd" });
    const s2 = await saveConnection(app, shells, "skal2", { protocol: "LocalShell", host: "localhost", shell_path: "cmd" });
    await waitTree(app, "Skal");
    await app.dblclick(row(shells));
    await waitTree(app, "skal2");
    await app.click(row(s1));
    await clickWith(app, s2, { ctrl: true });
    await app.contextmenu(row(s2));
    await app.click("text=Anslut alla");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.filter(s => s.connected && s.protocol === "LocalShell").length === 2)`, 20000, "två lokala skal anslutna");
    for (const s of await app.invoke("sessions_list")) await app.invoke("session_close", { id: s.id });

    // Olika typer kan inte redigeras samtidigt (MultiEditDifferentTypesDetails).
    assert.match(await tryInvoke(app, "items_multi_edit", { ids: [s1, shells], fields: { BaseDescription: "x" } }), /olika typ/);
    assert.match(await tryInvoke(app, "items_multi_edit", { ids: [s1, s2], fields: { Text: "x" } }), /kan inte redigeras/);
  });
});

/** Processer som kör en viss programfil (för att se att inget lämnas kvar). */
function processesAt(exe) {
  const ps = "@(Get-CimInstance Win32_Process -Filter \"Name='remotish-desktop.exe'\" | Where-Object { $_.ExecutablePath -eq $env:REMOTISH_EXE }).Count; exit 0";
  return Number(execFileSync("powershell.exe", ["-NoProfile", "-Command", ps], { env: { ...process.env, REMOTISH_EXE: exe } }).toString().trim() || "0");
}

test("Portabel version: skapas i en katalog och startar där med data bredvid programmet", async (t) => {
  const dest = mkdtempSync(join(tmpdir(), "remotish-portable-"));
  const exe = join(dest, "remotish-desktop.exe");
  try {
    await withApp(t, async (app) => {
      const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      await saveConnection(app, root.id, "Portabel-anslutning", { protocol: "LocalShell", host: "localhost", shell_path: "cmd" });
      await waitTree(app, "Portabel-anslutning");
      assert.equal((await app.invoke("rights_global")).portableVersion, true);
      await app.click("[data-testid=env-switch]");
      await app.click("text=Skapa portabel version…");
      await app.waitForElement("[data-testid=portable-advice]");
      assert.match(await app.eval(`document.querySelector("[data-testid=portable-advice]").textContent`), /lokala miljön kopieras/);
      // Programmets egen katalog vägras (PortableVersion_PathRelativeToStartup).
      const appDir = (await app.invoke("settings_info")).dataDir;
      assert.match(await tryInvoke(app, "portable_create", { request: { destination: join(appDir, "usb"), copyProgram: false } }), /datakatalog/);
      await app.fill("[data-testid=portable-path]", dest);
      await app.click("[data-testid=portable-ok]");
      await app.waitForElement("[data-testid=portable-done]", 60000);
    });
    for (const f of ["remotish-desktop.exe", "remotish-portable.json", "data/default.remotish"]) assert.ok(existsSync(join(dest, f)), `${f} finns i den portabla katalogen`);
    const cfg = JSON.parse(readFileSync(join(dest, "remotish-portable.json"), "utf8"));
    assert.equal(cfg.dataDir, "data");
    assert.deepEqual(cfg.environment, { kind: "local", file: "default.remotish" });
    if (existsSync(join(dest, "..", "remotish-rdp.exe")) || existsSync(join(dest, "remotish-rdp.exe"))) t.diagnostic("remotish-rdp.exe kopierades");
    const before = statSync(join(dest, "data", "default.remotish")).mtimeMs;

    // Starta den portabla kopian utan datakatalog i miljön: den ska använda data bredvid sig.
    const portable = await App.launch({ exe, portable: true });
    try {
      const info = await portable.invoke("app_info");
      assert.equal(info.portable, true, "appen vet att den är portabel");
      const settings = await portable.invoke("settings_info");
      assert.equal(settings.dataDir.toLowerCase(), join(dest, "data").toLowerCase(), "datakatalogen ligger bredvid programmet");
      await waitTree(portable, "Portabel-anslutning");
      assert.equal(processesAt(exe), 1, "den portabla kopian körs från sin katalog");
      assert.ok(await portable.eval(`!!document.querySelector(".st-portable")`), "statusraden visar Portabel");
      // En ändring i den portabla kopian sparas i dess egen datakatalog.
      const root = (await portable.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      await portable.invoke("item_create_folder", { parent: root.id, name: "Från USB" });
      await waitTree(portable, "Från USB");
      assert.ok(existsSync(join(dest, "data", "webview2")), "WebView2-profilen ligger i den portabla katalogen");
    } finally {
      await portable.closeAndWait();
    }
    assert.ok(statSync(join(dest, "data", "default.remotish")).mtimeMs >= before);
    // Starta om och kontrollera att ändringen finns kvar i den portabla miljön.
    const again = await App.launch({ exe, portable: true });
    try {
      await waitTree(again, "Från USB");
    } finally {
      await again.closeAndWait();
    }
    assert.equal(processesAt(exe), 0, "ingen portabel process lämnas kvar");
  } finally {
    await sleep(1500);
    rmSync(dest, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  }
});

/** Fyller i SQL-dialogen och trycker Anslut. */
async function submitSql(app, spec, db) {
  await app.click("[data-testid=env-switch]");
  await app.click("text=Rocket-databas (SQL Server)…");
  await app.fill("[data-testid=sql-server]", spec[0]);
  await app.fill("[data-testid=sql-port]", spec[1]);
  await app.fill("[data-testid=sql-database]", db);
  // Autentiseringstyperna laddas asynkront när dialogen öppnas; utan alternativet "1" tar valet inte.
  await app.waitFor(`!!document.querySelector("[data-testid=sql-auth] option[value='1']")`, 10000, "autentiseringstyperna");
  await app.fill("[data-testid=sql-auth]", "1");
  await app.fill("[data-testid=sql-user]", spec[2]);
  await app.fill("[data-testid=sql-password]", spec[3]);
  await app.click("[data-testid=sql-ok]");
}

async function waitRow(spec, db, sql, what) {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    if (sqlcmd(spec, db, `SET NOCOUNT ON; ${sql}`).trim().startsWith("1")) return;
    await sleep(300);
  }
  throw new Error(`databasen visade inte ${what}`);
}

test("Offlineläge: Rocket-databasen går ner, miljön ändras offline, och vid återanslutning synkas valda ändringar med konflikter markerade", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishOff_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const dataDir = mkdtempSync(join(tmpdir(), "remotish-e2e-offline-"));
  try {
    // 1. Online: öppna databasen och skapa en anslutning till ett lokalt skal.
    const first = await App.launch({ dataDir });
    let conn, doomed;
    try {
      await submitSql(first, spec, db);
      await first.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "databasen öppnad");
      const root = (await first.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      conn = await saveConnection(first, root.id, "Offline-skal", { protocol: "LocalShell", host: "localhost", shell_path: "cmd" });
      doomed = await saveConnection(first, root.id, "Tas-bort-i-db", { protocol: "LocalShell", host: "localhost", shell_path: "cmd" });
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${conn}'`, "anslutningen");
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${doomed}'`, "den andra anslutningen");
      // Offlinekopian skrivs när databasen tagit emot ändringen.
      await first.waitFor(`/Sparade/.test(document.querySelector("[data-testid=status]").textContent)`, 10000, "sparat i databasen");
      await sleep(500);
    } finally {
      await first.closeAndWait();
    }
    const offlineDir = join(dataDir, "offline");
    assert.ok(existsSync(offlineDir), "offlinekopian finns i datakatalogen");

    // 2. Databasen går ner.
    sqlcmd(spec, "master", `ALTER DATABASE [${db}] SET OFFLINE WITH ROLLBACK IMMEDIATE`);

    await withApp(t, { dataDir }, async (app) => {
      await submitSql(app, spec, db);
      await app.waitForElement("[data-testid=sql-error]", 30000);
      await app.waitForElement("[data-testid=sql-offline-offer]", 10000);
      await app.click("[data-testid=sql-offline]");
      await app.waitForElement("[data-testid=offline-banner]", 15000);
      const info = await app.invoke("app_info");
      assert.equal(info.offline, true);
      assert.ok(info.environment.includes(db));
      assert.ok(await app.eval(`!!document.querySelector("[data-testid=status-offline]")`), "statusraden visar Offline");
      const rights = await app.invoke("rights_global");
      assert.equal(rights.readOnly, false, "offline går att ändra");
      await waitTree(app, "Offline-skal");

      // Ändringar offline köas lokalt (OfflineChanges.json): byt namn, skapa en mapp och ändra
      // ett objekt som sedan tas bort i databasen.
      assert.equal(await app.eval(`document.querySelector("[data-testid=new-connection]").disabled`), false);
      const node = await findNode(app, "Offline-skal");
      assert.equal(node.rights.edit, true);
      await app.invoke("item_rename", { id: conn, name: "Ändrad-offline" });
      const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      const newFolder = await app.invoke("item_create_folder", { parent: root.id, name: "Offline-mapp" });
      await app.invoke("item_rename", { id: doomed, name: "Tas-bort-offline" });
      await waitTree(app, "Ändrad-offline");
      await waitTree(app, "Offline-mapp");
      const pendingFiles = () => (existsSync(offlineDir) ? readdirSync(offlineDir).filter((f) => f.endsWith(".changes.bin")) : []);
      assert.equal(pendingFiles().length, 1, "ändringarna sparas DPAPI-skyddade bredvid kopian");
      assert.ok(!readFileSync(join(offlineDir, pendingFiles()[0])).toString("latin1").includes("Offline-mapp"), "ändringsfilen är krypterad");
      assert.match((await app.invoke("app_info")).status, /väntar på synk/);

      // Anslutningen fungerar offline.
      await app.dblclick(row(conn));
      const s = await waitForSession(app, "s => s.connected && s.protocol === 'LocalShell'");
      await app.invoke("session_close", { id: s.id });

      // Försök återansluta medan databasen fortfarande är nere: kvar offline.
      await app.click("[data-testid=offline-reconnect]");
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("app_info").then(i => /fortfarande/.test(i.status))`, 30000, "fortfarande offline");
      assert.equal((await app.invoke("app_info")).offline, true);

      // 3. Databasen kommer tillbaka; under tiden har någon tagit bort den ena anslutningen och ändrat
      // den andras beskrivning i databasen.
      sqlcmd(spec, "master", `ALTER DATABASE [${db}] SET ONLINE`);
      sqlcmd(spec, db, `EXEC BaseItemRemove '${doomed}'; UPDATE dbo.Items SET Description = N'ändrad i databasen' WHERE ItemId = '${conn}';`);
      await app.click("[data-testid=offline-reconnect]");
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("app_info").then(i => !i.offline)`, 30000, "online igen");
      await app.waitFor(`!document.querySelector("[data-testid=offline-banner]")`, 10000, "banderollen försvinner");

      // Synkdialogen (OfflineSync): en rad per ändring; borttaget i databasen kan inte kryssas i,
      // ändrat i databasen är markerat men valt.
      await app.waitForElement("[data-testid=offline-sync]", 15000);
      // Dialogen hämtar raderna asynkront: vänta tills alla tre ändringarna visas.
      await app.waitFor(`document.querySelectorAll("[data-testid=sync-row]").length >= 3`, 10000, "synkraderna visas");
      const rows = await app.eval(`[...document.querySelectorAll("[data-testid=sync-row]")].map(r => ({ status: r.dataset.status, text: r.textContent, checked: r.querySelector("input").checked, disabled: r.querySelector("input").disabled }))`);
      t.diagnostic(JSON.stringify(rows));
      const deleted = rows.filter((r) => r.status === "deleted");
      assert.ok(deleted.length >= 1 && deleted.every((r) => !r.checked && r.disabled), "borttaget i databasen: kan inte synkas");
      assert.ok(deleted.some((r) => r.text.includes("Tas-bort")), "raden visar objektet");
      const changed = rows.filter((r) => r.status === "changed");
      assert.ok(changed.some((r) => r.text.includes("Ändrad-offline") || r.text.includes("Offline-skal")) && changed.every((r) => r.checked), "ändrat i databasen: markerat men valt");
      assert.ok(rows.some((r) => r.status === "ok" && r.text.includes("Offline-mapp") && r.checked));
      // Under synken vägras andra ändringar (dialogen är modal).
      assert.match(await tryInvoke(app, "item_rename", { id: conn, name: "x" }), /synk/i);
      await app.click("[data-testid=sync-apply]");
      await app.waitFor(`!document.querySelector("[data-testid=offline-sync]")`, 20000, "synkdialogen stängs");
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${conn}' AND Text = N'Ändrad-offline'`, "namnet från offlinetiden");
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${newFolder}' AND Text = N'Offline-mapp'`, "mappen från offlinetiden");
      assert.equal(sqlcmd(spec, db, `SET NOCOUNT ON; SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${doomed}'`).trim(), "0", "det borttagna kommer inte tillbaka");
      assert.equal(pendingFiles().length, 0, "ändringsfilen tas bort efter synken");
      assert.equal((await app.invoke("rights_global")).readOnly, false);
      await app.invoke("item_rename", { id: conn, name: "Online-skal" });
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${conn}' AND Text = N'Online-skal'`, "det nya namnet");

      // 4. Globala behörigheter styr funktionerna när behörigheterna är aktiverade.
      const group = randomUUID();
      const sid = mySid();
      const permissions = Buffer.from(JSON.stringify({ ActivatePermissions: true, ShowRootItems: true })).toString("base64");
      sqlcmd(
        spec,
        db,
        `EXEC SecurityGroupSet '${group}', N'Remotish e2e', N'Helhetstest', N'';
         DECLARE @Id uniqueidentifier;
         EXEC SecurityGroupUsersAdd @Id OUTPUT, '${group}', N'${process.env.USERNAME}', N'${process.env.USERDOMAIN}', N'${sid}', 0;
         EXEC SecurityIdentsOfGroupSet '${conn}', '${group}', N'_Read_,_Edit_,';
         EXEC PropertiesUsageSet '${conn}', '${NIL}', '${BASE_SECURITY}', 0;
         EXEC PropertiesSet '${GLOBAL_SETTINGS}', '${NIL}', '${PERMISSIONS_BLOCK}', N'${permissions}';`,
      );
      await submitSql(app, spec, db);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("rights_global").then(r => r.active)`, 30000, "behörigheterna aktiva");
      let r = await app.invoke("rights_global");
      assert.deepEqual([r.multiEdit, r.portableVersion, r.offlineMode], [false, false, false], "inga globala tilldelningar ⇒ nekat");
      assert.match(await tryInvoke(app, "env_switch_offline", {}), /OfflineMode/);
      assert.match(await tryInvoke(app, "portable_create", { request: { destination: join(dataDir, "..", `${db}-usb`), copyProgram: false } }), /PortableVersion/);
      assert.match(await tryInvoke(app, "items_multi_edit", { ids: [conn, conn.replace(/.$/, (c) => (c === "0" ? "1" : "0"))], fields: { BaseDescription: "x" } }), /finns inte|AllowMultiEdit/);
      assert.equal(await tryInvoke(app, "items_multi_edit", { ids: [conn], fields: { BaseDescription: "ett objekt kräver inte AllowMultiEdit" } }), "ok");
      // Ge gruppen OfflineMode och AllowMultiEdit globalt (det globala objektet har id nil).
      sqlcmd(spec, db, `EXEC SecurityIdentsOfGroupSet '${NIL}', '${group}', N'OfflineMode,AllowMultiEdit,'; EXEC PropertiesUsageSet '${NIL}', '${NIL}', '${BASE_SECURITY}', 0;`);
      await submitSql(app, spec, db);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("rights_global").then(r => r.offlineMode)`, 30000, "OfflineMode beviljad");
      r = await app.invoke("rights_global");
      assert.deepEqual([r.multiEdit, r.portableVersion, r.offlineMode], [true, false, true]);
      // Växla till offline via menyn ("Switch to Offline Mode").
      await app.click("[data-testid=env-switch]");
      await app.click("text=Växla till offline");
      await app.waitForElement("[data-testid=offline-banner]", 10000);
      assert.equal((await app.invoke("app_info")).offline, true);
    });
  } finally {
    try {
      sqlcmd(spec, "master", `IF DB_ID('${db}') IS NOT NULL BEGIN ALTER DATABASE [${db}] SET ONLINE; ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]; END`);
    } catch (e) {
      t.diagnostic(`kunde inte ta bort ${db}: ${e.message}`);
    }
    await sleep(1500);
    rmSync(dataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  }
});

test("Personliga värden och arv: personligt värde går före det delade vid anslutning, och arv från mappen", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishPer_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const dataDir = mkdtempSync(join(tmpdir(), "remotish-e2e-personal-"));
  const PROTOCOL_SECTION = "5A3C1E2B-7F40-4D2B-9B61-52454D4F5410";
  try {
    await withApp(t, { dataDir }, async (app) => {
      await submitSql(app, spec, db);
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "databasen öppnad");
      const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      const folder = await app.invoke("item_create_folder", { parent: root.id, name: "Arv-mapp" });
      // Mappens standardvärden (som anslutningar som ärver använder).
      await app.invoke("item_save", {
        request: { kind: "folder", id: folder, name: "Arv-mapp", description: "", settings: { protocol: "LocalShell", host: "", shell_path: "cmd", logon_actions: [[">", "echo MAPP_%COMPUTERNAME:~0,0%VARDE"]] } },
      });
      const conn = await saveConnection(app, folder, "Personligt skal", {
        protocol: "LocalShell", host: "localhost", shell_path: "cmd", logon_actions: [[">", "echo DELAD_%COMPUTERNAME:~0,0%VARDE"]],
      });
      await waitTree(app, "Arv-mapp");
      await app.dblclick(row(folder));
      await waitTree(app, "Personligt skal");

      // Redigeraren: protokollinställningarna blir personliga för den inloggade.
      await app.contextmenu(row(conn));
      await app.click("text=Redigera…");
      await app.waitForElement(`${E}[data-testid=edit-usage]`, 10000);
      assert.match(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=usage-protocol-source]")}).textContent`), /Delade/);
      await app.click(`${E}[data-testid=usage-protocol-2]`);
      await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=usage-protocol-2]")}).getAttribute("aria-checked") === "true"`, 5000, "Personlig vald");
      // Inga personliga värden sparade: blockets standardvärden visas (`PropertiesGet` ger tomt).
      await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=logon-send-0]")}) === null`, 5000, "standardvärden (inga inloggningsåtgärder)");
      assert.match(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=usage-protocol-source]")}).textContent`), /standardvärden/);
      assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=edit-shell]")}).value`), "", "skalet har standardvärdet");
      await app.fill(`${E}[data-testid=edit-shell]`, "cmd");
      await app.click(`${E}[data-testid=logon-add]`);
      await app.waitForElement(`${E}[data-testid=logon-send-0]`, 5000);
      await app.fill(`${E}[data-testid=logon-expect-0]`, ">");
      await app.fill(`${E}[data-testid=logon-send-0]`, "echo PERSONLIG_%COMPUTERNAME:~0,0%VARDE");
      await app.click(`${E}[data-testid=edit-save]`);
      await app.waitFor(`/Dina personliga/.test(document.querySelector(${JSON.stringify(E + "[data-testid=usage-protocol-source]")})?.textContent ?? "")`, 15000, "källan visar personliga värden");

      // Databasen: personlig rad och personlig användning för den inloggade (UserId), det delade orört.
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.ItemProperties WHERE ItemId = '${conn}' AND UserId <> '${NIL}' AND Data LIKE N'%PERSONLIG%'`, "personliga blocket");
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.ItemPropertiesUsage WHERE ItemId = '${conn}' AND RolePropertyId = '${PROTOCOL_SECTION}' AND Usage = 2 AND UserId <> '${NIL}'`, "personliga användningen");
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.ItemProperties WHERE ItemId = '${conn}' AND UserId = '${NIL}' AND Data LIKE N'%DELAD%'`, "delade blocket");
      const users = sqlcmd(spec, db, `SET NOCOUNT ON; SELECT COUNT(*) FROM dbo.Users WHERE Sid = N'${mySid()}'`).trim();
      assert.equal(users, "1", "användaren registrerades med UserGetId");
      // En annan användare får bara det delade värdet (PropertiesGet med en annan @UserId).
      const other = sqlcmd(
        spec,
        db,
        `SET NOCOUNT ON; CREATE TABLE #p (ItemId uniqueidentifier, UserId uniqueidentifier, RolePropertyId uniqueidentifier, Data nvarchar(max));
         INSERT INTO #p EXEC PropertiesGet '${conn}', '${randomUUID()}', '${NIL}';
         SELECT CONCAT(SUM(CASE WHEN Data LIKE N'%DELAD%' THEN 1 ELSE 0 END), '|', SUM(CASE WHEN Data LIKE N'%PERSONLIG%' THEN 1 ELSE 0 END)) FROM #p;`,
      ).trim();
      assert.equal(other, "1|0", "en annan användare får bara det delade blocket");

      // Anslutningen använder det personliga värdet.
      await app.dblclick(row(conn));
      const s = await waitForSession(app, "s => s.connected && s.protocol === 'LocalShell'");
      await app.waitForTerm(s.id, "PERSONLIG_VARDE");
      assert.ok(!(await app.termText(s.id)).includes("DELAD_VARDE"), "det delade värdet används inte");
      await app.invoke("session_close", { id: s.id });

      // Arv: protokollinställningarna ärvs från mappen (skrivskyddade i redigeraren).
      const tabs = await app.eval(`[...document.querySelectorAll("[data-testid=tab]")].map(t => t.textContent)`);
      t.diagnostic(JSON.stringify(tabs));
      await app.contextmenu(row(conn));
      await app.click("text=Redigera…");
      await app.waitForElement(`${E}[data-testid=edit-usage]`, 10000);
      await app.click(`${E}[data-testid=usage-protocol-1]`);
      await app.waitFor(`document.querySelector(${JSON.stringify(E + "[data-testid=logon-send-0]")})?.value.includes("MAPP_")`, 10000, "mappens värde visas");
      assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=edit-protocol]")}).disabled`), true, "ärvda värden är skrivskyddade");
      assert.match(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=usage-protocol-source]")}).textContent`), /Arv-mapp/);
      await app.click(`${E}[data-testid=edit-save]`);
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.ItemPropertiesUsage WHERE ItemId = '${conn}' AND RolePropertyId = '${PROTOCOL_SECTION}' AND Usage = 1 AND UserId <> '${NIL}'`, "ärv-raden");
      const d = await app.invoke("item_get", { id: conn });
      const proto = d.usage.find((u) => u.section === "protocol");
      assert.equal(proto.inheritedFrom, folder);
      assert.equal(d.connection.logon_actions[0][1], "echo MAPP_%COMPUTERNAME:~0,0%VARDE");
      await app.dblclick(row(conn));
      const s2 = await waitForSession(app, "s => s.connected && s.protocol === 'LocalShell' && s.id !== " + s.id);
      await app.waitForTerm(s2.id, "MAPP_VARDE");
      await app.invoke("session_close", { id: s2.id });

      // Multi-Edit: "Set Usage for all users" (gemensam rad) gör inloggningen ärvd för alla.
      const out = await app.invoke("items_multi_edit", { ids: [conn], fields: {}, usage: { removeDefault: [], removePersonal: [], setUsage: [], useForAll: [["credentials", 1]] } });
      assert.equal(out.updated, 1);
      await waitRow(spec, db, `SELECT COUNT(*) FROM dbo.ItemPropertiesUsage WHERE ItemId = '${conn}' AND RolePropertyId = 'DE830943-8687-4C45-AADE-1FC83C5BEDB6' AND Usage = 1 AND UserId = '${NIL}'`, "gemensamma raden");
      // "Remove Personal Properties" för alla delar tar bort det personliga blocket.
      await app.invoke("items_multi_edit", { ids: [conn], fields: {}, usage: { removeDefault: [], removePersonal: ["credentials", "protocol", "apps"], setUsage: [], useForAll: [] } });
      await waitRow(spec, db, `SELECT CASE WHEN COUNT(*) = 0 THEN 1 ELSE 0 END FROM dbo.ItemProperties WHERE ItemId = '${conn}' AND UserId <> '${NIL}'`, "personliga blocket borta");
    });
  } finally {
    try {
      sqlcmd(spec, "master", `IF DB_ID('${db}') IS NOT NULL BEGIN ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]; END`);
    } catch (e) {
      t.diagnostic(`kunde inte ta bort ${db}: ${e.message}`);
    }
    await sleep(1500);
    rmSync(dataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  }
});

test("Rocket-databasens block: en SSH-anslutning som bara finns i databasens block ansluter med den personliga porten och den ärvda inloggningen", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const [sshHost, sshPort, sshUser, sshPassword] = ssh;
  const db = `RemotishNat_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const dataDir = mkdtempSync(join(tmpdir(), "remotish-e2e-native-"));
  // Blocken i Rocket-databasens format: base64(UTF-8(JSON)) med blockklassernas fältnamn.
  const block = (o) => Buffer.from(JSON.stringify(o), "utf8").toString("base64");
  const [folder, conn, cred, wrongCred] = [randomUUID(), randomUUID(), randomUUID(), randomUUID()];
  const B = {
    conn: "ECBEDED6-E62E-452C-84B7-697D5834D53D", cred: "5B5AA970-E8EA-4162-BECE-6A366E150C92",
    assign: "DE830943-8687-4C45-AADE-1FC83C5BEDB6", ssh: "1B44BCDD-AB0B-4CA2-BE24-937729BB1842",
  };
  try {
    // Den inloggade användaren i Users (som klienten registrerar vid inloggning).
    const me = sqlcmd(spec, db, `SET NOCOUNT ON; EXEC UserGetId N'${process.env.USERNAME ?? "user"}', N'${process.env.USERDOMAIN ?? ""}', 0, N'${mySid()}', N''`)
      .trim().split(/\s+/)[0];
    assert.match(me, /^[0-9A-Fa-f-]{36}$/, `UserGetId: ${me}`);
    sqlcmd(spec, db, `SET NOCOUNT ON;
      EXEC BaseItemSet '${folder}', 'A49EC8A7-829D-4F7B-93CC-45212E2C2A0C', '${NIL}', N'Rocket-mapp', '09EDDA48-3DD6-42D6-861C-9D34ED72497D', N'', NULL, NULL, 0;
      EXEC BaseItemSet '${conn}', '${folder}', '${NIL}', N'Rocket-ssh', '6571EF77-59AE-4D4F-ABA4-C76082BF2508', N'', NULL, NULL, 0;
      EXEC BaseItemSet '${cred}', '16C28A47-16AD-42B9-85BA-9DE886E1A1C9', '${NIL}', N'Rocket-uppgift', '72F55479-7311-4DA2-8505-4242E4CB4F1B', N'', NULL, NULL, 0;
      EXEC BaseItemSet '${wrongCred}', '16C28A47-16AD-42B9-85BA-9DE886E1A1C9', '${NIL}', N'Fel uppgift', '72F55479-7311-4DA2-8505-4242E4CB4F1B', N'', NULL, NULL, 0;
      EXEC PropertiesSet '${cred}', '${NIL}', '${B.cred}', N'${block({ Username: sshUser, Domain: "", Password: "gC/otU2X8RuPimmV", AlwaysPromptForPassword: false, CryptoVersion: 2, KeyScope: 1, KeyVersion: 1 })}';
      EXEC PropertiesSet '${wrongCred}', '${NIL}', '${B.cred}', N'${block({ Username: "fel-anvandare", Password: "" })}';
      EXEC PropertiesSet '${folder}', '${NIL}', '${B.assign}', N'${block({ UseMainCredentials: true, CredentialsId: cred, SSO: false })}';
      EXEC PropertiesSet '${conn}', '${NIL}', '${B.conn}', N'${block({ Destination: sshHost, Protocol: 3, IpAddress: "", AdditionalIp: [], Url: "", PreStartAppId: NIL, PostStartAppId: NIL, Tags: "" })}';
      EXEC PropertiesSet '${conn}', '${NIL}', '${B.ssh}', N'${block({ Port: "1", Compression: false, PuTTYSession: "Default Settings", Logfile: "", RemoteCommand: "", PseudoTerminal: false, LogMode: 0 })}';
      EXEC PropertiesSet '${conn}', '${me}', '${B.ssh}', N'${block({ Port: sshPort, Compression: true, PuTTYSession: "Default Settings", Logfile: "", RemoteCommand: "echo ROCKET_$((40+2))", PseudoTerminal: false, LogMode: 0 })}';
      EXEC PropertiesUsageSet '${conn}', '${me}', '${B.ssh}', 2;
      EXEC PropertiesSet '${conn}', '${NIL}', '${B.assign}', N'${block({ UseMainCredentials: true, CredentialsId: wrongCred, SSO: false })}';
      EXEC PropertiesUsageSet '${conn}', '${NIL}', '${B.assign}', 1;`);

    await withApp(t, { dataDir }, async (app) => {
      await submitSql(app, spec, db);
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "databasen öppnad");
      await waitTree(app, "Rocket-mapp");
      await app.dblclick(row(folder));
      await waitTree(app, "Rocket-ssh");

      // Redigeraren visar databasens värden och varifrån de kommer.
      const d = await app.invoke("item_get", { id: conn });
      assert.equal(d.connection.host, sshHost);
      assert.equal(d.connection.port, Number(sshPort), "den personliga SSH-porten");
      assert.equal(d.connection.credential_id, cred, "inloggningskopplingen ärvs från mappen");
      const c = d.usage.find((u) => u.section === "credentials");
      assert.equal(c.inheritedFrom, folder);
      assert.ok(d.usage.find((u) => u.section === "protocol").personal, "protokollinställningarna är personliga");

      // Anslutning: lösenordet i databasen är krypterat och läses inte – Remotish frågar med databasens användarnamn.
      await app.dblclick(row(conn));
      await app.waitForElement("[data-testid=password-input]", 30000);
      assert.equal(await app.eval(`document.querySelector("[data-testid=password-user]").value`), sshUser, "användarnamnet ur CredentialProperties");
      await app.fill("[data-testid=password-input]", sshPassword);
      await app.click("[data-testid=password-ok]");
      // Fjärrkommandot körs i stället för skalet, så sessionen kan redan vara klar (stängd) när den syns.
      const s = await waitForSession(app, "s => s.protocol === 'Ssh' && (s.connected || s.closed)", 30000);
      // Det personliga RemoteCommand körs i stället för skalet (exec, som PuTTY -m), med komprimering.
      await app.waitForTerm(s.id, "ROCKET_42");
      await app.invoke("session_close", { id: s.id });
      assert.equal(d.connection.ssh.remote_command, "echo ROCKET_$((40+2))");
      assert.equal(d.connection.ssh.compression, true, "komprimering ur blocket");
      assert.equal(d.connection.ssh.putty_session, "Default Settings");

      // Remotish sparar ändringen även i databasens eget SSH-block, på användarens personliga rad (okända fält
      // och porten kvar); den delade raden är orörd.
      const edited = structuredClone(d.connection);
      edited.ssh.remote_command = "echo ANDRAD";
      const saved = await tryInvoke(app, "item_save", { request: { kind: "connection", id: conn, parent: null, name: "Rocket-ssh", description: "", externalId: null, settings: edited, usage: [] } });
      assert.equal(saved, "ok");
      const has = (user, pattern) =>
        sqlcmd(spec, db, `SET NOCOUNT ON; SET QUOTED_IDENTIFIER ON; SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '${conn}' AND UserId = '${user}' AND RolePropertyId = '${B.ssh}'
          AND CAST(CAST('' AS XML).value('xs:base64Binary(sql:column("Data"))', 'varbinary(max)') AS varchar(max)) LIKE '${pattern}'`).trim();
      assert.equal(has(me, '%"RemoteCommand":"echo ANDRAD"%'), "1", "personliga raden har det nya kommandot");
      assert.equal(has(me, `%"Port":"${sshPort}"%`), "1", "porten är kvar");
      assert.equal(has(NIL, '%"RemoteCommand":""%'), "1", "delade raden är orörd");
    });
  } finally {
    try {
      sqlcmd(spec, "master", `IF DB_ID('${db}') IS NOT NULL BEGIN ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]; END`);
    } catch (e) {
      t.diagnostic(`kunde inte ta bort ${db}: ${e.message}`);
    }
    await sleep(1500);
    rmSync(dataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  }
});

test("Trädets anslutningsåtgärder: Wake-on-LAN, anslut till IP-adress och med port, kopiera mål/IP/användare", async (t) => {
  // Lokal UDP-lyssnare tar emot det magiska paketet (metoden Subnät: målets adress och WOLPort).
  const udp = dgram.createSocket("udp4");
  const packets = [];
  udp.on("message", (m) => packets.push(m));
  await new Promise((r) => udp.bind(0, "127.0.0.1", r));
  // Lokal TCP-server som "Anslut till IP-adress" + "Anslut med port" når (Raw-protokollet).
  const accepted = [];
  const tcp = net.createServer((s) => {
    accepted.push(s.localPort);
    s.end("hej\r\n");
  });
  await new Promise((r) => tcp.listen(0, "127.0.0.1", r));
  const tcpPort = tcp.address().port;
  try {
    await withApp(t, async (app) => {
      const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      await app.invoke("settings_set_wake_on_lan", { settings: { method: "Subnet", port: udp.address().port } });
      assert.deepEqual(await app.invoke("settings_wake_on_lan"), { method: "Subnet", port: udp.address().port, fromEnvironment: false });
      const wolId = await saveConnection(app, root.id, "wol-srv", {
        protocol: "Raw",
        host: "127.0.0.1",
        port: 2222,
        ip_address: "127.0.0.1",
        mac_address: "de-ad-be-ef-00-01",
        username: "kalle",
        domain: "CORP",
        custom1: "rack 4",
      });
      const noMac = await saveConnection(app, root.id, "utan-mac", { protocol: "Raw", host: "namn.invalid", ip_address: "127.0.0.1" });
      await waitTree(app, "wol-srv");
      const d = await app.invoke("item_get", { id: wolId });
      assert.deepEqual([d.connection.ip_address, d.connection.mac_address, d.connection.custom1], ["127.0.0.1", "de-ad-be-ef-00-01", "rack 4"], "fälten sparas");

      // Wake-on-LAN från trädets meny.
      await app.contextmenu(row(wolId));
      await app.click("[data-testid=menu-administration]");
      await app.click("text=Wake-on-LAN");
      const deadline = Date.now() + 10000;
      while (!packets.length && Date.now() < deadline) await sleep(100);
      assert.equal(packets.length, 1, "det magiska paketet kom fram");
      const p = packets[0];
      assert.equal(p.length, 102);
      assert.ok(p.subarray(0, 6).every((b) => b === 0xff));
      for (let i = 0; i < 16; i++) assert.deepEqual([...p.subarray(6 + i * 6, 12 + i * 6)], [0xde, 0xad, 0xbe, 0xef, 0x00, 0x01]);
      // Utan MAC-adress: felet `WakeOnLanMACAddressNotValid`, inget paket.
      const r = await app.invoke("items_wake_on_lan", { ids: [noMac, wolId] });
      assert.deepEqual(r.sent, ["wol-srv"]);
      assert.equal(r.errors.length, 1);
      assert.match(r.errors[0], /utan-mac.*MAC-adressen/);

      // Anslut till IP-adressen (målet går inte att slå upp) med en annan port via frågan i menyn.
      await app.contextmenu(row(noMac));
      await app.click("[data-testid=menu-connect-options]");
      await app.click("text=Anslut med port…");
      await app.waitForElement("[data-testid=prompt-input]");
      await app.fill("[data-testid=prompt-input]", String(tcpPort));
      await app.click("[data-testid=prompt-ok]");
      // Porten gäller målet; för IP-adressen används kommandot (menyvalet utan fråga).
      await app.invoke("connect_with_options", { id: noMac, useIp: true, port: tcpPort });
      const until = Date.now() + 15000;
      while (!accepted.length && Date.now() < until) await sleep(100);
      assert.ok(accepted.includes(tcpPort), "anslutningen nådde IP-adressen på den angivna porten");

      // Kopiera mål, IP-adress och användarnamn (Windows urklipp sparas och återställs).
      await withLocalClipboard(t, async () => {
        // Standardlayouten (ContextMenuSettings.ShowCopyDetailsFor): "Kopiera innehåll från" → IP-adress.
        await app.contextmenu(row(wolId));
        await app.click("[data-testid=menu-copy-content]");
        await app.click("[data-testid=menu-copy-ip]");
        await app.waitFor(`[...document.querySelectorAll("[data-testid=toast]")].some(e => e.textContent.includes("Kopierade 127.0.0.1"))`, 5000, "kopierat");
        assert.equal(await localClipboard.waitFor("127.0.0.1"), "127.0.0.1");
        assert.equal(await app.invoke("item_copy_field", { id: wolId, field: "destination" }), "127.0.0.1:2222");
        assert.equal(await localClipboard.waitFor("127.0.0.1:2222"), "127.0.0.1:2222");
        assert.equal(await app.invoke("item_copy_field", { id: wolId, field: "username" }), "CORP\\kalle");
        assert.match(await tryInvoke(app, "item_copy_field", { id: noMac, field: "username" }), /FEL: .*inget användarnamn/);
      });
    });
  } finally {
    udp.close();
    tcp.close();
  }
});
