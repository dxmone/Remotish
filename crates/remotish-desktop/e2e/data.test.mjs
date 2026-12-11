// Miljöer och datahantering i det nya gränssnittet: redigeraren, inloggningsuppgifter, externa
// program och variabler, dra och släpp, import, synk (KeePass/AD) och Rocket-miljöer (fil och SQL).
//
// Valfria integrationer:
//   REMOTISH_TEST_ROCKET_FILE="sökväg|lösenord"   Rocket-filmiljö (en KOPIA öppnas, originalet skrivs aldrig)
//   REMOTISH_TEST_MSSQL="värd,port,användare,lösenord"   SQL Server i Docker (container REMOTISH_TEST_MSSQL_CONTAINER, standard remotish-mssql)
//   REMOTISH_TEST_AD="ldap://…,användare,lösenord,bas-DN"
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, copyFileSync, rmSync, readdirSync } from "node:fs";
import { createHash } from "node:crypto";
import http from "node:http";
import net from "node:net";
import { tmpdir } from "node:os";
import { join, basename } from "node:path";
import { App, withApp, waitForSession, needServer, repoRoot, sleep, sqlcmd, createRocketDb } from "./harness.mjs";

const E = "[data-testid=pane]:not(.hidden) ";
const shots = join(repoRoot, "target", "e2e-screenshots");
mkdirSync(shots, { recursive: true });
/** Skärmbild efter att dialogers in-animation är klar. */
const shot = async (app, name) => (await sleep(350), app.screenshot(join(shots, name)));
const tmp = (p = "remotish-data-") => mkdtempSync(join(tmpdir(), p));
const treeTexts = `[...document.querySelectorAll("[data-testid=tree-item] .text")].map(e => e.textContent.trim())`;
const waitTree = (app, text) => app.waitFor(`${treeTexts}.includes(${JSON.stringify(text)})`, 10000, `trädet visar ${text}`);

/** Väntar på att en fil finns och returnerar innehållet. */
async function waitFile(path, timeout = 10000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (existsSync(path)) {
      const t = readFileSync(path, "utf8").trim();
      if (t) return t;
    }
    await sleep(100);
  }
  throw new Error(`filen skapades inte: ${path}`);
}

/** Stänger appen och väntar tills processen avslutats (för omstart med samma datakatalog). */
async function closeAndWait(app) {
  const exited = app.proc.exitCode !== null ? Promise.resolve() : new Promise((r) => app.proc.once("exit", r));
  app.close();
  await exited;
  await sleep(500);
}

/** Hittar en nod i backendens träd. */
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

/** Ny anslutning via knappen i sidopanelen. */
async function newConnection(app, { name, protocol = "Ssh", host, port, user }) {
  await app.click("[data-testid=new-connection]");
  await app.waitForElement(`${E}[data-testid=edit-name]`);
  await app.fill(`${E}[data-testid=edit-name]`, name);
  await app.click(`${E}[data-testid=proto-${protocol}]`);
  if (host !== undefined) await app.fill(`${E}[data-testid=edit-host]`, host);
  if (port !== undefined) await app.fill(`${E}[data-testid=edit-port]`, String(port));
  if (user !== undefined) await app.fill(`${E}[data-testid=edit-username]`, user);
}

async function save(app, name) {
  await app.click(`${E}[data-testid=edit-save]`);
  await waitTree(app, name);
  await app.waitFor(`!document.querySelector(${JSON.stringify(`${E}[data-testid=edit-dirty]`)})`, 5000, "sparat");
}

/** Nytt externt program via snabbmenyn på rotmappen Program. */
async function newApplication(app, { name, filename, args, wait = true }) {
  await app.contextmenu(`[data-testid=tree-item][data-kind=folder-applications]`);
  await app.click("text=Nytt program…");
  await app.waitForElement(`${E}[data-testid=app-filename]`);
  await app.fill(`${E}[data-testid=edit-name]`, name);
  await app.fill(`${E}[data-testid=app-filename]`, filename);
  await app.fill(`${E}[data-testid=app-args]`, args);
  if (wait) await app.click(`${E}[data-testid=app-wait]`);
  await save(app, name);
  return (await findNode(app, name)).id;
}

test("ny anslutning via redigeraren syns i trädet och finns kvar efter omstart", async (t) => {
  const dataDir = tmp();
  let app = await App.launch({ dataDir });
  try {
    await newConnection(app, { name: "Router 1", host: "10.0.0.1", port: 2222, user: "admin" });
    await save(app, "Router 1");
    const n = await findNode(app, "Router 1");
    const d = await app.invoke("item_get", { id: n.id });
    assert.equal(d.connection.host, "10.0.0.1");
    assert.equal(d.connection.port, 2222);
    assert.equal(d.connection.username, "admin");
    assert.equal(d.connection.protocol, "Ssh");
    // Validering: värd krävs.
    await newConnection(app, { name: "Utan värd", host: "" });
    await app.click(`${E}[data-testid=edit-save]`);
    await app.waitFor(`document.querySelector(${JSON.stringify(`${E}[data-testid=edit-error]`)})?.textContent.includes("Ange värd")`, 5000, "felmeddelande");
    await shot(app, "data-editor-validering.png");
    await closeAndWait(app);

    app = await App.launch({ dataDir });
    await waitTree(app, "Router 1");
    const again = await findNode(app, "Router 1");
    assert.equal(again.host, "10.0.0.1");
    assert.equal(await findNode(app, "Utan värd"), null);
  } finally {
    await closeAndWait(app);
    rmSync(dataDir, { recursive: true, force: true });
  }
});

test("senast öppnade miljöfil öppnas igen vid nästa start", async (t) => {
  const dataDir = tmp();
  const envFile = join(dataDir, "Kundmiljö.remotish");
  let app = await App.launch({ dataDir });
  try {
    await app.invoke("env_open_local", { path: envFile, create: true });
    await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes("Kundmiljö")`, 10000, "miljöfilen öppnad");
    await newConnection(app, { name: "Bara i kundmiljön", protocol: "LocalShell" });
    await save(app, "Bara i kundmiljön");
    await closeAndWait(app);

    // Omstart: samma miljöfil, inte standardmiljön.
    app = await App.launch({ dataDir });
    await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes("Kundmiljö")`, 10000, "miljöfilen öppnad igen");
    await waitTree(app, "Bara i kundmiljön");
    assert.equal((await app.invoke("app_info")).backend, "local");

    // Byte till standardmiljön sparas också.
    await app.click("[data-testid=env-switch]");
    await app.click("text=Standardmiljö (lokal)");
    await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent === "Lokal"`, 10000);
    await closeAndWait(app);
    app = await App.launch({ dataDir });
    await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent === "Lokal"`, 10000, "standardmiljön");
    assert.equal(await findNode(app, "Bara i kundmiljön"), null);
  } finally {
    await closeAndWait(app);
    rmSync(dataDir, { recursive: true, force: true });
  }
});

test("senast använda Rocket-databas: nås den inte vid start visas dialogen förifylld med felet", async (t) => {
  const dataDir = tmp();
  // Port 9 på loopback: ingen SQL Server, anslutningen nekas direkt.
  const form = { server: "127.0.0.1", instance: "", port: "9", database: "SparadDb", auth: 0, username: "", password: "", token: "", trustCert: true };
  writeFileSync(join(dataDir, "desktop-settings.json"), JSON.stringify({ lastEnvironment: { kind: "sql", form } }));
  try {
    await withApp(t, { dataDir }, async (app) => {
      await app.waitForElement("[data-testid=sql-dialog]", 30000);
      await app.waitForElement("[data-testid=sql-error]", 30000);
      assert.equal(await app.eval(`document.querySelector("[data-testid=sql-database]").value`), "SparadDb");
      assert.equal(await app.eval(`document.querySelector("[data-testid=sql-port]").value`), "9");
      assert.equal((await app.invoke("app_info")).backend, "local");
      await shot(app, "data-sql-restore-error.png");
    });
  } finally {
    await sleep(1500);
    rmSync(dataDir, { recursive: true, force: true });
  }
});

test("redigera och anslut en lokal skal-anslutning", async (t) => {
  await withApp(t, async (app) => {
    await newConnection(app, { name: "Skal", protocol: "LocalShell" });
    await app.fill(`${E}[data-testid=edit-shell]`, "cmd.exe");
    await app.fill(`${E}[data-testid=edit-shell-args]`, "/k echo REMOTISH_ED%COMPUTERNAME:~0,0%IT_OK");
    await save(app, "Skal");
    await shot(app, "data-editor-lokalt-skal.png");
    await app.click(`[data-testid=tab][data-view=item] .tab-close`);

    // Redigera via snabbmenyn: byt namn och lägg till en inloggningsåtgärd.
    const skal = await findNode(app, "Skal");
    await app.contextmenu(`[data-testid=tree-item][data-id="${skal.id}"]`);
    await app.click("text=Redigera…");
    await app.waitFor(`document.querySelector(${JSON.stringify(`${E}[data-testid=edit-name]`)})?.value === "Skal"`);
    await app.fill(`${E}[data-testid=edit-name]`, "Kommandotolk E2E");
    await app.click(`${E}[data-testid=logon-add]`);
    await app.fill(`${E}[data-testid=logon-send-0]`, "echo LOGON_%COMPUTERNAME:~0,0%DONE");
    await app.click(`${E}[data-testid=key-add]`);
    await app.fill(`${E}[data-testid=key-combo-0]`, "ctrl+f5");
    await app.fill(`${E}[data-testid=key-text-0]`, "dir\\r");
    await save(app, "Kommandotolk E2E");
    const n = await findNode(app, "Kommandotolk E2E");
    const d = await app.invoke("item_get", { id: n.id });
    assert.deepEqual(d.connection.shell_args, ["/k", "echo", "REMOTISH_ED%COMPUTERNAME:~0,0%IT_OK"]);
    assert.deepEqual(d.connection.terminal.keymap, [["Ctrl+F5", "dir\\r"]], "kombinationen normaliseras");
    assert.equal(d.connection.logon_actions.length, 1);

    // Dubbelklick i trädet ansluter.
    await app.dblclick(`[data-testid=tree-item][data-id="${n.id}"]`);
    const s = await waitForSession(app);
    assert.equal(s.protocol, "LocalShell");
    await app.waitForTerm(s.id, "REMOTISH_EDIT_OK");
    await app.waitForTerm(s.id, "LOGON_DONE");
  });
});

test("inloggningsuppgift med sparat lösenord används vid anslutning", async (t) => {
  const dir = tmp();
  const marker = join(dir, "cred.txt");
  await withApp(t, async (app) => {
    await app.contextmenu(`[data-testid=tree-item][data-kind=folder-credentials]`);
    await app.click("text=Ny inloggningsuppgift…");
    await app.waitForElement(`${E}[data-testid=cred-username]`);
    await app.fill(`${E}[data-testid=edit-name]`, "E2E-inloggning");
    await app.fill(`${E}[data-testid=cred-username]`, "e2euser");
    await app.fill(`${E}[data-testid=cred-password]`, "Hemligt-123");
    await save(app, "E2E-inloggning");
    const cred = await findNode(app, "E2E-inloggning");
    const cd = await app.invoke("item_get", { id: cred.id });
    assert.equal(cd.credential.hasPassword, true);
    assert.equal(cd.credential.username, "e2euser");

    // Program före anslutningen visar vilken användare och vilket lösenord anslutningen fick.
    const appId = await newApplication(app, { name: "Visa inloggning", filename: "cmd.exe", args: `/c echo %Username%:%Password%> "${marker}"` });

    await newConnection(app, { name: "Med inloggning", protocol: "Raw", host: "127.0.0.1", port: 9 });
    await app.fill(`${E}[data-testid=edit-credential]`, cred.id);
    await app.fill(`${E}[data-testid=edit-pre-app]`, appId);
    await save(app, "Med inloggning");
    await app.click(`${E}[data-testid=edit-connect]`);
    assert.equal(await waitFile(marker), "e2euser:Hemligt-123", "DPAPI-lösenordet lästes och användes");
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=password-input]")`), false, "ingen lösenordsfråga");
    // Raw-sessionen mot en stängd port öppnas som flik; vänta in den innan nästa steg.
    await waitForSession(app, "s => s.protocol === 'Raw'");
    await app.waitForElement("[data-testid=tab][data-view=terminal]");

    // "Fråga alltid" ger en lösenordsfråga i stället.
    await app.click(`[data-testid=tab][data-view=item] .tab-close`);
    await app.contextmenu(`[data-testid=tree-item][data-id="${cred.id}"]`);
    await app.click("text=Redigera…");
    await app.waitForElement(`${E}[data-testid=cred-always-prompt]`);
    await app.click(`${E}[data-testid=cred-always-prompt]`);
    await save(app, "E2E-inloggning");
    const conn = await findNode(app, "Med inloggning");
    const req = await app.invoke("connect", { id: conn.id, protocol: "Ssh" });
    assert.ok(req && req.username === "e2euser", "SSH med Fråga alltid kräver lösenord");
    await app.invoke("cancel_password", { requestId: req.requestId });
  });
  rmSync(dir, { recursive: true, force: true });
});

test("externt program före anslutning med %Name% och %CUSTOM_X%, och körning från trädet", async (t) => {
  const dir = tmp();
  const marker = join(dir, "pre.txt");
  const marker2 = join(dir, "run.txt");
  await withApp(t, async (app) => {
    // Variabler via dialogen.
    await app.click("[data-testid=env-switch]");
    await app.click("text=Miljövariabler…");
    await app.click("[data-testid=var-add]");
    await app.fill("[data-testid=var-name-0]", "X");
    await app.fill("[data-testid=var-value-0]", "Varlden42");
    await shot(app, "data-variabler.png");
    await app.click("[data-testid=vars-ok]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("variables_get").then(v => v.length === 1 && v[0][0] === "X")`);

    const pre = await newApplication(app, { name: "Markera", filename: "cmd.exe", args: `/c echo %Name%-%CUSTOM_X%> "${marker}"` });
    await shot(app, "data-editor-program.png");
    await newConnection(app, { name: "Conn1", protocol: "LocalShell" });
    await app.fill(`${E}[data-testid=edit-pre-app]`, pre);
    await save(app, "Conn1");
    const conn = await findNode(app, "Conn1");
    await app.dblclick(`[data-testid=tree-item][data-id="${conn.id}"]`);
    assert.equal(await waitFile(marker), "Conn1-Varlden42");
    await waitForSession(app);

    // Dubbelklick på ett program kör det fristående (programmets eget namn).
    const run = await newApplication(app, { name: "Fristaende", filename: "cmd.exe", args: `/c echo %Name%:%CUSTOM_X%> "${marker2}"` });
    await app.dblclick(`[data-testid=tree-item][data-id="${run}"]`);
    assert.equal(await waitFile(marker2), "Fristaende:Varlden42");
  });
  rmSync(dir, { recursive: true, force: true });
});

test("dra och släpp samt klipp ut och klistra in flyttar inom samma rotmapp", async (t) => {
  await withApp(t, async (app) => {
    const tree = await app.invoke("tree_get");
    const connsRoot = tree.find((n) => n.kind === "folder-connections").id;
    const credsRoot = tree.find((n) => n.kind === "folder-credentials").id;
    const folder = await app.invoke("item_create_folder", { parent: connsRoot, name: "Mål" });
    const other = await app.invoke("item_create_folder", { parent: connsRoot, name: "Annan" });
    const settings = { protocol: "Ssh", host: "flytt.local" };
    const id = await app.invoke("item_save", { request: { kind: "connection", id: null, parent: connsRoot, name: "Flyttas", description: "", externalId: null, settings } });
    await waitTree(app, "Flyttas");

    // Dra med musen inuti webbvyn (CDP), inte systemets mus.
    const center = (sel) => app.eval(`(() => { const r = document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect(); return [r.left + 40, r.top + r.height / 2]; })()`);
    const [sx, sy] = await center(`[data-testid=tree-item][data-id="${id}"]`);
    const [tx, ty] = await center(`[data-testid=tree-item][data-id="${folder}"]`);
    const mouse = (type, x, y) => app.cdp.send("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: type === "mouseReleased" ? 0 : 1, clickCount: 1 });
    await mouse("mousePressed", sx, sy);
    for (let i = 1; i <= 8; i++) await mouse("mouseMoved", sx + ((tx - sx) * i) / 8, sy + ((ty - sy) * i) / 8);
    await app.waitFor(`document.querySelector('[data-testid=tree-item][data-id="${folder}"]').classList.contains("drop")`, 3000, "släppmålet markeras");
    await shot(app, "data-dra-och-slapp.png");
    await mouse("mouseReleased", tx, ty);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("item_get", {id: "${id}"}).then(d => d.parentId === "${folder}")`, 5000, "flyttad till Mål");

    // Klipp ut och klistra in via snabbmenyn.
    await app.contextmenu(`[data-testid=tree-item][data-id="${id}"]`);
    await app.click("text=Klipp ut");
    await app.contextmenu(`[data-testid=tree-item][data-id="${other}"]`);
    await app.click("text=Klistra in");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("item_get", {id: "${id}"}).then(d => d.parentId === "${other}")`, 5000, "inklistrad i Annan");

    // En anslutning kan inte hamna bland inloggningsuppgifterna.
    const err = await app.invoke("item_move_to", { id, parent: credsRoot }).then(() => null, (e) => String(e));
    assert.ok(err, "flytten nekades");
    assert.equal((await app.invoke("item_get", { id })).parentId, other);
  });
});

test("import av SecureCRT-sessioner (.ini) och .rdp-filer", async (t) => {
  const dir = tmp();
  const sessions = join(dir, "Sessions");
  mkdirSync(join(sessions, "Nät"), { recursive: true });
  writeFileSync(join(sessions, "Default.ini"), `S:"Protocol Name"=SSH2\r\nS:"Hostname"=\r\n`);
  writeFileSync(join(sessions, "Nät", "sw-core01.ini"), `S:"Protocol Name"=SSH2\r\nS:"Hostname"=sw-core01.lan\r\nD:"[SSH2] Port"=00000016\r\nS:"Username"=netadmin\r\n`);
  writeFileSync(join(sessions, "konsol.ini"), `S:"Protocol Name"=Telnet\r\nS:"Hostname"=10.1.1.1\r\nD:"Port"=00000017\r\n`);
  const rdp = join(dir, "filserver.rdp");
  writeFileSync(rdp, "full address:s:fs01.lan:3390\r\nusername:s:EXAMPLE\\kalle\r\nscreen mode id:i:2\r\n");
  await withApp(t, async (app) => {
    await app.click("[data-testid=env-switch]");
    await app.click("text=Importera SecureCRT-sessioner…");
    await app.fill("[data-testid=import-path]", sessions);
    await shot(app, "data-import.png");
    await app.click("[data-testid=import-ok]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => JSON.stringify(t).includes("sw-core01"))`, 10000, "importerat");
    await waitTree(app, "sw-core01");
    const sw = await findNode(app, "sw-core01");
    assert.equal(sw.host, "sw-core01.lan");
    assert.equal(sw.port, 22);
    assert.equal(sw.username, "netadmin");
    const crt = await findNode(app, "SecureCRT");
    assert.deepEqual(crt.children.map((c) => c.text).sort(), ["Nät", "konsol"]);
    assert.equal((await findNode(app, "konsol")).protocol, "Telnet");

    await app.click("[data-testid=env-switch]");
    await app.click("text=Importera .rdp-filer…");
    await app.fill("[data-testid=import-path]", rdp);
    await app.click("[data-testid=import-ok]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => JSON.stringify(t).includes("filserver"))`, 10000, "importerat");
    const fs = await findNode(app, "filserver");
    assert.equal(fs.protocol, "Rdp");
    assert.equal(fs.host, "fs01.lan");
  });
  rmSync(dir, { recursive: true, force: true });
});

test("KeePass-import blir inloggningsuppgifter med DPAPI-lösenord", async (t) => {
  await withApp(t, async (app) => {
    await app.click(`button[aria-label="Synkronisering"]`);
    await app.click("text=Synka från KeePass…");
    await app.fill("[data-testid=kp-path]", join(repoRoot, "crates/remotish-sync/tests/fixtures/v1.kdbx"));
    await app.fill("[data-testid=kp-password]", "fel");
    await app.click("[data-testid=sync-ok]");
    await app.waitForElement("[data-testid=sync-error]", 20000);
    await app.fill("[data-testid=kp-password]", "Remotish-KP-4!");
    await app.click("[data-testid=sync-ok]");
    await app.waitForElement("[data-testid=sync-result]", 20000);
    await shot(app, "data-keepass.png");
    const folder = await findNode(app, "KeePass");
    assert.ok(folder && folder.kind === "folder-credentials", "mappen ligger under Inloggningsuppgifter");
    const creds = [];
    const walk = (n) => (n.kind === "credential" ? creds.push(n) : n.children.forEach(walk));
    walk(folder);
    assert.ok(creds.length >= 2, `inloggningsuppgifter: ${creds.map((c) => c.text)}`);
    const withPw = await Promise.all(creds.map((c) => app.invoke("item_get", { id: c.id })));
    assert.ok(withPw.some((d) => d.credential.hasPassword), "lösenord sparade");
  });
});

test("AD-synk till en anslutningsmapp", async (t) => {
  const ad = needServer(t, "REMOTISH_TEST_AD");
  if (!ad) return;
  const [url, user, password, ...rest] = ad;
  const base = rest.join(",");
  await withApp(t, async (app) => {
    await app.click(`button[aria-label="Synkronisering"]`);
    await app.click("text=Synka från Active Directory…");
    await app.fill("[data-testid=ad-url]", url);
    await app.fill("[data-testid=ad-user]", user);
    await app.fill("[data-testid=ad-password]", password);
    await app.fill("[data-testid=ad-base]", base);
    await app.fill("[data-testid=ad-folder]", "AD E2E");
    await app.click("[data-testid=sync-ok]");
    await app.waitForElement("[data-testid=sync-result]", 40000);
    await shot(app, "data-ad.png");
    const folder = await findNode(app, "AD E2E");
    assert.ok(folder, "synkmappen skapades");
    const conns = [];
    const walk = (n) => (n.kind === "connection" ? conns.push(n) : n.children.forEach(walk));
    walk(folder);
    assert.ok(conns.length >= 1, "minst domänkontrollanten hittas");
    assert.ok(conns.every((c) => c.protocol === "Rdp"));
  });
});

test("Rocket-filmiljö öppnas från miljölistan (kopia, originalet orört)", async (t) => {
  if (!needServer(t, "REMOTISH_TEST_ROCKET_FILE")) return;
  const raw = process.env.REMOTISH_TEST_ROCKET_FILE;
  const sep = raw.lastIndexOf("|");
  const original = raw.slice(0, sep).replace(/%([^%]+)%/g, (_, v) => process.env[v] ?? `%${v}%`);
  const password = raw.slice(sep + 1);
  const hash = () => createHash("sha256").update(readFileSync(original)).digest("hex");
  const before = hash();
  const dir = tmp();
  const copy = join(dir, basename(original));
  copyFileSync(original, copy);
  const envs = join(dir, "environments.json");
  writeFileSync(envs, JSON.stringify([{ EnvironmentName: "E2E-kopia", EnvironmentType: 0, ConnectionString: copy }]));
  await withApp(t, { env: { REMOTISH_ROCKET_ENVIRONMENTS: envs } }, async (app) => {
    await app.click("[data-testid=env-switch]");
    await app.click("text=Rocket-miljöer på datorn…");
    await app.waitForElement("[data-testid=rocket-env]");
    await shot(app, "data-rocket-miljoer.png");
    await app.click("[data-testid=rocket-env]");
    await app.waitFor(`document.querySelector("[data-testid=env-path]")?.value === ${JSON.stringify(copy)}`);
    await app.fill("[data-testid=env-password]", "fel-lösenord");
    await app.click("[data-testid=env-ok]");
    await app.waitForElement("[data-testid=env-error]");
    await app.fill("[data-testid=env-password]", password);
    await app.click("[data-testid=env-ok]");
    await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.startsWith("Rocket:")`, 15000, "Rocket-miljön öppnad");
    const info = await app.invoke("app_info");
    assert.equal(info.backend, "rocket-file");
    const tree = await app.invoke("tree_get");
    assert.ok(tree.length >= 4, "miljöns rotmappar");
    await shot(app, "data-rocket-fil.png");

    // Skriv i kopian: en anslutning via redigeraren.
    await newConnection(app, { name: "Remotish E2E", host: "e2e.local" });
    await save(app, "Remotish E2E");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("app_info").then(i => i.status.includes("Rocket-filmiljön"))`, 5000);
    assert.ok(existsSync(`${copy}.bak`), "en .bak skrevs bredvid kopian");

    // Användare direkt på anslutningen: Rocket-miljön får en inloggningsuppgift med användaren (som
    // knappen "Ny" i inloggningskopplingen), Remotish behåller användaren direkt.
    await newConnection(app, { name: "Remotish direkt", host: "direkt.local", user: "direktanv" });
    await save(app, "Remotish direkt");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => JSON.stringify(t).includes("Remotish direkt – direktanv"))`, 10000, "inloggningsuppgiften i Rocket-miljön");
    const direkt = await findNode(app, "Remotish direkt");
    const dd = await app.invoke("item_get", { id: direkt.id });
    assert.equal(dd.connection.username, "direktanv", "Remotish behåller användaren på anslutningen");
    assert.equal(dd.connection.credential_id, null);
    const inline = await findNode(app, "Remotish direkt – direktanv");
    const id = await app.invoke("item_get", { id: inline.id });
    assert.equal(id.credential.username, "direktanv");
    assert.equal(id.credential.hasPassword, false, "inget lösenord");
    const blocks = (await app.invoke("item_info_get", { id: direkt.id })).blocks.map((b) => b.label);
    assert.ok(blocks.includes("Rocket: inloggningskoppling"), `CredAssignment skrevs: ${blocks}`);

    // IP-/MAC-adress och egna fält i redigeraren (ConnectionProperties) och egna fält på en
    // inloggningsuppgift (CredentialsProperties.Custom1–3).
    await app.contextmenu(`[data-testid=tree-item][data-id="${direkt.id}"]`);
    await app.click("text=Redigera…");
    await app.waitForElement(`${E}[data-testid=edit-ip]`);
    await app.fill(`${E}[data-testid=edit-ip]`, "10.20.30.40");
    await app.fill(`${E}[data-testid=edit-mac]`, "00-11-22-33-44-55");
    await app.fill(`${E}[data-testid=edit-custom3]`, "ägare");
    await app.click(`${E}[data-testid=edit-save]`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("item_get", { id: ${JSON.stringify(direkt.id)} }).then(d => d.connection.ip_address === "10.20.30.40" && d.connection.mac_address === "00-11-22-33-44-55" && d.connection.custom3 === "ägare")`, 10000, "IP, MAC och eget fält sparade");
    await app.contextmenu(`[data-testid=tree-item][data-id="${inline.id}"]`);
    await app.click("text=Redigera…");
    await app.waitForElement(`${E}[data-testid=cred-custom2]`);
    await app.fill(`${E}[data-testid=cred-custom2]`, "kostnadsställe 7");
    await app.click(`${E}[data-testid=edit-save]`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("item_get", { id: ${JSON.stringify(inline.id)} }).then(d => d.credential.custom[1] === "kostnadsställe 7")`, 10000, "egna fält på inloggningsuppgiften");

    // Multi-Edit sätter en användare utan inloggningsuppgift: Rocket-miljön får, som i redigeraren, en
    // inloggningsuppgift per anslutning som bär användaren (och CredAssignment pekar på den).
    const root = (await app.invoke("tree_get")).find((n) => n.kind === "folder-connections");
    const multi = [];
    for (const n of ["Multi 1", "Multi 2"]) {
      multi.push(await app.invoke("item_save", { request: { kind: "connection", id: null, parent: root.id, name: n, description: "", externalId: null, settings: { protocol: "Ssh", host: n.replace(" ", "").toLowerCase() } } }));
    }
    const outcome = await app.invoke("items_multi_edit", { ids: multi, fields: { CredUsername: "multianv" }, usage: null });
    assert.equal(outcome.updated, 2);
    for (const n of ["Multi 1", "Multi 2"]) {
      const cred = await findNode(app, `${n} – multianv`);
      assert.ok(cred, `inloggningsuppgiften i Rocket-miljön för ${n}`);
      assert.equal((await app.invoke("item_get", { id: cred.id })).credential.username, "multianv");
    }
    const mb = (await app.invoke("item_info_get", { id: multi[0] })).blocks.map((b) => b.label);
    assert.ok(mb.includes("Rocket: inloggningskoppling"), `CredAssignment skrevs: ${mb}`);
    // Ändrad användare återanvänder uppgiften; borttagen användare tar bort den.
    await app.invoke("items_multi_edit", { ids: multi, fields: { CredUsername: "annan" }, usage: null });
    assert.equal((await app.invoke("item_get", { id: (await findNode(app, "Multi 1 – multianv")).id })).credential.username, "annan");
    await app.invoke("items_multi_edit", { ids: multi, fields: { CredUsername: null }, usage: null });
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => !JSON.stringify(t).includes("Multi 1 – multianv"))`, 10000, "uppgiften borttagen");

    // Nyckelfil: skapas via trädets snabbmeny, nyckeln läses in i miljön och väljs på anslutningen.
    const keyDir = tmp("remotish-key-");
    const keyPath = join(keyDir, "id_e2e");
    writeFileSync(keyPath, "-----BEGIN OPENSSH PRIVATE KEY-----\nZTJl\n-----END OPENSSH PRIVATE KEY-----\n");
    const imported = await app.invoke("key_file_import", { path: keyPath });
    assert.equal(imported.filename, keyPath);
    assert.ok(imported.privateKey.startsWith("-----BEGIN OPENSSH PRIVATE KEY-----"));
    await app.contextmenu(`[data-testid=tree-item][data-kind=folder-credentials]`);
    await app.click("text=Ny nyckelfil…");
    await app.waitForElement(`${E}[data-testid=key-private]`);
    await app.fill(`${E}[data-testid=edit-name]`, "E2E-nyckel");
    await app.fill(`${E}[data-testid=key-filename]`, imported.filename);
    await app.fill(`${E}[data-testid=key-private]`, imported.privateKey);
    await app.fill(`${E}[data-testid=key-username]`, "nyckelanv");
    await app.fill(`${E}[data-testid=key-passphrase]`, "fras");
    await save(app, "E2E-nyckel");
    const keyNode = await findNode(app, "E2E-nyckel");
    assert.equal(keyNode.kind, "keyfile");
    const kd = await app.invoke("item_get", { id: keyNode.id });
    assert.deepEqual([kd.keyFile.username, kd.keyFile.hasPassphrase, kd.keyFile.filename], ["nyckelanv", true, keyPath]);
    // Välj nyckelfilen på SSH-anslutningen i redigeraren.
    await app.contextmenu(`[data-testid=tree-item][data-id="${direkt.id}"]`);
    await app.click("text=Redigera…");
    await app.waitFor(`[...document.querySelectorAll(${JSON.stringify(`${E}[data-testid=edit-key-file] option`)})].some(o => o.textContent.startsWith("E2E-nyckel"))`, 10000, "nyckelfilen i listan");
    await app.fill(`${E}[data-testid=edit-key-file]`, keyNode.id);
    await app.click(`${E}[data-testid=edit-save]`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("item_get", { id: ${JSON.stringify(direkt.id)} }).then(d => d.connection.ssh.key_file_id === ${JSON.stringify(keyNode.id)})`, 10000, "nyckelfilen sparad på anslutningen");
    // Nyckelfilen tas bort som andra objekt.
    await app.invoke("item_delete", { id: keyNode.id });
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("tree_get").then(t => !JSON.stringify(t).includes(${JSON.stringify(keyNode.id)}))`, 10000, "nyckelfilen borttagen");
    rmSync(keyDir, { recursive: true, force: true });
  });
  assert.equal(hash(), before, "originalfilen är oförändrad");
  rmSync(dir, { recursive: true, force: true });
});

// ---------- Rocket på SQL Server ----------

test("Rocket-databas på SQL Server: öppna, skapa anslutning och historik", async (t) => {
  const spec = needServer(t, "REMOTISH_TEST_MSSQL");
  if (!spec) return;
  const db = `RemotishE2E_${Date.now().toString(36)}`;
  const schema = createRocketDb(spec, db);
  t.diagnostic(`databas ${db} med ${schema}`);
  const dataDir = tmp();
  try {
    await withApp(t, { dataDir }, async (app) => {
      await app.click("[data-testid=env-switch]");
      await app.click("text=Rocket-databas (SQL Server)…");
      await app.fill("[data-testid=sql-server]", spec[0]);
      await app.fill("[data-testid=sql-port]", spec[1]);
      await app.fill("[data-testid=sql-database]", db);
      await app.waitFor(`!!document.querySelector("[data-testid=sql-auth] option[value='1']")`, 10000, "autentiseringstyperna");
      await app.fill("[data-testid=sql-auth]", "1");
      await app.fill("[data-testid=sql-user]", spec[2]);
      await app.fill("[data-testid=sql-password]", spec[3]);
      await app.click("[data-testid=sql-remember]");
      await shot(app, "data-sql-dialog.png");
      await app.click("[data-testid=sql-ok]");
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "Rocket-databasen öppnad");
      assert.equal((await app.invoke("app_info")).backend, "rocket-sql");

      await newConnection(app, { name: "SQL-anslutning", protocol: "LocalShell" });
      await save(app, "SQL-anslutning");
      const n = await findNode(app, "SQL-anslutning");
      // Sparas asynkront i databasen.
      const deadline = Date.now() + 15000;
      let rows = "";
      while (Date.now() < deadline && !rows.includes("SQL-anslutning")) {
        rows = sqlcmd(spec, db, `SET NOCOUNT ON; SELECT Text FROM dbo.Items WHERE ItemId = '${n.id}'`);
        await sleep(300);
      }
      assert.ok(rows.includes("SQL-anslutning"), `raden i Items: ${rows}`);

      await app.dblclick(`[data-testid=tree-item][data-id="${n.id}"]`);
      await waitForSession(app);
      if (schema === "Rocket-databasens riktiga schema") {
        let logs = "";
        const until = Date.now() + 15000;
        while (Date.now() < until && !logs.includes("SQL-anslutning")) {
          logs = sqlcmd(spec, db, `SET NOCOUNT ON; SELECT ItemName FROM dbo.Logs WHERE LogType = 2`);
          await sleep(300);
        }
        assert.ok(logs.includes("SQL-anslutning"), `historik i Logs: ${logs}`);
      }
      // Miljöbytet stänger sessionerna.
      await app.click("[data-testid=env-switch]");
      await app.click("text=Standardmiljö (lokal)");
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent === "Lokal"`, 10000);
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.length === 0)`, 5000, "sessionerna stängda");
      assert.equal(await app.eval(`document.querySelectorAll("[data-testid=tab][data-view=terminal]").length`), 0);
      // Tillbaka till databasen: dialogen är förifylld med senaste databasen och det sparade lösenordet.
      await app.click("[data-testid=env-switch]");
      await app.click("text=Rocket-databas (SQL Server)…");
      await app.waitFor(`document.querySelector("[data-testid=sql-database]")?.value === ${JSON.stringify(db)}`, 10000, "förifylld databas");
      assert.equal(await app.eval(`document.querySelector("[data-testid=sql-password]").value`), spec[3]);
      await app.click("[data-testid=sql-ok]");
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "Rocket-databasen öppnad igen");
    });
    // Omstart: databasen öppnas direkt, utan dialog.
    await sleep(1500);
    await withApp(t, { dataDir }, async (app) => {
      await app.waitFor(`document.querySelector("[data-testid=environment-name]").textContent.includes(${JSON.stringify(db)})`, 30000, "Rocket-databasen öppnad vid start");
      assert.equal((await app.invoke("app_info")).backend, "rocket-sql");
      assert.equal(await app.eval(`!!document.querySelector("[data-testid=sql-dialog]")`), false);
      await waitTree(app, "SQL-anslutning");
    });
    const prefs = readFileSync(join(dataDir, "desktop-settings.json"), "utf8");
    assert.ok(!prefs.includes(spec[3]), "lösenordet sparas inte i klartext");
  } finally {
    rmSync(dataDir, { recursive: true, force: true });
    try {
      sqlcmd(spec, "master", `ALTER DATABASE [${db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [${db}]`);
    } catch {
      // lämnas kvar
    }
  }
});

test("inställningssidan och skärmbilder av redigeraren i båda teman", async (t) => {
  await withApp(t, async (app) => {
    await app.click(`button[aria-label="Inställningar"]`);
    await app.waitForElement("[data-testid=settings-view]");
    const version = await app.waitFor(`document.querySelector("[data-testid=settings-version]")?.textContent`);
    assert.equal(version, (await app.invoke("app_info")).version);
    assert.ok((await app.eval(`document.querySelector("[data-testid=settings-known-hosts]").textContent`)).length > 0);
    // Om-rutan: webbplats, upphovsman, AI-notis och källkod (länkarna klickas inte – de öppnar webbläsaren).
    const about = await app.eval(`(() => {
      const q = (id) => document.querySelector("[data-testid=" + id + "]");
      return { site: q("about-website")?.getAttribute("href"), siteText: q("about-website")?.textContent, author: q("about-author")?.textContent,
        notice: q("about-ai-notice")?.textContent, github: q("about-github")?.getAttribute("href"), all: q("about").textContent };
    })()`);
    assert.equal(about.site, "https://ishstack.stcloud.se");
    assert.equal(about.siteText, "ishstack.stcloud.se");
    assert.equal(about.author, "Thomas Strömberg with AI Antigravity, Claude and Codex");
    assert.match(about.notice, /AI-genererad/);
    assert.match(about.notice, /Antigravity, Claude och Codex/);
    assert.equal(about.github, "https://github.com/dxmone/Remotish");
    assert.doesNotMatch(about.all, /SecureCRT|Rocket Remote Desktop/, `produktnamn bara i import-/miljödelarna: …${about.all.match(/.{0,80}(SecureCRT|Rocket Remote Desktop).{0,80}/)?.[0]}…`);
    // Länkkommandot tar bara http(s)-adresser utan skaltecken (anropas här bara med ogiltiga adresser).
    for (const bad of ["file:///C:/Windows/System32/calc.exe", "https://x.se/&calc", "cmd.exe"]) {
      const r = await app.eval(`window.__TAURI_INTERNALS__.invoke("open_external", { url: ${JSON.stringify(bad)} }).then(() => "ok", (e) => "FEL: " + e)`);
      assert.match(r, /FEL: Ogiltig webbadress/, bad);
    }
    await shot(app, "data-installningar.png");
    await app.click("[data-testid=theme-light]");
    assert.equal(await app.eval(`document.documentElement.dataset.theme`), "light");
    await shot(app, "data-installningar-ljus.png");
    // Nedladdningskatalog sparas.
    const dl = join(app.dir, "nedladdat");
    await app.fill("[data-testid=settings-download]", dl);
    await app.click("[data-testid=settings-download-save]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("settings_info").then(i => i.downloadDirCustom === ${JSON.stringify(dl)})`);

    // Redigeraren för en SSH-anslutning med alla sektioner, ljust och mörkt.
    await newConnection(app, { name: "core-sw01", host: "10.20.0.1", user: "netadmin" });
    await shot(app, "data-editor-ssh-ljus.png");
    await app.click(`button[aria-label="Byt tema"]`);
    await save(app, "core-sw01");
    await app.waitForElement(`${E}[data-testid=item-info] section`);
    await shot(app, "data-editor-ssh-mork.png");
    await app.click("[data-testid=env-switch]");
    await app.waitForElement("text=Rocket-databas (SQL Server)…");
    await shot(app, "data-miljomeny.png");
    await app.key("Escape");
    await app.click(`${E}[data-testid=proto-Rdp]`);
    await shot(app, "data-editor-rdp.png");
  });
});

test("uppdateringar: automatisk sökning och nedladdning frågar Installera nu/Senare; manuell sökning, kontrollsumma", async (t) => {
  // En lokal server i stället för GitHub (REMOTISH_UPDATE_URL); installationen startas aldrig.
  const payload = Buffer.from("MZ" + "remotish-update-test".repeat(5000));
  const sha = createHash("sha256").update(payload).digest("hex");
  let release = { tag: "v99.0.0", digest: `sha256:${sha}` };
  const srv = http.createServer((req, res) => {
    const port = srv.address().port;
    if (req.url === "/latest") {
      const name = `Remotish_${release.tag.slice(1)}_x64-setup.exe`;
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({
        tag_name: release.tag, body: "Nytt", html_url: `http://127.0.0.1:${port}/page`, draft: false, prerelease: false,
        assets: [
          { name: `Remotish_${release.tag.slice(1)}_x64_en-US.msi`, browser_download_url: `http://127.0.0.1:${port}/msi`, size: 1 },
          { name, browser_download_url: `http://127.0.0.1:${port}/setup`, size: payload.length, digest: release.digest },
        ],
      }));
    } else if (req.url === "/setup") {
      res.end(payload);
    } else {
      res.statusCode = 404;
      res.end();
    }
  });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  try {
    await withApp(t, { env: { REMOTISH_UPDATE_URL: `http://127.0.0.1:${srv.address().port}/latest` } }, async (app) => {
      await app.click(`button[aria-label="Inställningar"]`);
      await app.waitForElement("[data-testid=update-auto]");
      assert.equal(await app.eval(`document.querySelector("[data-testid=update-auto]").checked`), false, "av som standard");

      // Automatisk uppdatering: söker direkt, laddar ner och frågar.
      await app.click("[data-testid=update-auto]");
      await app.waitForElement("[data-testid=update-prompt]", 20000);
      assert.match(await app.eval(`document.querySelector("[data-testid=update-prompt]").textContent`), /Remotish 99\.0\.0 är klar att installera/);
      assert.ok(await app.eval(`!!document.querySelector("[data-testid=update-install-now]")`));
      assert.deepEqual(JSON.parse(readFileSync(join(app.dir, "update.json"), "utf8")), { auto: true });
      const file = join(app.dir, "updates", "Remotish_99.0.0_x64-setup.exe");
      assert.ok(readFileSync(file).equals(payload), "installationsprogrammet är nedladdat");
      assert.ok(await app.waitFor(`document.querySelector("[data-testid=update-install]")`), "Installera nu i inställningarna");

      // Senare: frågan försvinner.
      await app.click("[data-testid=update-later]");
      await app.waitFor(`!document.querySelector("[data-testid=update-prompt]")`);

      // Manuell sökning hittar en nyare version; fel kontrollsumma ger ett fel och ingen fil.
      release = { tag: "v99.0.1", digest: `sha256:${"0".repeat(64)}` };
      await app.click("[data-testid=update-auto]");
      await app.waitFor(`document.querySelector("[data-testid=update-auto]")?.checked === false`);
      await app.eval(`window.__TAURI_INTERNALS__.invoke("update_check")`);
      await app.waitFor(`document.querySelector("[data-testid=update-status]")?.textContent.includes("99.0.1")`);
      await app.click("[data-testid=update-download]");
      const err = await app.waitFor(`document.querySelector("[data-testid=update-error]")?.textContent`, 20000);
      assert.match(err, /kontrollsumma/);
      assert.ok(!existsSync(join(app.dir, "updates", "Remotish_99.0.1_x64-setup.exe")));
      assert.ok(!existsSync(join(app.dir, "updates", "Remotish_99.0.1_x64-setup.part")));

      // Samma version som appen: ingen uppdatering.
      release = { tag: `v${(await app.invoke("app_info")).version}`, digest: null };
      const s = await app.invoke("update_check");
      assert.equal(s.available, null);
    });
  } finally {
    srv.close();
  }
});

test("uppdateringar för hela datorn: bara en lokal administratör får dem nedladdade och frågan om installation", async (t) => {
  // REMOTISH_UPDATE_MANAGED=1: installerat för alla användare; REMOTISH_UPDATE_ADMIN styr om användaren är administratör.
  const payload = Buffer.from("MZ" + "remotish-managed-test".repeat(2000));
  const sha = createHash("sha256").update(payload).digest("hex");
  const hits = [];
  const srv = http.createServer((req, res) => {
    hits.push(req.url);
    const port = srv.address().port;
    if (req.url === "/latest") {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({
        tag_name: "v99.0.0", body: "", html_url: `http://127.0.0.1:${port}/page`, draft: false, prerelease: false,
        assets: [{ name: "Remotish_99.0.0_x64-setup.exe", browser_download_url: `http://127.0.0.1:${port}/setup`, size: payload.length, digest: `sha256:${sha}` }],
      }));
    } else if (req.url === "/setup") {
      res.end(payload);
    } else {
      res.statusCode = 404;
      res.end();
    }
  });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${srv.address().port}/latest`;
  const managedText = `document.querySelector("[data-testid=update-managed]")?.textContent ?? ""`;
  try {
    // Ingen administratör: automatisk uppdatering går inte att slå på och inget laddas ner eller frågas.
    await withApp(t, { env: { REMOTISH_UPDATE_URL: url, REMOTISH_UPDATE_MANAGED: "1", REMOTISH_UPDATE_ADMIN: "0" } }, async (app) => {
      await app.click(`button[aria-label="Inställningar"]`);
      await app.waitForElement("[data-testid=update-auto]");
      assert.equal(await app.eval(`document.querySelector("[data-testid=update-auto]").disabled`), true, "kryssrutan är avstängd");
      assert.match(await app.eval(managedText), /uppdateras av en lokal administratör/);
      const s = await app.invoke("update_set_auto", { auto: true });
      assert.equal(s.canInstall, false);
      await sleep(1500);
      assert.equal(await app.eval(`!!document.querySelector("[data-testid=update-prompt]")`), false, "ingen fråga");
      assert.ok(!hits.includes("/setup"), "ingen nedladdning");
      // Manuell sökning visar den nya versionen men inga knappar för nedladdning eller installation.
      await app.click("[data-testid=update-check]");
      await app.waitFor(`document.querySelector("[data-testid=update-status]")?.textContent.includes("99.0.0")`);
      assert.equal(await app.eval(`!!document.querySelector("[data-testid=update-download], [data-testid=update-install]")`), false);
      const err = await app.eval(`window.__TAURI_INTERNALS__.invoke("update_download").then(() => "", (e) => String(e))`);
      assert.match(err, /lokal administratör/);
      assert.ok(!hits.includes("/setup"), "ingen nedladdning");
    });

    // Lokal administratör: som en installation för bara användaren, men Windows frågar om behörighet.
    await withApp(t, { env: { REMOTISH_UPDATE_URL: url, REMOTISH_UPDATE_MANAGED: "1", REMOTISH_UPDATE_ADMIN: "1" } }, async (app) => {
      await app.click(`button[aria-label="Inställningar"]`);
      await app.waitForElement("[data-testid=update-auto]");
      assert.equal(await app.eval(`document.querySelector("[data-testid=update-auto]").disabled`), false);
      assert.match(await app.eval(managedText), /Du är lokal administratör/);
      await app.click("[data-testid=update-auto]");
      await app.waitForElement("[data-testid=update-prompt]", 20000);
      assert.ok(hits.includes("/setup"), "nedladdad");
    });
  } finally {
    srv.close();
  }
});

test("delad miljö från installationen: utan svar eller behörighet öppnas den lokala miljön tyst och snabbt", async (t) => {
  // En server som tar emot anslutningen men aldrig svarar (tidsgränsen), och en stängd port.
  const silent = [];
  const hang = net.createServer((c) => {
    silent.push(c);
    c.on("error", () => {});
  });
  await new Promise((r) => hang.listen(0, "127.0.0.1", r));
  const closed = await new Promise((r) => {
    const s = net.createServer();
    s.listen(0, "127.0.0.1", () => {
      const p = s.address().port;
      s.close(() => r(p));
    });
  });
  try {
    for (const [what, port, re] of [
      ["tidsgräns", hang.address().port, /svarade inte inom 5 sekunder/],
      ["stängd port", closed, /kunde inte öppnas/],
    ]) {
      const dataDir = tmp();
      mkdirSync(join(dataDir, "machine"), { recursive: true });
      // Som installationsprogrammet skriver den (WriteINIStr).
      writeFileSync(join(dataDir, "machine", "shared-environment.ini"), `[SharedEnvironment]\r\nServer=127.0.0.1,${port}\r\nDatabase=RocketDb\r\nTrustServerCertificate=1\r\n`);
      const started = Date.now();
      await withApp(t, { dataDir }, async (app) => {
        const status = await app.waitFor(
          `window.__TAURI_INTERNALS__.invoke("app_info").then(i => i.status.includes("Den delade miljön") ? i.status : null)`,
          20000,
          `statusraden (${what})`,
        );
        assert.match(status, /127\.0\.0\.1,\d+ \/ RocketDb/);
        assert.match(status, /den lokala miljön används/);
        assert.match(status, re, what);
        assert.ok(Date.now() - started < 20000, "inom kort tid");
        const info = await app.invoke("app_info");
        assert.equal(info.backend, "local", "den lokala miljön");
        assert.equal(await app.eval(`document.querySelectorAll("[role=dialog]").length`), 0, "ingen dialog");
      });
      // Ingen senast öppnad miljö sparas: nästa start försöker igen.
      const prefs = existsSync(join(dataDir, "desktop-settings.json")) ? JSON.parse(readFileSync(join(dataDir, "desktop-settings.json"), "utf8")) : {};
      assert.ok(!JSON.stringify(prefs.lastEnvironment ?? null).includes("RocketDb"), what);
      try {
        rmSync(dataDir, { recursive: true, force: true });
      } catch {
        // appen släpper filerna strax efter att den stängts
      }
    }
  } finally {
    for (const c of silent) c.destroy();
    hang.close();
  }
});
