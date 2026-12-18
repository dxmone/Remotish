// Mätningar av svarstider i den riktiga appen (kör i bakgrunden som de andra helhetstesterna):
//   - eko: tid från tangent (xterm.js onData) tills tecknet tolkats i terminalen, lokal cmd-flik
//   - huvudtråd: tur och retur för ett tomt kommando (`remote_detach` utan session), som väntar
//     bakom allt annat som körs på appens huvudtråd (där fönstret också flyttas och ritas)
//   - fjärrskrivbord: tid från tangent tills servern svarat med en ny bild och den ritats på
//     canvasen (VNC-testserver på 127.0.0.1 i 1920×1080; små ytor som vid skrivande och stora som
//     när ett fönster dras). Bildvägen efter sessionen (kodning, webbvy, kvittens) är densamma för
//     RDP.
// Terminalen och huvudtråden mäts i vila och medan en annan flik skriver ut mycket text.
//
// Kör: node --test e2e/perf.test.mjs   (resultaten skrivs som diagnostik; inga gränsvärden utom
// att något mätts, eftersom tiderna beror på datorn)

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { withApp, waitForSession, sleep } from "./harness.mjs";
import { vncServer } from "./vnc-server.mjs";

const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;

function startCmd(app, title) {
  return app.invoke("term_start", {
    title,
    settings: { protocol: "LocalShell", host: "localhost", shell_path: "cmd.exe", shell_args: ["/d", "/q"] },
    password: null,
  });
}

async function waitConnected(app, id) {
  await app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${id})?.connected)`, 20000, `session ${id} ansluten`);
  await app.waitFor(`!!window.__remotishTerms?.[${id}]`, 10000, `terminal ${id} i vyn`);
}

/** Percentiler (ms) ur en lista. */
const summary = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  const p = (q) => +s[Math.min(s.length - 1, Math.floor(q * s.length))].toFixed(1);
  return { n: s.length, p50: p(0.5), p90: p(0.9), p99: p(0.99), max: +s[s.length - 1].toFixed(1) };
};

/** Skriver `n` tecken i terminalen och mäter tiden tills varje eko tolkats. */
function echoLatency(app, id, n) {
  return app.eval(`(async () => {
    const term = window.__remotishTerms[${id}];
    const out = [];
    for (let i = 0; i < ${n}; i++) {
      const ch = "abcdefghij"[i % 10];
      const got = new Promise((res) => {
        const d = term.onWriteParsed(() => { d.dispose(); res(); });
      });
      const t0 = performance.now();
      term.input(ch, true);
      await Promise.race([got, new Promise((r) => setTimeout(r, 2000))]);
      out.push(performance.now() - t0);
      await new Promise((r) => setTimeout(r, 15 + Math.random() * 25));
      // Töm raden ibland så att cmd inte får en jätterad.
      if (i % 20 === 19) { term.input("\\x1b", true); await new Promise((r) => setTimeout(r, 50)); }
    }
    term.input("\\x1b", true);
    return out;
  })()`);
}

/** Tur och retur för ett tomt kommando, `n` gånger med lite mellanrum. */
function mainThreadRtt(app, n) {
  return app.eval(`(async () => {
    const out = [];
    for (let i = 0; i < ${n}; i++) {
      const t0 = performance.now();
      await window.__TAURI_INTERNALS__.invoke("remote_detach", { id: 0 });
      out.push(performance.now() - t0);
      await new Promise((r) => setTimeout(r, 5 + Math.random() * 10));
    }
    return out;
  })()`);
}

test("prestanda: eko i terminalen och huvudtrådens svarstid, i vila och under last", async (t) => {
  await withApp(t, OPTS, async (app) => {
    const a = await startCmd(app, "Mät A");
    await waitConnected(app, a);
    await sleep(1500);

    const idleEcho = summary(await echoLatency(app, a, 60));
    const idleRtt = summary(await mainThreadRtt(app, 200));
    t.diagnostic(`vila: eko ${JSON.stringify(idleEcho)}`);
    t.diagnostic(`vila: huvudtråd ${JSON.stringify(idleRtt)}`);

    // Last: en andra flik skriver ut text så fort cmd hinner.
    const b = await startCmd(app, "Mät B (last)");
    await waitConnected(app, b);
    await app.eval(`window.__remotishTerms[${b}].input("for /L %i in (1,1,2000000) do @echo rad %i med lite text for att fylla skarmen\\r", true)`);
    await sleep(1500);
    // Den första fliken ska synas (som när man skriver i en flik medan en annan arbetar).
    await app.eval(`(() => { const p = document.querySelector('[data-testid=terminal-tab][data-session="${a}"]').closest('[data-testid=pane]'); const tabs = [...document.querySelectorAll('[data-testid=tab]')]; const panes = [...document.querySelectorAll('[data-testid=pane]')]; tabs[panes.indexOf(p)].click(); })()`);
    await sleep(500);
    const loadEcho = summary(await echoLatency(app, a, 60));
    const loadRtt = summary(await mainThreadRtt(app, 200));
    t.diagnostic(`last: eko ${JSON.stringify(loadEcho)}`);
    t.diagnostic(`last: huvudtråd ${JSON.stringify(loadRtt)}`);
    await app.eval(`window.__remotishTerms[${b}].input("\\x03", true)`);

    assert.ok(idleEcho.n > 0 && loadEcho.n > 0);
  });
});

/** Tangent i fjärrskrivbordet → tid tills bilden kommit fram till webbvyn och tills den ritats. */
function frameLatency(app, id, n) {
  return app.eval(`(async () => {
    const r = window.__remotishRemote[${id}];
    const arrived = [], drawn = [], abs = [];
    const clock = (t) => performance.timeOrigin + t;
    for (let i = 0; i < ${n}; i++) {
      const before = r.stats().frames;
      const t0 = performance.now();
      window.__TAURI_INTERNALS__.invoke("remote_input", { id: ${id}, events: [{ t: "text", text: "a" }] });
      while (r.stats().frames === before && performance.now() - t0 < 3000) await new Promise((res) => setTimeout(res, 1));
      const s = r.stats();
      const b = await window.__TAURI_INTERNALS__.invoke("remote_stats", { id: ${id} });
      arrived.push(s.lastArrival - t0);
      drawn.push(s.lastDrawn - t0);
      abs.push({ t0: clock(t0), arrived: clock(s.lastArrival), encodeStart: b.lastEncodeStartMs, sent: b.lastSentMs });
      await new Promise((res) => setTimeout(res, 30 + Math.random() * 40));
    }
    return { arrived, drawn, abs };
  })()`);
}

for (const [name, echo] of [
  ["skrivande (200×40, fönsterinnehåll)", { w: 200, h: 40, kind: "ui" }],
  ["fönster dras (900×600, fönsterinnehåll)", { w: 900, h: 600, kind: "ui" }],
  ["helskärm (1920×1080, fönsterinnehåll)", { w: 1920, h: 1080, kind: "ui" }],
  ["fönster dras (900×600, foto)", { w: 900, h: 600, kind: "photo" }],
]) {
  test(`prestanda: fjärrskrivbord, ${name}`, async (t) => {
    const vnc = await vncServer({ width: 1920, height: 1080, echo });
    t.after(() => vnc.close());
    await withApp(t, OPTS, async (app) => {
      await app.key("k", { ctrl: true });
      await app.waitForElement("[data-testid=palette-input]");
      await app.fill("[data-testid=palette-input]", `vnc://127.0.0.1:${vnc.port}`);
      await app.key("Enter");
      await app.waitForElement("[data-testid=password-input]");
      await app.fill("[data-testid=password-input]", "x");
      await app.click("[data-testid=password-ok]");
      const s = await waitForSession(app, "s => s.connected && s.protocol === 'Vnc'");
      await app.waitFor(`window.__remotishRemote?.[${s.id}]?.stats()?.frames > 0`, 15000, "första bilden");
      await sleep(1000);
      const m = await frameLatency(app, s.id, 30);
      const lat = summary(m.drawn);
      const backend = await app.invoke("remote_stats", { id: s.id });
      const view = await app.eval(`window.__remotishRemote[${s.id}].stats()`);
      t.diagnostic(`${name}: tangent → ritad bild ${JSON.stringify(lat)}`);
      t.diagnostic(`  tangent → framme i webbvyn ${JSON.stringify(summary(m.arrived))}`);
      // Servern svarar på varje nedtryckning; de sista 30 svaren hör till mätningen.
      const ts = vnc.echoTimes.slice(-m.abs.length);
      if (ts.length === m.abs.length) {
        t.diagnostic(`  vyn → servern ${JSON.stringify(summary(ts.map((x, i) => x.key - m.abs[i].t0)))}`);
        t.diagnostic(`  servern skriver ${JSON.stringify(summary(ts.map((x) => x.written - x.key)))}`);
        t.diagnostic(`  skrivet → kodning börjar ${JSON.stringify(summary(ts.map((x, i) => m.abs[i].encodeStart - x.written)))}`);
        t.diagnostic(`  kodning börjar → skickat ${JSON.stringify(summary(m.abs.map((x) => x.sent - x.encodeStart)))}`);
        t.diagnostic(`  skickat → framme i webbvyn ${JSON.stringify(summary(m.abs.map((x) => x.arrived - x.sent)))}`);
      }
      t.diagnostic(`  kodning snitt ${(backend.encodeUs / Math.max(1, backend.messages) / 1000).toFixed(1)} ms (max ${(backend.maxEncodeUs / 1000).toFixed(1)}), ritning snitt ${(view.drawMs / Math.max(1, view.frames)).toFixed(1)} ms (max ${view.maxDrawMs.toFixed(1)}), ${backend.messages} meddelanden, ${(backend.bytes / 1e6).toFixed(1)} MB, png ${backend.pngRects} jpeg ${backend.jpegRects} rå ${backend.rawRects}`);
      assert.ok(vnc.keys.length > 0, "tangenterna når servern");
      assert.ok(lat.p50 < 2000, "servern svarar med nya bilder");
    });
  });
}

// ---------- RDP mot xrdp i Docker (REMOTISH_TEST_RDP="värd,port,användare,lösenord") ----------

/** Kör ett skalskript i xrdp-containerns X-session. */
function xrdpRun(container, user, script) {
  const env = "export DISPLAY=:$(ls /tmp/.X11-unix | sed 's/X//' | sort -n | tail -1)";
  return execFileSync("docker", ["exec", "-u", user, container, "sh", "-c", `${env}; ${script}`], { encoding: "utf8", timeout: 60000, windowsHide: true });
}

/** Inmatning → tid tills bilden ritats; `step(i)` ger händelserna för steg i. */
function inputLatency(app, id, n, stepJs) {
  return app.eval(`(async () => {
    const r = window.__remotishRemote[${id}];
    const step = ${stepJs};
    const drawn = [], first = [];
    for (let i = 0; i < ${n}; i++) {
      const before = r.stats().frames;
      const t0 = performance.now();
      window.__TAURI_INTERNALS__.invoke("remote_input", { id: ${id}, events: step(i) });
      while (r.stats().frames === before && performance.now() - t0 < 2000) await new Promise((res) => setTimeout(res, 1));
      first.push(r.stats().lastDrawn - t0);
      // Servern kan dela upp svaret i flera bilder: vänta tills det varit tyst en stund.
      let last = r.stats().frames;
      for (;;) {
        await new Promise((res) => setTimeout(res, 25));
        const now = r.stats().frames;
        if (now === last) break;
        last = now;
      }
      drawn.push(r.stats().lastDrawn - t0);
      await new Promise((res) => setTimeout(res, 40 + Math.random() * 40));
    }
    return { drawn, first };
  })()`);
}

test("prestanda: RDP (xrdp), skriva i en terminal och dra ett fönster", async (t) => {
  const srv = process.env.REMOTISH_TEST_RDP?.split(",");
  if (!srv) return t.skip("REMOTISH_TEST_RDP saknas");
  const [host, port, user, password] = srv;
  const container = process.env.REMOTISH_TEST_RDP_CONTAINER ?? "remotish-rdp";
  await withApp(t, OPTS, async (app) => {
    await app.key("k", { ctrl: true });
    await app.waitForElement("[data-testid=palette-input]");
    await app.fill("[data-testid=palette-input]", `rdp://${user}@${host}:${port}`);
    await app.key("Enter");
    await app.waitForElement("[data-testid=password-input]");
    await app.fill("[data-testid=password-user]", user);
    await app.fill("[data-testid=password-input]", password);
    await app.click("[data-testid=password-ok]");
    const s = await waitForSession(app, "s => s.kind === 'remote' && s.connected", 40000);
    await app.waitFor(`window.__remotishRemote?.[${s.id}]?.stats()?.frames > 0`, 30000, "första bilden");
    await sleep(2000);
    xrdpRun(container, user, "pkill -f remotish-perf-ter[m] || true");
    xrdpRun(container, user, "(xfce4-terminal --disable-server --title=remotish-perf-term --geometry=80x24+200+150 >/dev/null 2>&1 &); timeout 15 xdotool search --sync --name remotish-perf-term windowactivate --sync >/dev/null 2>&1");
    await sleep(1500);
    await app.eval(`window.__remotishRemote[${s.id}].canvas.focus()`);

    const tm = await inputLatency(app, s.id, 40, `(i) => [{ t: "text", text: "abcdefghij"[i % 10] }]`);
    const typing = summary(tm.drawn);
    t.diagnostic(`RDP skriva: tangent → första bilden ${JSON.stringify(summary(tm.first))}, hela svaret ${JSON.stringify(typing)}`);

    // Dra terminalen i titelraden: tryck, sedan 30 steg om 15 bildpunkter.
    const geo = xrdpRun(container, user, "xdotool search --name remotish-perf-term getwindowgeometry --shell | head -5");
    const v = Object.fromEntries(geo.trim().split("\n").map((l) => l.split("=")));
    const x0 = +v.X + 100, y0 = +v.Y - 12;
    await app.invoke("remote_input", { id: s.id, events: [{ t: "move", x: x0, y: y0 }, { t: "button", button: 0, down: true }] });
    await sleep(300);
    const dm = await inputLatency(app, s.id, 30, `(i) => [{ t: "move", x: ${x0} + (i + 1) * 15, y: ${y0} + (i + 1) * 5 }]`);
    const drag = summary(dm.drawn);
    await app.invoke("remote_input", { id: s.id, events: [{ t: "button", button: 0, down: false }] });
    t.diagnostic(`RDP dra fönster: musrörelse → första bilden ${JSON.stringify(summary(dm.first))}, hela svaret ${JSON.stringify(drag)}`);
    const backend = await app.invoke("remote_stats", { id: s.id });
    const view = await app.eval(`window.__remotishRemote[${s.id}].stats()`);
    t.diagnostic(`  kodning snitt ${(backend.encodeUs / Math.max(1, backend.messages) / 1000).toFixed(1)} ms, ritning snitt ${(view.drawMs / Math.max(1, view.frames)).toFixed(1)} ms, ${backend.messages} meddelanden`);
    xrdpRun(container, user, "pkill -f remotish-perf-ter[m] || true");
    assert.ok(typing.n > 0 && drag.n > 0);
  });
});
