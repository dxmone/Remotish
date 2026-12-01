// Anslutningsflöden som går via bakgrundsarbete eller användaren:
//  - program före anslutning som väntar tills det avslutats (gränssnittet ska inte frysa),
//  - skript som ansluter till en sparad anslutning som kräver lösenord (användaren tillfrågas).
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, existsSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withApp, needServer, sleep, waitForSession } from "./harness.mjs";

const logText = (view) => view.log.map((l) => `${l.script}: ${l.text}`).join("\n");

async function roots(app) {
  const tree = await app.invoke("tree_get");
  return {
    conns: tree.find((n) => n.kind === "folder-connections").id,
    apps: tree.find((n) => n.kind === "folder-applications").id,
  };
}

test("program före anslutning som väntar: gränssnittet svarar under tiden och sessionen startar efteråt", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "remotish-prestart-"));
  const marker = join(dir, "klar.txt");
  await withApp(t, async (app) => {
    const { conns, apps } = await roots(app);
    // Ett program som tar ~3 s och sedan skriver en markör; anslutningen ska vänta på det.
    const pre = await app.invoke("item_save", {
      request: {
        kind: "application",
        id: null,
        parent: apps,
        name: "Långsamt",
        description: "",
        externalId: null,
        settings: { Filename: "cmd.exe", Arguments: `/c ping -n 4 127.0.0.1 >nul & echo %Name%> "${marker}"`, WaitForExit: true, MaxWaitTimeExit: 30 },
      },
    });
    const conn = await app.invoke("item_save", {
      request: { kind: "connection", id: null, parent: conns, name: "Efter programmet", description: "", externalId: null, settings: { protocol: "LocalShell", host: "localhost", pre_start_app: pre } },
    });

    const started = Date.now();
    await app.invoke("connect", { id: conn, protocol: null });
    const returned = Date.now() - started;
    assert.ok(returned < 1500, `anslutningskommandot returnerar direkt (tog ${returned} ms)`);

    // Medan programmet kör svarar backenden och gränssnittet; ingen session har startat än.
    const t0 = Date.now();
    await app.invoke("app_info");
    assert.ok(Date.now() - t0 < 500, "backenden svarar medan programmet kör");
    assert.equal((await app.invoke("sessions_list")).length, 0, "sessionen väntar på programmet");
    assert.ok(!existsSync(marker));

    const s = await waitForSession(app, "s => s.connected", 20000);
    assert.ok(existsSync(marker), "sessionen startade först när programmet var klart");
    assert.equal(readFileSync(marker, "utf8").trim(), "Efter programmet");
    assert.ok(Date.now() - started >= 2500, "programmet hann köra klart");
    assert.equal(s.protocol, "LocalShell");
  });
  rmSync(dir, { recursive: true, force: true });
});

const SCRIPT = `# $language = "python3"
# $interface = "1.0"
tab = crt.Session.ConnectInTab('/S "Skriptets SSH"')
tab.Screen.Synchronous = True
tab.Screen.WaitForString("$", 30)
tab.Screen.Send("echo SKRIPT_$((40+2))_OK\\n")
if not tab.Screen.WaitForString("SKRIPT_42_OK", 15):
    raise Exception("inget svar från servern")
`;

test("skript ansluter till sparad anslutning som kräver lösenord: användaren tillfrågas, avbryt ger fel", async (t) => {
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const [host, port, user, password] = ssh;
  const dir = mkdtempSync(join(tmpdir(), "remotish-skriptpw-"));
  const script = join(dir, "anslut.py");
  writeFileSync(script, SCRIPT);
  await withApp(t, async (app) => {
    const { conns } = await roots(app);
    await app.invoke("item_save", {
      request: { kind: "connection", id: null, parent: conns, name: "Skriptets SSH", description: "", externalId: null, settings: { protocol: "Ssh", host, port: Number(port), username: user } },
    });

    // 1) Användaren avbryter lösenordsfrågan: skriptet får ett fel, ingen session startas.
    await app.invoke("script_run_file", { path: script });
    await app.waitForElement("[data-testid=password-input]", 30000);
    await app.click("text=Avbryt");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("scripts_view").then(v => v.running.length === 0)`, 20000, "skriptet avslutas");
    const afterCancel = logText(await app.invoke("scripts_view"));
    assert.match(afterCancel, /Inloggningen avbröts/, afterCancel);
    assert.equal((await app.invoke("sessions_list")).length, 0);

    // 2) Användaren anger lösenordet: skriptet fortsätter i den nya fliken.
    await app.invoke("script_run_file", { path: script });
    await app.waitForElement("[data-testid=password-input]", 30000);
    await app.fill("[data-testid=password-input]", password);
    await app.click("[data-testid=password-ok]");
    const s = await waitForSession(app, "s => s.connected && s.protocol === 'Ssh'", 30000);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("scripts_view").then(v => v.running.length === 0)`, 40000, "skriptet blir klart");
    const log = logText(await app.invoke("scripts_view"));
    assert.match(log, /anslut\.py är klart/, log);
    await sleep(200);
    assert.ok((await app.invoke("term_screen", { id: s.id })).includes("SKRIPT_42_OK"));
  });
  rmSync(dir, { recursive: true, force: true });
});
