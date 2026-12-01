// Behörigheter i det nya gränssnittet, mot en Rocket-databas med Rocket-databasens riktiga schema och
// procedurer på test-SQL Servern: aktiverade behörigheter (PermissionsSettings-blocket på det globala
// inställningsobjektet), en säkerhetsgrupp med den inloggade Windows-användarens SID och begränsade
// behörigheter på mappar samt den globala behörigheten QuickConnect.
//
//   REMOTISH_TEST_MSSQL="värd,port,användare,lösenord"   SQL Server i Docker (container remotish-mssql)
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { withApp, waitForSession, needServer, sleep, sqlcmd, createRocketDb } from "./harness.mjs";

const E = "[data-testid=pane]:not(.hidden) ";
const NIL = "00000000-0000-0000-0000-000000000000";
const GLOBAL_SETTINGS = "1BF121C1-EFC4-4851-9407-D652D3B7C5BF";
const PERMISSIONS_BLOCK = "2924F6D4-8AB0-4EA4-8FE7-1BB078EC86B7";
const BASE_SECURITY = "AC6BCB25-281B-4304-AF85-0583CF7F689C";
const ROOT_CONNECTIONS = "A49EC8A7-829D-4F7B-93CC-45212E2C2A0C";

const treeTexts = `[...document.querySelectorAll("[data-testid=tree-item] .text")].map(e => e.textContent.trim())`;
const waitTree = (app, text) => app.waitFor(`${treeTexts}.includes(${JSON.stringify(text)})`, 15000, `trädet visar ${text}`);

/** Den inloggade Windows-användarens SID (`whoami /user`). */
function mySid() {
  // Windows egen whoami: Git Bash kan lägga MSYS whoami först i PATH.
  const whoami = join(process.env.SystemRoot ?? "C:\\Windows", "System32", "whoami.exe");
  const line = execFileSync(whoami, ["/user", "/fo", "csv", "/nh"]).toString().trim();
  return line.split(",").pop().replaceAll('"', "");
}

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

/** Anropar ett kommando och returnerar "ok" eller felmeddelandet. */
const tryInvoke = (app, cmd, args) =>
  app.eval(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)}).then(() => "ok", (e) => "FEL: " + e)`);

/** Öppnar (eller öppnar om) Rocket-databasen via miljödialogen. */
async function openSql(app, spec, db) {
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
  await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "Rocket-databasen öppnad");
}

/** Väntar tills en rad finns i tabellen Items (Remotish sparar asynkront). */
async function waitRow(spec, db, id) {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    if (sqlcmd(spec, db, `SET NOCOUNT ON; SELECT COUNT(*) FROM dbo.Items WHERE ItemId = '${id}'`).trim().startsWith("1")) return;
    await sleep(300);
  }
  throw new Error(`raden ${id} sparades inte i Items`);
}

/** Läser om miljön (rättigheterna läses när miljön öppnas) och väntar på trädet. */
async function reopen(app, spec, db) {
  await app.click("[data-testid=env-switch]");
  await app.click("text=Standardmiljö (lokal)");
  await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent === "Lokal"`, 10000);
  await openSql(app, spec, db);
}

/** Är menyraden med texten avstängd i den öppna snabbmenyn? */
const menuDisabled = (app, label) =>
  app.eval(`[...document.querySelectorAll("[role=menuitem]")].find(b => b.textContent.includes(${JSON.stringify(label)}))?.disabled ?? null`);

test("behörigheter i Rocket-databas: dold mapp, skrivskyddad anslutning och global snabbanslutning", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishSec_${Date.now().toString(36)}`;
  const schema = createRocketDb(spec, db);
  t.diagnostic(`databas ${db} med ${schema}`);
  const sid = mySid();
  assert.match(sid, /^S-1-5-/, "whoami gav en SID");
  t.diagnostic(`Windows-användarens SID ${sid}`);
  try {
    await withApp(t, async (app) => {
      // 1. Bygg trädet med behörigheterna avstängda (standard: alla får allt).
      await openSql(app, spec, db);
      const before = await app.invoke("rights_global");
      assert.equal(before.active, false);
      assert.equal(before.quickConnect, true);
      const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      assert.equal(root.id.toUpperCase(), ROOT_CONNECTIONS);
      const hidden = await app.invoke("item_create_folder", { parent: root.id, name: "Dold" });
      const readable = await app.invoke("item_create_folder", { parent: root.id, name: "Läsbar" });
      const open = await app.invoke("item_create_folder", { parent: root.id, name: "Öppen" });
      await waitTree(app, "Läsbar");
      await app.click(`[data-testid=tree-item][data-id="${readable}"]`);
      await app.click("[data-testid=new-connection]");
      await app.waitForElement(`${E}[data-testid=edit-name]`);
      await app.fill(`${E}[data-testid=edit-name]`, "Läsanslutning");
      await app.click(`${E}[data-testid=proto-LocalShell]`);
      await app.click(`${E}[data-testid=edit-save]`);
      await waitTree(app, "Läsanslutning");
      const conn = await findNode(app, "Läsanslutning");
      assert.equal(conn.parentId, readable);
      assert.ok(Object.values(conn.rights).every(Boolean), `allt tillåtet när behörigheterna är av: ${JSON.stringify(conn.rights)}`);
      for (const id of [hidden, readable, open, conn.id]) await waitRow(spec, db, id);

      // 2. Aktivera behörigheter och ge en grupp med Windows-användarens SID begränsade rättigheter,
      // allt med databasens egna procedurer.
      const group = randomUUID();
      const permissions = Buffer.from(JSON.stringify({ ActivatePermissions: true, ShowRootItems: true })).toString("base64");
      sqlcmd(
        spec,
        db,
        `EXEC SecurityGroupSet '${group}', N'Remotish e2e', N'Helhetstest', N'';
         DECLARE @Id uniqueidentifier;
         EXEC SecurityGroupUsersAdd @Id OUTPUT, '${group}', N'${process.env.USERNAME}', N'${process.env.USERDOMAIN}', N'${sid}', 0;
         EXEC SecurityIdentsOfGroupSet '${readable}', '${group}', N'_Read_,';
         EXEC PropertiesUsageSet '${readable}', '${NIL}', '${BASE_SECURITY}', 0;
         EXEC SecurityIdentsOfGroupSet '${open}', '${group}', N'_Read_,_Edit_,_Delete_,_CreateSubItems_,';
         EXEC PropertiesUsageSet '${open}', '${NIL}', '${BASE_SECURITY}', 0;
         EXEC PropertiesSet '${GLOBAL_SETTINGS}', '${NIL}', '${PERMISSIONS_BLOCK}', N'${permissions}';`,
      );
      await reopen(app, spec, db);
      await waitTree(app, "Läsbar");
      // Mapparna är hopfällda efter miljöbytet: fäll ut Läsbar.
      await app.dblclick(`[data-testid=tree-item][data-id="${readable}"]`);
      await waitTree(app, "Läsanslutning");

      // Den dolda mappen syns inte (ingen _Read_), de andra gör det.
      const texts = await app.eval(treeTexts);
      assert.ok(!texts.includes("Dold"), `Dold ska vara dold: ${texts}`);
      assert.ok(texts.includes("Läsbar") && texts.includes("Öppen"), `${texts}`);
      const g = await app.invoke("rights_global");
      assert.equal(g.active, true);
      assert.equal(g.admin, false);
      assert.equal(g.quickConnect, false, "ingen global QuickConnect");
      assert.ok(g.user.includes(sid), g.user);

      // Skrivskyddad anslutning: rättigheterna i trädet.
      const ro = await findNode(app, "Läsanslutning");
      assert.deepEqual(ro.rights, {
        read: true, edit: false, delete: false, create: false, createPrivate: false, dropTarget: false,
        properties: false, settings: false, credentials: false, editPersonal: false, personalCredentials: false, setUseForAll: false, makePublic: false, revealPassword: false, copyPassword: false,
        // Snabbmenyns behörigheter (ConnectAs, ConnectWithOptions, ConnectWithProtocols, AdministrationMenu, RebootAll).
        connectAs: false, connectWithOptions: false, connectWithProtocols: false, administration: false, rebootAll: false,
        // ConnectWithMultipleOptions, ConnectExtApp och SyncRun.
        connectMultipleOptions: false, connectExtApp: false, syncRun: false,
      });
      const openNode = await findNode(app, "Öppen");
      assert.equal(openNode.rights.edit && openNode.rights.delete && openNode.rights.create, true);

      // Gränssnittet: Byt namn och Ta bort är avstängda, Anslut är tillgängligt.
      await app.contextmenu(`[data-testid=tree-item][data-id="${ro.id}"]`);
      await app.waitForElement("[role=menuitem]");
      assert.equal(await menuDisabled(app, "Byt namn"), true, "Byt namn avstängt");
      assert.equal(await menuDisabled(app, "Ta bort"), true, "Ta bort avstängt");
      assert.equal(await menuDisabled(app, "Klipp ut"), true, "Klipp ut avstängt");
      assert.equal(await menuDisabled(app, "Anslut"), false, "Anslut tillgängligt");
      assert.equal(await menuDisabled(app, "Anslut som"), true, "Anslut som kräver ConnectAs");
      assert.equal(await menuDisabled(app, "Anslut med alternativ"), true, "kräver ConnectWithOptions");
      await app.key("Escape");
      assert.match(await tryInvoke(app, "connect_as", { id: ro.id, connectAs: { kind: "none" } }), /Behörighet saknas.*ConnectAs/);
      assert.match((await app.invoke("items_admin", { ids: [ro.id], op: "reboot", title: null, message: null })).errors.join(), /AdministrationMenu/);
      // Ny mapp/anslutning i den skrivskyddade mappen är avstängt, i den öppna tillgängligt.
      await app.click(`[data-testid=tree-item][data-id="${readable}"]`);
      await app.waitFor(`document.querySelector("[data-testid=new-folder]").disabled && document.querySelector("[data-testid=new-connection]").disabled`, 5000, "knapparna avstängda i Läsbar");
      await app.click(`[data-testid=tree-item][data-id="${open}"]`);
      await app.waitFor(`!document.querySelector("[data-testid=new-folder]").disabled`, 5000, "Ny mapp tillgänglig i Öppen");

      // Backenden vägrar oavsett gränssnittet.
      const rename = await tryInvoke(app, "item_rename", { id: ro.id, name: "Nytt namn" });
      assert.match(rename, /^FEL: Behörighet saknas: du får inte byta namn på ”Läsanslutning” \(kräver behörigheten _Edit_\)/);
      assert.match(await tryInvoke(app, "item_delete", { id: ro.id }), /Behörighet saknas.*_Delete_/);
      assert.match(await tryInvoke(app, "item_create_folder", { parent: readable, name: "X" }), /Behörighet saknas.*_CreateSubItems_/);
      assert.match(await tryInvoke(app, "item_move_to", { id: ro.id, parent: open }), /Behörighet saknas.*_Edit_/);
      assert.match(await tryInvoke(app, "connect", { id: hidden, protocol: null }), /Behörighet saknas.*_Read_/, "dold mapp/objekt");
      assert.equal(await tryInvoke(app, "item_create_folder", { parent: open, name: "Tillåten" }), "ok");
      assert.equal((await findNode(app, "Tillåten"))?.parentId, open, "mappen skapades i Öppen");
      const rows = sqlcmd(spec, db, `SET NOCOUNT ON; SELECT Text FROM dbo.Items WHERE ItemId = '${ro.id}'`);
      assert.ok(rows.includes("Läsanslutning"), `namnet oförändrat i databasen: ${rows}`);

      // Anslutning kräver bara att objektet syns: den skrivskyddade anslutningen går att ansluta.
      await app.dblclick(`[data-testid=tree-item][data-id="${ro.id}"]`);
      await waitForSession(app);

      // Snabbanslutning utan global QuickConnect: avstängd i gränssnittet och vägrad i backenden.
      await app.click("[data-testid=tab][data-view=home]");
      await app.waitFor(`document.querySelector("[data-testid=home-quick]")?.disabled === true`, 5000, "snabbanslutning avstängd");
      assert.ok(await app.eval(`!!document.querySelector("[data-testid=quick-denied]")`));
      assert.match(await tryInvoke(app, "quick_connect", { text: "cmd" }), /Behörighet saknas: du får inte använda snabbanslutning \(kräver behörigheten QuickConnect\)/);

      // 3. Ge gruppen QuickConnect på det globala säkerhetsobjektet (ItemId = Guid.Empty).
      sqlcmd(spec, db, `EXEC SecurityIdentsOfGroupSet '${NIL}', '${group}', N'QuickConnect,';`);
      await reopen(app, spec, db);
      assert.equal((await app.invoke("rights_global")).quickConnect, true);
      await app.waitFor(`document.querySelector("[data-testid=home-quick]")?.disabled === false`, 10000, "snabbanslutning tillgänglig");
      await app.fill("[data-testid=home-quick]", "cmd");
      await app.click("[data-testid=home-quick-go]");
      await waitForSession(app, "s => s.connected && s.title === 'cmd'");

      // Tillbaka till den lokala miljön: allt tillåtet som förut.
      await app.click("[data-testid=env-switch]");
      await app.click("text=Standardmiljö (lokal)");
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent === "Lokal"`, 10000);
      const local = await app.invoke("rights_global");
      assert.equal(local.active, false);
      assert.ok(Object.values(local.idents).every(Boolean));
    });
  } finally {
    try {
      sqlcmd(spec, "master", `ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]`);
    } catch {
      // lämnas kvar
    }
  }
});

/** Alla sessioner just nu. */
const sessionsNow = (app) => app.invoke("sessions_list");

test("behörigheter i Rocket-databas: privata objekt, fältnivå, lösenord, loggar, miljöhanterare och inspelning", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const vnc = process.env.REMOTISH_TEST_VNC ? process.env.REMOTISH_TEST_VNC.split(",") : null;
  const db = `RemotishPriv_${Date.now().toString(36)}`;
  t.diagnostic(`databas ${db} med ${createRocketDb(spec, db)}`);
  const sid = mySid();
  const ROOT_CREDENTIALS = "16C28A47-16AD-42B9-85BA-9DE886E1A1C9";
  try {
    await withApp(t, async (app) => {
      // 1. Bygg miljön med behörigheterna avstängda.
      await openSql(app, spec, db);
      const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
      const credRoot = (await app.invoke("tree_get")).find((n) => n.kind === "folder-credentials");
      assert.equal(credRoot.id.toUpperCase(), ROOT_CREDENTIALS);
      const privFolder = await app.invoke("item_create_folder", { parent: root.id, name: "Privatmapp" });
      const fieldFolder = await app.invoke("item_create_folder", { parent: root.id, name: "Fältmapp" });
      const fieldConn = await app.invoke("item_save", {
        request: { kind: "connection", id: null, parent: fieldFolder, name: "Fältanslutning", description: "", externalId: null, settings: { protocol: "Ssh", host: "srv01", username: "gammal" } },
      });
      const cred = await app.invoke("item_save", {
        request: { kind: "credential", id: null, parent: credRoot.id, name: "Delad uppgift", description: "", username: "adm", domain: null, alwaysPrompt: false, password: "Hemligt1", clearPassword: false },
      });
      for (const id of [privFolder, fieldFolder, fieldConn, cred]) await waitRow(spec, db, id);
      // Utan behörigheter (i en Rocket-databas) går privat att välja men är inte förvalt.
      const opts = await app.invoke("item_new_options", { parent: privFolder, kind: "connection" });
      assert.deepEqual(opts, { privateAvailable: true, restricted: false, rights: { allowed: true, privateDefault: false, privateChoosable: true, credentials: true } });

      // En annan användares privata objekt i Privatmapp (BaseItemSet med hans UserId), poster
      // i Logs (historik 2, ändringslogg 1) och behörigheterna.
      const other = randomUUID();
      const othersItem = randomUUID();
      const group = randomUUID();
      const permissions = Buffer.from(JSON.stringify({ ActivatePermissions: true, ShowRootItems: true })).toString("base64");
      sqlcmd(
        spec,
        db,
        `EXEC BaseItemSet '${othersItem}', '${privFolder}', '${other}', N'Annans privata', '6571EF77-59AE-4D4F-ABA4-C76082BF2508', N'', NULL, NULL, 1;
         EXEC LogsAdd '${NIL}', 2, N'kalle', N'Historikserver', N'PC-E2E', '${fieldConn}', N'Ansluten från e2e';
         EXEC LogsAdd '${NIL}', 1, N'kalle', N'Ändrat objekt', N'PC-E2E', '${fieldConn}', N'Ändring från e2e';
         EXEC SecurityGroupSet '${group}', N'Remotish privat', N'Helhetstest', N'';
         DECLARE @Id uniqueidentifier;
         EXEC SecurityGroupUsersAdd @Id OUTPUT, '${group}', N'${process.env.USERNAME}', N'${process.env.USERDOMAIN}', N'${sid}', 0;
         EXEC SecurityIdentsOfGroupSet '${privFolder}', '${group}', N'_Read_,_Private_,';
         EXEC PropertiesUsageSet '${privFolder}', '${NIL}', '${BASE_SECURITY}', 0;
         EXEC SecurityIdentsOfGroupSet '${fieldFolder}', '${group}', N'_Read_,_Edit_,_CreateSubItems_,';
         EXEC PropertiesUsageSet '${fieldFolder}', '${NIL}', '${BASE_SECURITY}', 0;
         EXEC SecurityIdentsOfGroupSet '${ROOT_CREDENTIALS}', '${group}', N'_Read_,_Edit_,';
         EXEC PropertiesUsageSet '${ROOT_CREDENTIALS}', '${NIL}', '${BASE_SECURITY}', 0;
         EXEC SecurityIdentsOfGroupSet '${NIL}', '${group}', N'QuickConnect,ConnectionHistoryRead,';
         EXEC PropertiesSet '${GLOBAL_SETTINGS}', '${NIL}', '${PERMISSIONS_BLOCK}', N'${permissions}';`,
      );
      await reopen(app, spec, db);
      await waitTree(app, "Privatmapp");
      const g = await app.invoke("rights_global");
      assert.equal(g.active, true);
      assert.deepEqual([g.privateItems, g.logs, g.recordVideos, g.environmentManager], [true, true, false, false]);

      // 2. Privata objekt: bara _Private_ i Privatmapp ⇒ nya objekt blir tvingat privata.
      await app.dblclick(`[data-testid=tree-item][data-id="${privFolder}"]`);
      await sleep(300);
      assert.ok(!(await app.eval(treeTexts)).includes("Annans privata"), "annans privata objekt syns aldrig");
      assert.match(await tryInvoke(app, "connect", { id: othersItem, protocol: null }), /Behörighet saknas.*_Read_/);
      const pf = await findNode(app, "Privatmapp");
      assert.deepEqual([pf.rights.create, pf.rights.createPrivate], [false, true]);
      const forced = await app.invoke("item_new_options", { parent: privFolder, kind: "connection" });
      assert.deepEqual(forced.rights, { allowed: true, privateDefault: true, privateChoosable: false, credentials: false });
      await app.click(`[data-testid=tree-item][data-id="${privFolder}"]`);
      await app.waitFor(`!document.querySelector("[data-testid=new-connection]").disabled`, 5000, "Ny anslutning tillgänglig med bara _Private_");
      await app.click("[data-testid=new-connection]");
      await app.waitForElement(`${E}[data-testid=edit-private]`);
      const box = JSON.stringify(E + "[data-testid=edit-private]");
      assert.deepEqual(await app.eval(`(() => { const c = document.querySelector(${box}); return [c.checked, c.disabled]; })()`), [true, true], "Privat förvalt och låst");
      assert.ok(await app.eval(`!!document.querySelector(${JSON.stringify(E + "[data-testid=edit-private-forced]")})`));
      await app.fill(`${E}[data-testid=edit-name]`, "Min privata");
      await app.click(`${E}[data-testid=proto-LocalShell]`);
      await app.click(`${E}[data-testid=edit-save]`);
      await waitTree(app, "Min privata");
      const mine = await findNode(app, "Min privata");
      assert.equal(mine.private, true);
      assert.ok(await app.eval(`!!document.querySelector('[data-testid=tree-item][data-id="${mine.id}"] [data-testid=tree-private]')`), "låsikon i trädet");
      await waitRow(spec, db, mine.id);
      // Databasens format: Items.UserId = användarens rad i Users (skapad med UserGetId), Private = 1.
      const row = sqlcmd(spec, db, `SET NOCOUNT ON; SELECT CONCAT(i.Private, '|', u.Sid, '|', u.Type) FROM dbo.Items i JOIN dbo.Users u ON u.UserId = i.UserId WHERE i.ItemId = '${mine.id}'`).trim();
      assert.equal(row.toUpperCase(), `1|${sid}|0`.toUpperCase(), row);
      const rocketSees = (userSql) => sqlcmd(spec, db, `SET NOCOUNT ON; DECLARE @u uniqueidentifier = (${userSql}); EXEC BaseItemGetAll @u`).toLowerCase().includes(mine.id.toLowerCase());
      assert.ok(rocketSees(`SELECT TOP 1 UserId FROM dbo.Users WHERE Sid = N'${sid}'`), "BaseItemGetAll ger ägaren objektet");
      assert.ok(!rocketSees(`SELECT CAST('${other}' AS uniqueidentifier)`), "men inte andra");
      // Delat objekt i Privatmapp vägras (kräver _CreateSubItems_), privat mapp går.
      assert.match(await tryInvoke(app, "item_create_folder", { parent: privFolder, name: "Delad", private: false }), /bara skapa privata objekt.*_CreateSubItems_/);
      assert.equal(await tryInvoke(app, "item_create_folder", { parent: privFolder, name: "Privat undermapp", private: null }), "ok");
      assert.equal((await findNode(app, "Privat undermapp"))?.private, true);
      // Gruppen har _Private_: objektet får tas bort och namnet ändras; "Gör delat" kräver AllowPrivateToPublic.
      assert.deepEqual([mine.rights.delete, mine.rights.properties, mine.rights.makePublic], [true, true, false]);
      assert.match(await tryInvoke(app, "item_make_public", { id: mine.id }), /AllowPrivateToPublic/);
      await app.waitForElement(`${E}[data-testid=edit-make-public]`);
      assert.equal(await app.eval(`document.querySelector(${JSON.stringify(E + "[data-testid=edit-make-public]")}).disabled`), true);

      // 3. Fältnivå: _Edit_ utan ChangeOfCreds/ChangeOfDefaultCreds ⇒ inloggningsfälten låsta.
      await app.dblclick(`[data-testid=tree-item][data-id="${fieldFolder}"]`);
      await waitTree(app, "Fältanslutning");
      await app.contextmenu(`[data-testid=tree-item][data-id="${fieldConn}"]`);
      await app.click("text=Redigera…");
      await app.waitForElement(`${E}[data-testid=edit-creds-denied]`);
      const disabledOf = (keys) => app.eval(`${JSON.stringify(keys)}.map((k) => document.querySelector(${JSON.stringify(E)} + "[data-testid=" + k + "]").disabled)`);
      assert.deepEqual(await disabledOf(["edit-username", "edit-credential", "edit-host"]), [true, true, false], "användare och inloggningsuppgift låsta, värd öppen");
      const d = await app.invoke("item_get", { id: fieldConn });
      assert.equal(d.rights.credentials, false);
      const save = (settings) =>
        tryInvoke(app, "item_save", { request: { kind: "connection", id: fieldConn, parent: d.parentId, name: d.name, description: d.description, externalId: d.externalId || null, settings } });
      assert.match(await save({ ...d.connection, username: "ny" }), /Behörighet saknas.*inloggningsuppgifterna.*ChangeOfCreds och ChangeOfDefaultCreds/);
      assert.equal(await save({ ...d.connection, host: "srv02" }), "ok", "övriga fält kräver bara _Edit_");

      // 4. Lösenord i en delad inloggningsuppgift: visa kräver ShowHidePublicPwd, kopiera
      // AllowParsingPublicPwd + AllowCopyPublicPwd.
      const c = await app.invoke("item_get", { id: cred });
      assert.deepEqual([c.private, c.rights.revealPassword, c.rights.copyPassword], [false, false, false]);
      assert.match(await tryInvoke(app, "credential_reveal_password", { id: cred }), /ShowHidePublicPwd/);
      assert.match(await tryInvoke(app, "credential_copy_password", { id: cred }), /AllowCopyPublicPwd/);
      if (!(await app.eval(treeTexts)).includes("Delad uppgift")) await app.dblclick(`[data-testid=tree-item][data-id="${credRoot.id}"]`);
      await waitTree(app, "Delad uppgift");
      await app.contextmenu(`[data-testid=tree-item][data-id="${cred}"]`);
      await app.waitForElement("[role=menuitem]");
      assert.equal(await menuDisabled(app, "Kopiera lösenord"), true, "Kopiera lösenord avstängt");
      await app.click("text=Redigera…");
      await app.waitForElement(`${E}[data-testid=cred-reveal]`);
      assert.deepEqual(await disabledOf(["cred-reveal", "cred-copy"]), [true, true]);
      assert.ok(await app.eval(`!!document.querySelector(${JSON.stringify(E + "[data-testid=cred-reveal-denied]")})`));

      // 5. Loggar: ConnectionHistoryRead men inte ChangeLogRead.
      const info = await app.invoke("logs_info");
      assert.equal(info.available, true);
      assert.deepEqual(info.kinds.filter((k) => k.allowed).map((k) => k.logType), [2]);
      const history = await app.invoke("logs_get", { logType: 2 });
      assert.ok(history.some((e) => e.itemName === "Historikserver" && e.computer === "PC-E2E"), JSON.stringify(history));
      assert.match(await tryInvoke(app, "logs_get", { logType: 1 }), /Behörighet saknas.*ChangeLogRead/);
      await app.click("[data-testid=rail-logs]");
      await app.waitFor(`[...document.querySelectorAll("[data-testid=log-row]")].some(r => r.textContent.includes("Historikserver"))`, 10000, "historiken visas");
      assert.equal(await app.eval(`document.querySelector("[data-testid=logs-tab-1]").disabled`), true, "ändringsloggen är låst");
      assert.ok(!(await app.eval(`document.querySelector("[data-testid=logs-table]").textContent.includes("Ändrat objekt")`)));

      // 6. Miljöhanteraren (miljölistan) kräver EnvironmentManagerRead.
      assert.match(await tryInvoke(app, "env_rocket_list", { path: null }), /Behörighet saknas.*EnvironmentManagerRead/);
      await app.click("[data-testid=env-switch]");
      await app.waitForElement("[role=menuitem]");
      assert.equal(await menuDisabled(app, "Rocket-miljöer på datorn"), true);
      assert.equal(await menuDisabled(app, "Standardmiljö (lokal)"), false, "Remotish egna miljöval påverkas inte");
      await app.key("Escape");

      // 7. Inspelning utan RecordVideos (mot VNC-servern om den finns).
      const connectVnc = async () => {
        const req = await app.invoke("quick_connect", { text: `vnc://${vnc[0]}:${vnc[1]}` });
        await app.invoke("connect_with_password", { requestId: req.requestId, username: null, password: vnc[2] });
        return waitForSession(app, `s => s.kind === "remote" && s.connected`, 30000);
      };
      if (vnc) {
        const s = await connectVnc();
        await sleep(1500);
        assert.match(await tryInvoke(app, "remote_record", { id: s.id }), /Behörighet saknas.*RecordVideos/);
        await app.waitFor(`document.querySelector("[data-testid=pane][data-view=remote]:not(.hidden) [data-testid=remote-record]")?.disabled === true`, 10000, "inspelningsknappen avstängd");
        assert.equal((await app.invoke("remote_get_info", { id: s.id })).recording, false);
      } else {
        t.diagnostic("REMOTISH_TEST_VNC saknas: inspelningen provas inte mot en session");
      }

      // 8. Ge gruppen RecordVideos, ShowHidePublicPwd, AllowPrivateToPublic, EnvironmentManagerRead
      // och _CreateSubItems_ på Privatmapp.
      sqlcmd(
        spec,
        db,
        `EXEC SecurityIdentsOfGroupSet '${NIL}', '${group}', N'QuickConnect,ConnectionHistoryRead,RecordVideos,ShowHidePublicPwd,AllowPrivateToPublic,EnvironmentManagerRead,';
         EXEC SecurityIdentsOfGroupSet '${privFolder}', '${group}', N'_Read_,_Private_,_CreateSubItems_,';`,
      );
      await reopen(app, spec, db);
      const g2 = await app.invoke("rights_global");
      assert.deepEqual([g2.recordVideos, g2.environmentManager], [true, true]);
      assert.equal(await app.invoke("credential_reveal_password", { id: cred }), "Hemligt1");
      assert.match(await tryInvoke(app, "credential_copy_password", { id: cred }), /AllowCopyPublicPwd/, "kopiera kräver även AllowParsingPublicPwd");
      assert.equal(await tryInvoke(app, "env_rocket_list", { path: null }), "ok");
      const choosable = await app.invoke("item_new_options", { parent: privFolder, kind: "credential" });
      assert.deepEqual(choosable.rights, { allowed: true, privateDefault: true, privateChoosable: true, credentials: false }, "valfritt, inloggningsuppgifter privata som standard");
      assert.equal(await app.invoke("item_make_public", { id: mine.id }), 1);
      const deadline = Date.now() + 15000;
      let dbRow = "";
      while (Date.now() < deadline) {
        dbRow = sqlcmd(spec, db, `SET NOCOUNT ON; SELECT CONCAT(Private, '|', UserId) FROM dbo.Items WHERE ItemId = '${mine.id}'`).trim();
        if (dbRow.startsWith("0|")) break;
        await sleep(300);
      }
      assert.equal(dbRow.toLowerCase(), `0|${NIL}`, "delat: Private 0 och UserId nil");
      assert.equal((await findNode(app, "Min privata")).private, false);
      if (vnc) {
        const s = await connectVnc();
        await sleep(1500);
        assert.equal(await tryInvoke(app, "remote_record", { id: s.id }), "ok", "inspelningen startar");
        assert.equal((await app.invoke("remote_get_info", { id: s.id })).recording, true);
        await sleep(1200);
        const path = await app.invoke("remote_record", { id: s.id });
        assert.ok(path && path.endsWith(".avi"), `inspelning sparad: ${path}`);
        for (const x of await sessionsNow(app)) await app.invoke("session_close", { id: x.id });
      }

      await app.click("[data-testid=env-switch]");
      await app.click("text=Standardmiljö (lokal)");
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent === "Lokal"`, 10000);
      const local = await app.invoke("rights_global");
      assert.deepEqual([local.active, local.privateItems, local.logs], [false, false, false]);
    });
  } finally {
    try {
      sqlcmd(spec, "master", `ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]`);
    } catch {
      // lämnas kvar
    }
  }
});
