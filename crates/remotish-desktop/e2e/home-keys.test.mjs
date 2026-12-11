// Startsidans lista över senast anslutna och Ctrl+K i ett fjärrskrivbord (inställningen
// "Ctrl+K öppnar sökningen även i fjärrskrivbord"). Fjärrskrivbordet är en liten VNC-server på
// 127.0.0.1 (e2e/vnc-server.mjs), så inga externa servrar behövs.
import { test } from "node:test";
import assert from "node:assert/strict";
import net from "node:net";
import { withApp, waitForSession, sleep } from "./harness.mjs";
import { vncServer } from "./vnc-server.mjs";

const KEYSYM_K = 0x6b;
const KEYSYM_CTRL = 0xffe3;
const paletteOpen = `!!document.querySelector("[data-testid=palette-input]")`;
const canvasFocused = `document.activeElement?.tagName === "CANVAS"`;

test("Ctrl+K i ett fjärrskrivbord öppnar sökningen; med inställningen av går tangenterna till fjärrdatorn", async (t) => {
  const vnc = await vncServer();
  t.after(() => vnc.close());
  await withApp(t, async (app) => {
    await app.key("k", { ctrl: true });
    await app.waitForElement("[data-testid=palette-input]");
    await app.fill("[data-testid=palette-input]", `vnc://127.0.0.1:${vnc.port}`);
    await app.key("Enter");
    await app.waitForElement("[data-testid=password-input]");
    await app.fill("[data-testid=password-input]", "x");
    await app.click("[data-testid=password-ok]");
    const s = await waitForSession(app, "s => s.connected && s.protocol === 'Vnc'");
    await app.waitFor(canvasFocused, 15000, "fjärrskrivbordet har tangentbordet");

    // Standard: sökningen öppnas och varken Ctrl eller K når fjärrdatorn.
    await app.key("k", { ctrl: true });
    await app.waitFor(paletteOpen, 5000, "sökningen öppnas från fjärrskrivbordet");
    await sleep(300);
    assert.deepEqual(vnc.keys.filter((k) => k.keysym === KEYSYM_K || k.keysym === KEYSYM_CTRL), [], "inga tangenter till fjärrdatorn");
    await app.key("Escape");
    await app.waitFor(`!${paletteOpen}`);

    // Inställningen av: Ctrl+K skickas till fjärrdatorn och sökningen öppnas inte.
    await app.click(`button[aria-label="Inställningar"]`);
    await app.waitForElement("[data-testid=pref-palette-in-remote]");
    assert.equal(await app.eval(`document.querySelector("[data-testid=pref-palette-in-remote]").checked`), true);
    await app.click("[data-testid=pref-palette-in-remote]");
    assert.equal(await app.eval(`localStorage.getItem("remotish-palette-in-remote")`), "0");
    await app.click(`[data-testid=tab][data-session="${s.id}"]`);
    await app.waitFor(canvasFocused, 10000, "fjärrskrivbordet har tangentbordet igen");
    await app.key("k", { ctrl: true });
    const deadline = Date.now() + 5000;
    while (!vnc.keys.some((k) => k.keysym === KEYSYM_K && k.down) && Date.now() < deadline) await sleep(100);
    assert.ok(vnc.keys.some((k) => k.keysym === KEYSYM_K && k.down), `K skickas: ${JSON.stringify(vnc.keys)}`);
    assert.ok(vnc.keys.some((k) => k.keysym === KEYSYM_CTRL && k.down), "Ctrl skickas");
    assert.equal(await app.eval(paletteOpen), false, "sökningen öppnas inte");
  });
});

test("startsidan visar de senast anslutna anslutningarna, senaste först", async (t) => {
  const tcp = net.createServer((c) => c.on("error", () => {}));
  await new Promise((r) => tcp.listen(0, "127.0.0.1", r));
  t.after(() => tcp.close());
  await withApp(t, async (app) => {
    const tree = await app.invoke("tree_get");
    const conns = tree.find((n) => n.kind === "folder-connections").id;
    const save = (name) =>
      app.invoke("item_save", { request: { kind: "connection", id: null, parent: conns, name, description: "", externalId: null, settings: { protocol: "Raw", host: "127.0.0.1", port: tcp.address().port } } });
    const a = await save("aaa-först");
    const b = await save("bbb-sedan");
    await save("ccc-aldrig");
    await app.waitForElement("[data-testid=home-recent-empty]");

    const names = `[...document.querySelectorAll("[data-testid=home-recent] .card-name")].map(e => e.textContent)`;
    for (const id of [a, b]) {
      assert.equal(await app.invoke("connect", { id, protocol: null }), null);
      await waitForSession(app, `s => s.connection === "${id}"`);
    }
    await app.click(`[data-testid=tab][data-key=home]`);
    await app.waitFor(`JSON.stringify(${names}) === JSON.stringify(["bbb-sedan", "aaa-först"])`, 10000, "senast anslutna, senaste först");

    // Samma anslutning igen flyttas först, utan dubbletter.
    assert.equal(await app.invoke("connect", { id: a, protocol: null }), null);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.filter(s => s.connection === "${a}").length === 2)`);
    await app.click(`[data-testid=tab][data-key=home]`);
    await app.waitFor(`JSON.stringify(${names}) === JSON.stringify(["aaa-först", "bbb-sedan"])`, 10000, "senast använda först");
  });
});
