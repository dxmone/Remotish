// Grundflöden i det nya gränssnittet: start, träd, kommandopalett, lokal terminal, tema.
import { test } from "node:test";
import assert from "node:assert/strict";
import { withApp, waitForSession } from "./harness.mjs";

const treeTexts = `[...document.querySelectorAll("[data-testid=tree-item] .text")].map(e => e.textContent.trim())`;

test("startsidan och anslutningsträdet visas", async (t) => {
  await withApp(t, async (app) => {
    const roots = await app.eval(treeTexts);
    assert.ok(roots.includes("Anslutningar"), `rotmappar: ${roots}`);
    assert.ok(roots.includes("Inloggningsuppgifter"));
    await app.waitForElement("[data-testid=home-quick]");
  });
});

test("ny mapp, byt namn och ta bort via snabbmenyn", async (t) => {
  await withApp(t, async (app) => {
    await app.contextmenu(`[data-testid=tree-item][data-kind=folder-connections]`);
    await app.click("text=Ny mapp");
    await app.fill("[data-testid=prompt-input]", "Nätverk");
    await app.click("[data-testid=prompt-ok]");
    await app.waitFor(`${treeTexts}.includes("Nätverk")`);

    await app.contextmenu(`text=Nätverk`);
    await app.click("text=Byt namn");
    await app.fill("[data-testid=prompt-input]", "Switchar");
    await app.click("[data-testid=prompt-ok]");
    await app.waitFor(`${treeTexts}.includes("Switchar")`);

    // Sparat i miljön: backenden har mappen.
    const tree = await app.invoke("tree_get");
    const conns = tree.find((n) => n.kind === "folder-connections");
    assert.ok(conns.children.some((c) => c.text === "Switchar"));

    await app.contextmenu(`text=Switchar`);
    await app.click("text=Ta bort");
    await app.click("[data-testid=prompt-ok]");
    await app.waitFor(`!${treeTexts}.includes("Switchar")`);
  });
});

test("kommandopaletten snabbansluter till ett lokalt skal och terminalen tar emot tangenter", async (t) => {
  await withApp(t, async (app) => {
    await app.key("k", { ctrl: true });
    await app.waitForElement("[data-testid=palette-input]");
    await app.fill("[data-testid=palette-input]", "cmd");
    await app.key("Enter");
    const s = await waitForSession(app);
    assert.equal(s.protocol, "LocalShell");
    // Fokus ligger i terminalen; skriv som en användare.
    await app.waitFor(`document.activeElement?.classList.contains("xterm-helper-textarea")`, 5000, "terminalen får fokus");
    await app.type("echo REMOTISH_%COMPUTERNAME:~0,0%E2E");
    await app.key("Enter");
    await app.waitForTerm(s.id, "REMOTISH_E2E");
    const backend = await app.invoke("term_screen", { id: s.id });
    assert.ok(backend.includes("REMOTISH_E2E"), "backendens emulator ser samma utdata");

    // Fliken stängs och sessionen avslutas.
    await app.click(`[data-testid=tab][data-view=terminal] .tab-close`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => l.length === 0)`);
  });
});

test("temat byts och sparas", async (t) => {
  await withApp(t, async (app) => {
    assert.equal(await app.eval(`document.documentElement.dataset.theme`), "dark");
    await app.click(`button[aria-label="Byt tema"]`);
    assert.equal(await app.eval(`document.documentElement.dataset.theme`), "light");
    assert.equal(await app.eval(`localStorage.getItem("remotish-theme")`), "light");
  });
});
