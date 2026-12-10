// Filöverföring: anslut med FTP från sidan Filöverföring (en lokal testserver, ftp-server.mjs),
// den här datorns filer i vänster panel, skicka filer och mappar till servern och ladda ned en
// mapp till den lokala panelens mapp. SFTP mot en riktig server finns i ssh-advanced/terminal-testerna.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withApp } from "./harness.mjs";
import { ftpServer } from "./ftp-server.mjs";

const entries = (sel) => `[...document.querySelectorAll("[data-testid=${sel}]")].map(e => e.dataset.name)`;

test("FTP: anslut från Filöverföring, skicka filer och mappar från den här datorn och ladda ned en mapp", async (t) => {
  const remote = mkdtempSync(join(tmpdir(), "remotish-ftp-srv-"));
  const local = mkdtempSync(join(tmpdir(), "remotish-ftp-lokal-"));
  writeFileSync(join(remote, "hej.txt"), "hej från servern");
  mkdirSync(join(remote, "serverlogg"));
  writeFileSync(join(remote, "serverlogg", "a.log"), "rad 1\nrad 2\n");
  writeFileSync(join(local, "upp.txt"), "uppladdad");
  mkdirSync(join(local, "lokalmapp", "under"), { recursive: true });
  writeFileSync(join(local, "lokalmapp", "under", "b.bin"), Buffer.alloc(300000, 7));
  const ftp = await ftpServer(remote);
  try {
    await withApp(t, async (app) => {
      await app.click(`button[aria-label="Filöverföring"]`);
      await app.waitForElement("[data-testid=transfer-connect]");
      await app.click("[data-testid=transfer-source-manual]");
      await app.fill("[data-testid=transfer-proto]", "ftp");
      await app.fill("[data-testid=transfer-host]", "127.0.0.1");
      await app.fill("[data-testid=transfer-port]", String(ftp.port));
      await app.fill("[data-testid=transfer-user]", "test");
      await app.fill("[data-testid=transfer-password]", "hemligt");
      await app.click("[data-testid=transfer-connect-btn]");

      // Fliken: servern till höger, den här datorn till vänster.
      await app.waitFor(`${entries("sftp-entry")}.includes("hej.txt")`, 20000, "serverns filer");
      assert.deepEqual(await app.eval(entries("sftp-entry")), ["serverlogg", "hej.txt"], "mappar först");
      assert.equal(await app.eval(`document.querySelector("[data-testid=sftp-protocol]")?.textContent`), "FTP");
      assert.ok(!ftp.log.some((l) => l.includes("hemligt")), "lösenordet loggas inte av testservern");
      await app.waitForElement("[data-testid=local-pane]");
      await app.click("[data-testid=local-path]");
      await app.fill("[data-testid=local-path-input]", local);
      await app.eval(`document.querySelector("[data-testid=local-path-input]").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }))`);
      await app.waitFor(`${entries("local-entry")}.join() === "lokalmapp,upp.txt"`, 10000, "den lokala mappen");

      // Skicka en fil och en mapp (med undermapp) till servern.
      await app.click(`[data-testid=local-entry][data-name="upp.txt"]`);
      await app.eval(`document.querySelector('[data-testid=local-entry][data-name="lokalmapp"]').dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true }))`);
      await app.click("[data-testid=local-send]");
      await app.waitFor(`${entries("sftp-entry")}.includes("lokalmapp") && ${entries("sftp-entry")}.includes("upp.txt")`, 20000, "uppladdat");
      await app.waitFor(`(() => { const t = [...document.querySelectorAll("[data-testid=sftp-transfers] .tr")]; return t.length >= 2 && t.every(e => e.classList.contains("done")); })()`, 20000, "överföringarna klara");
      assert.equal(readFileSync(join(remote, "upp.txt"), "utf8"), "uppladdad");
      assert.equal(readFileSync(join(remote, "lokalmapp", "under", "b.bin")).length, 300000, "mappen med undermapp");

      // Ladda ned en mapp från servern till den lokala panelens mapp.
      await app.click(`[data-testid=sftp-entry][data-name="serverlogg"]`);
      await app.click("[data-testid=sftp-download]");
      await app.waitFor(`${entries("local-entry")}.includes("serverlogg")`, 20000, "nedladdat syns i den lokala panelen");
      assert.equal(readFileSync(join(local, "serverlogg", "a.log"), "utf8"), "rad 1\nrad 2\n");

      // Den lokala panelen kan döljas (nedladdning går då till nedladdningsmappen).
      await app.click("[data-testid=sftp-toggle-local]");
      await app.waitFor(`!document.querySelector("[data-testid=local-pane]")`);
      await app.click("[data-testid=sftp-toggle-local]");
      await app.waitForElement("[data-testid=local-pane]");
    });
  } finally {
    ftp.close();
    for (const d of [remote, local]) {
      try {
        rmSync(d, { recursive: true, force: true });
      } catch {
        // lämnas i temp
      }
    }
  }
});

test("FTP: fel lösenord ger ett tydligt fel och ingen flik som hänger", async (t) => {
  const remote = mkdtempSync(join(tmpdir(), "remotish-ftp-srv-"));
  const ftp = await ftpServer(remote);
  try {
    await withApp(t, async (app) => {
      await app.click(`button[aria-label="Filöverföring"]`);
      await app.click("[data-testid=transfer-source-manual]");
      await app.fill("[data-testid=transfer-proto]", "ftp");
      await app.fill("[data-testid=transfer-host]", "127.0.0.1");
      await app.fill("[data-testid=transfer-port]", String(ftp.port));
      await app.fill("[data-testid=transfer-user]", "test");
      await app.fill("[data-testid=transfer-password]", "fel");
      await app.click("[data-testid=transfer-connect-btn]");
      const status = await app.waitFor(`document.querySelector("[data-testid=sftp-tab] .center")?.textContent.includes("Kunde inte ansluta") && document.querySelector("[data-testid=sftp-tab]").textContent`, 20000, "felet");
      assert.match(status, /Inloggningen misslyckades/);
      assert.equal(existsSync(join(remote, "x")), false);
    });
  } finally {
    ftp.close();
  }
});
