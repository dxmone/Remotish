// Grafiska sessioner (VNC och inbäddad RDP) i det nya gränssnittet: lösenordsdialog, bildflöde
// till canvas, inmatning, inspelning, skalning och att fliken avslutar sessionen.
//
// Servrar (hoppas över om de saknas):
//   REMOTISH_TEST_VNC="värd,port,lösenord"            (t.ex. TigerVNC i docker)
//   REMOTISH_TEST_RDP="värd,port,användare,lösenord"  (xrdp)
//   REMOTISH_TEST_RDP_NLA="värd,port,användare,lösenord"
// Urklipps- och tangentbordstesterna läser och sätter fjärrsidans X-urklipp och filer med
// `docker exec` (xclip/xdotool installeras vid behov) i containrarna
//   REMOTISH_TEST_VNC_CONTAINER (standard remotish-vnc) och REMOTISH_TEST_RDP_CONTAINER (remotish-rdp),
// och Windows urklipp med PowerShell (sparas före och återställs efter testet).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { execFileSync } from "node:child_process";
import { withApp, waitForSession, needServer, repoRoot, sleep, requireIntegration, visibleWindow, localClipboard, withLocalClipboard } from "./harness.mjs";

const shots = join(repoRoot, "target", "e2e-screenshots");
mkdirSync(shots, { recursive: true });

/** Canvasens pixlar: storlek och andel som inte är svarta (stickprov var 5:e pixel). */
const canvasInfo = (id) => `(() => {
  const r = window.__remotishRemote?.[${id}];
  if (!r) return null;
  const c = r.canvas;
  if (!c.width) return { w: 0, h: 0, nonBlack: 0 };
  const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
  let nb = 0, n = 0;
  for (let i = 0; i < d.length; i += 4 * 5) { n++; if (d[i] | d[i + 1] | d[i + 2]) nb++; }
  return { w: c.width, h: c.height, nonBlack: nb / n };
})()`;

/** Kontrollsumma för ett område av canvasen (fjärrkoordinater). */
const regionHash = (id, x, y, w, h) => `(() => {
  const c = window.__remotishRemote?.[${id}]?.canvas;
  const d = c.getContext("2d").getImageData(${x}, ${y}, ${w}, ${h}).data;
  let s = 0; for (let i = 0; i < d.length; i++) s = (s * 31 + d[i]) >>> 0;
  return s;
})()`;

/** Sidkoordinat för en fjärrkoordinat (med hänsyn till skalningen). */
async function pagePos(app, id, x, y) {
  return app.eval(`(() => {
    const c = window.__remotishRemote[${id}].canvas;
    const r = c.getBoundingClientRect();
    return { x: r.left + ${x} * r.width / c.width, y: r.top + ${y} * r.height / c.height };
  })()`);
}

/** Läser AVI-huvudet (avih): antal bilder, bredd och höjd. */
function readAvi(path) {
  const data = readFileSync(path);
  assert.equal(data.subarray(0, 4).toString(), "RIFF");
  assert.equal(data.subarray(8, 12).toString(), "AVI ");
  const avih = data.indexOf("avih");
  assert.ok(avih > 0, "avih saknas");
  return { frames: data.readUInt32LE(avih + 24), width: data.readUInt32LE(avih + 40), height: data.readUInt32LE(avih + 44), bytes: data.length };
}

/** Snabbansluter via kommandopaletten och fyller i lösenordsdialogen. */
async function quickConnect(app, address, { user, password }) {
  await app.key("k", { ctrl: true });
  await app.waitForElement("[data-testid=palette-input]");
  await app.fill("[data-testid=palette-input]", address);
  await app.key("Enter");
  await app.waitForElement("[data-testid=password-input]");
  if (user !== undefined) await app.fill("[data-testid=password-user]", user);
  await app.fill("[data-testid=password-input]", password);
  await app.click("[data-testid=password-ok]");
}

/** Väntar tills canvasen visar ett skrivbord (tillräckligt många pixlar som inte är svarta). */
async function waitForDesktop(app, id, timeout = 30000, share = 0.2) {
  return app.waitFor(`(() => { const i = ${canvasInfo(id)}; return i && i.w > 0 && i.nonBlack > ${share} ? i : null; })()`, timeout, "skrivbordet ritas på canvasen");
}

async function perf(app, id) {
  const backend = await app.invoke("remote_stats", { id });
  const view = await app.eval(`window.__remotishRemote[${id}].stats()`);
  return { backend, view };
}

test("VNC: lösenordsdialog, skrivbordet ritas, mus och tangentbord når servern", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_VNC");
  if (!srv) return;
  const [host, port, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `vnc://${host}:${port}`, { password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 20000);
    assert.equal(s.protocol, "Vnc");
    await app.waitForElement(`[data-testid=pane][data-view=remote] [data-testid=remote-canvas]`);
    const info = await waitForDesktop(app, s.id);
    const [fw, fh, nonBlack] = await app.invoke("remote_fb_info", { id: s.id });
    assert.deepEqual([info.w, info.h], [fw, fh], "canvasen har bildbuffertens storlek");
    assert.ok(nonBlack > fw * fh * 0.2, `backendens bild: ${nonBlack} pixlar`);
    await app.screenshot(join(shots, "remote-vnc.png"));

    // Fokus i canvasen efter anslutning.
    await app.waitFor(`document.activeElement?.dataset?.testid === "remote-canvas"`, 5000, "canvasen får fokus");

    // Mus: markören flyttas (servern ritar den i bilden).
    const genBefore = (await app.invoke("remote_fb_info", { id: s.id }))[3];
    const away = await pagePos(app, s.id, Math.round(fw * 0.95), Math.round(fh * 0.5));
    await app.mouse("move", away.x - 20, away.y);
    await app.mouse("move", away.x, away.y);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_fb_info", {id: ${s.id}}).then(f => f[3] > ${genBefore})`, 5000, "musrörelsen ändrar fjärrbilden");
    await sleep(500);

    await menuOpensAndCloses(app, s.id, "remote-vnc-menu.png");

    const stats = await perf(app, s.id);
    t.diagnostic(`VNC ${fw}×${fh}: ${JSON.stringify(stats)}`);
    assert.ok(stats.backend.messages >= 2 && stats.view.frames >= 2);

    // Skalning: 1:1 ger en canvas i verklig storlek.
    await app.click("[data-testid=remote-native]");
    await app.waitFor(`(() => { const c = window.__remotishRemote[${s.id}].canvas; return Math.abs(c.getBoundingClientRect().width - c.width / devicePixelRatio) < 2; })()`, 3000, "1:1-läge");
    await app.click("[data-testid=remote-fit]");

    // Skärmbild till fil (PNG i fjärrskärmens storlek).
    await app.click("[data-testid=remote-screenshot]");
    const shotDir = join(app.dir, "downloads", "Remotish-skärmbilder");
    let png = null;
    for (let i = 0; i < 50 && !png; i++) {
      const f = existsSync(shotDir) ? readdirSync(shotDir).find((n) => n.endsWith(".png")) : null;
      if (f) png = readFileSync(join(shotDir, f));
      else await sleep(100);
    }
    assert.ok(png, "skärmbilden sparades");
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [fw, fh]);

    // Helskärm: riktig musklick (användargest) på knappen; fönstret och vyn går till helskärm.
    const fsBtn = await app.eval(`(() => { const r = document.querySelector("[data-testid=remote-fullscreen]").getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);
    if (visibleWindow) {
      await app.clickAt(fsBtn.x, fsBtn.y);
      await app.waitFor(`document.fullscreenElement?.dataset?.testid === "remote"`, 5000, "helskärm");
      await sleep(800);
      await app.screenshot(join(shots, "remote-vnc-fullscreen.png"));
      await app.eval(`document.exitFullscreen()`);
      await app.waitFor(`!document.fullscreenElement`, 5000, "lämnar helskärm");
    } else {
      // Fönstret ligger utanför skärmen utan fokus, och Chromium beviljar bara helskärm för ett
      // fönster med fokus. Kontrollera att knappen begär helskärm för fjärrvyn (REMOTISH_E2E_VISIBLE=1
      // kör den riktiga helskärmen).
      await app.eval(`(() => { const orig = Element.prototype.requestFullscreen; window.__fsReq = null; Element.prototype.requestFullscreen = function () { window.__fsReq = this.dataset?.testid ?? this.tagName; Element.prototype.requestFullscreen = orig; return Promise.resolve(); }; })()`);
      await app.clickAt(fsBtn.x, fsBtn.y);
      await app.waitFor(`window.__fsReq === "remote"`, 5000, "knappen begär helskärm för fjärrvyn");
    }

    // Fliken stängs och sessionen avslutas.
    await app.click(`[data-testid=tab][data-view=remote] .tab-close`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => !l.some(x => x.id === ${s.id}))`, 5000, "sessionen avslutas");
    await assert.rejects(app.invoke("remote_fb_info", { id: s.id }));
  });
});

test("VNC: fel lösenord visar felet och ansluter igen med nytt lösenord i samma flik", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_VNC");
  if (!srv) return;
  const [host, port, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `vnc://${host}:${port}`, { password: "fel-lösen" });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.closed`, 20000);
    assert.match(s.status, /misslyckades/i);
    await app.waitForElement("[data-testid=remote-reconnect]");
    const text = await app.eval(`document.querySelector("[data-testid=remote-error]").textContent`);
    assert.match(text, /autentisering/i, text);
    await app.screenshot(join(shots, "remote-vnc-wrong-password.png"));

    await app.fill("[data-testid=remote-retry-password]", password);
    await app.click("[data-testid=remote-reconnect]");
    await waitForSession(app, `s => s.id === ${s.id} && s.connected`, 20000);
    await waitForDesktop(app, s.id);
    assert.equal((await app.invoke("sessions_list")).filter((x) => x.kind === "remote").length, 1, "samma flik");
  });
});

test("VNC: inspelning ger en AVI med rätt storlek, och automatisk inspelning sparas när fliken stängs", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_VNC");
  if (!srv) return;
  const [host, port, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `vnc://${host}:${port}`, { password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 20000);
    await waitForDesktop(app, s.id);
    const [fw, fh] = await app.invoke("remote_fb_info", { id: s.id });

    await app.click("[data-testid=remote-record]");
    await app.waitForElement("[data-testid=remote-recording]", 5000);
    await sleep(1600);
    await app.screenshot(join(shots, "remote-vnc-recording.png"));
    await app.click("[data-testid=remote-record]");
    const path = await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_get_info", {id: ${s.id}}).then(i => !i.recording && i.lastRecording)`, 5000, "inspelningen sparas");
    const avi = readAvi(path);
    t.diagnostic(`inspelning: ${JSON.stringify(avi)}`);
    assert.ok(avi.frames >= 4, `${avi.frames} bilder`);
    assert.deepEqual([avi.width, avi.height], [fw, fh]);

    // Automatisk inspelning: slå på i menyn, anslut igen, stäng fliken.
    await app.click("[data-testid=remote-more]");
    await app.click("[data-testid=remote-autorecord]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_settings_get").then(s => s.autoRecord)`, 3000, "inställningen sparas");
    await app.click(`[data-testid=tab][data-view=remote] .tab-close`);
    await quickConnect(app, `vnc://${host}:${port}`, { password });
    const s2 = await waitForSession(app, `s => s.kind === "remote" && s.connected && s.id !== ${s.id}`, 20000);
    await app.waitForElement("[data-testid=remote-recording]", 8000);
    await sleep(1200);
    await app.click(`[data-testid=tab][data-view=remote] .tab-close`);
    const dir = join(app.dir, "downloads", "Remotish-inspelningar");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => !l.some(x => x.id === ${s2.id}))`, 5000);
    const files = existsSync(dir) ? readdirSync(dir).filter((f) => f.endsWith(".avi")) : [];
    assert.equal(files.length, 2, `inspelningar: ${files}`);
    const autos = files.map((f) => readAvi(join(dir, f)));
    assert.ok(autos.every((a) => a.frames >= 4 && a.width === fw), JSON.stringify(autos));
  });
});

/** Klick på XFCE:s "Applications" (överst till vänster) öppnar menyn och Escape stänger den:
 *  bevisar att musknappar och tangentbord når servern. Området under knappen jämförs. */
async function menuOpensAndCloses(app, id, shot) {
  // Området ligger under panelens verktygstips ("Applications" visas vid y≈40–70 när pekaren vilar
  // på knappen) men inom den utfällda menyn, så att bara menyn – inte tipset – ändrar det.
  const area = [8, 120, 140, 120];
  const before = await app.eval(regionHash(id, ...area));
  const p = await pagePos(app, id, 45, 10);
  // Som en användare: peka på knappen, vänta ett ögonblick och klicka. XFCE-panelen kan missa ett
  // klick som kommer i samma ögonblick som pekaren flyttas dit (den visar då bara verktygstipset),
  // så ett nytt klick görs om menyn inte öppnats. Antalet försök loggas.
  await app.mouse("move", p.x, p.y);
  await sleep(300);
  let attempts = 0;
  for (;;) {
    attempts++;
    await app.clickAt(p.x, p.y);
    try {
      await app.waitFor(`${regionHash(id, ...area)} !== ${before}`, 4000, "klick på Applications öppnar menyn på fjärrskrivbordet");
      break;
    } catch (e) {
      if (attempts >= 3) throw e;
      await sleep(500);
    }
  }
  if (attempts > 1) console.log(`# meny öppnad efter ${attempts} klick`);
  await sleep(400);
  await app.screenshot(join(shots, shot));
  await app.key("Escape");
  await app.waitFor(`${regionHash(id, ...area)} === ${before}`, 8000, "Escape stänger menyn (tangentbordet når servern)");
}

/** Mäter hela bilder genom hela kedjan (kodning, IPC, avkodning, ritning) – `n` i följd. */
async function measureFullFrames(app, id, n = 30) {
  const b0 = await app.invoke("remote_stats", { id });
  const v0 = await app.eval(`window.__remotishRemote[${id}].stats()`);
  const ms = await app.eval(`(async () => {
    const r = window.__remotishRemote[${id}];
    const t0 = performance.now();
    for (let i = 0; i < ${n}; i++) {
      const before = r.stats().frames;
      await window.__TAURI_INTERNALS__.invoke("remote_refresh", { id: ${id} });
      while (r.stats().frames === before) await new Promise((res) => setTimeout(res, 1));
    }
    return performance.now() - t0;
  })()`);
  const b1 = await app.invoke("remote_stats", { id });
  const v1 = await app.eval(`window.__remotishRemote[${id}].stats()`);
  const msgs = b1.messages - b0.messages;
  return {
    fps: +(n / (ms / 1000)).toFixed(1),
    encodeMs: +((b1.encodeUs - b0.encodeUs) / msgs / 1000).toFixed(2),
    kbPerFrame: Math.round((b1.bytes - b0.bytes) / msgs / 1024),
    drawMs: +((v1.drawMs - v0.drawMs) / (v1.frames - v0.frames)).toFixed(2),
  };
}

/** xeyes följer muspekaren: ögonen ritas om när musen flyttas (bevisar att musen når servern). */
async function eyesFollowMouse(app, id, fw, fh) {
  const area = [0, 0, Math.round(fw * 0.7), Math.round(fh * 0.7)];
  const glide = async (x0, y0, x1, y1) => {
    for (let i = 0; i <= 10; i++) {
      const p = await pagePos(app, id, Math.round(x0 + ((x1 - x0) * i) / 10), Math.round(y0 + ((y1 - y0) * i) / 10));
      await app.mouse("move", p.x, p.y);
      await sleep(30);
    }
  };
  for (const [from, to] of [
    [[fw / 2, fh / 2], [4, fh - 4]],
    [[4, fh - 4], [fw - 4, 4]],
  ]) {
    // freerdp-shadow fångar skärmen glest och tar ibland inte emot inmatning direkt efter
    // anslutningen: försök några gånger.
    const before = await app.eval(regionHash(id, ...area));
    const gen0 = (await app.invoke("remote_fb_info", { id }))[3];
    const view0 = await app.eval(`window.__remotishRemote[${id}].stats()`);
    let moved = false;
    // Upp till ~40 s: i sällsynta fall (≈1 av 10 körningar) tar det freerdp-shadow längre tid.
    for (let attempt = 0; attempt < 16 && !moved; attempt++) {
      await glide(...from, ...to);
      await sleep(attempt < 8 ? 1200 : 2500);
      moved = (await app.eval(regionHash(id, ...area))) !== before;
    }
    if (!moved) {
      // Diagnos: ändrades backendens bild (servern ritade) och ritade vyn nya bilder?
      const gen1 = (await app.invoke("remote_fb_info", { id }))[3];
      const view1 = await app.eval(`window.__remotishRemote[${id}].stats()`);
      const stream = await app.invoke("remote_stats", { id });
      assert.fail(`ögonen följer inte musen: backendens bildgeneration ${gen0}→${gen1}, vyns bilder ${view0.frames}→${view1.frames}, ström ${JSON.stringify(stream)}`);
    }
  }
}

async function rdpTest(t, name, { perf: measure = false, input = "menu" } = {}) {
  const srv = needServer(t, name);
  if (!srv) return;
  const [host, port, user, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `rdp://${user}@${host}:${port}`, { user, password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 40000);
    assert.equal(s.protocol, "Rdp");
    // NLA-servern visar xeyes och xclock på svart bakgrund: lägre krav på andel.
    const info = await waitForDesktop(app, s.id, 40000, 0.05);
    await sleep(1500);
    const [fw, fh] = await app.invoke("remote_fb_info", { id: s.id });
    assert.deepEqual([info.w, info.h], [fw, fh]);
    await app.screenshot(join(shots, `remote-${name.toLowerCase().replace(/_/g, "-")}.png`));

    if (input === "menu") await menuOpensAndCloses(app, s.id, `remote-${name.toLowerCase().replace(/_/g, "-")}-menu.png`);
    else await eyesFollowMouse(app, s.id, fw, fh);
    const stats = await perf(app, s.id);
    t.diagnostic(`${name} ${fw}×${fh}: ${JSON.stringify(stats)}`);

    if (measure) {
      // Ny upplösning (anslut igen i samma flik) och mätning av hela 1080p-bilder.
      await app.invoke("remote_reconnect", { id: s.id, width: 1920, height: 1080 });
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_fb_info", {id: ${s.id}}).then(f => f[0] === 1920 && f[1] === 1080)`, 30000, "1920×1080 efter återanslutning");
      await waitForDesktop(app, s.id, 30000, 0.05);
      await sleep(1500);
      const m = await measureFullFrames(app, s.id, 30);
      t.diagnostic(`hela bilder 1920×1080: ${JSON.stringify(m)}`);
      assert.ok(m.fps >= 10, `för långsamt: ${JSON.stringify(m)}`);
      await app.screenshot(join(shots, `remote-${name.toLowerCase().replace(/_/g, "-")}-1080p.png`));
    }

    await app.click(`[data-testid=tab][data-view=remote] .tab-close`);
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("sessions_list").then(l => !l.some(x => x.id === ${s.id}))`, 5000, "sessionen avslutas");
  });
}

test("RDP inbäddad (xrdp): ansluter i en flik, visar skrivbordet och strömmar 1080p", (t) => rdpTest(t, "REMOTISH_TEST_RDP", { perf: true }));

test("RDP med NLA: ansluter i en flik och visar skrivbordet", (t) => rdpTest(t, "REMOTISH_TEST_RDP_NLA", { input: "eyes" }));

// ---------- urklipp, storleksbyte och tangentbord ----------

const VNC_CONTAINER = process.env.REMOTISH_TEST_VNC_CONTAINER ?? "remotish-vnc";
const RDP_CONTAINER = process.env.REMOTISH_TEST_RDP_CONTAINER ?? "remotish-rdp";

/** Fjärrdatorns X-session i en docker-container (för att läsa/sätta urklipp och filer). */
function xSession(container, user, env) {
  let ready = false;
  const exec = (script, opts = {}) =>
    execFileSync("docker", ["exec", "-u", opts.root ? "root" : user, container, "sh", "-c", `${env}; ${script}`], { encoding: "utf8", timeout: 120000 });
  return {
    run(script) {
      if (!ready) {
        // xclip och xdotool behövs; installeras i containern om de saknas.
        exec("command -v xclip >/dev/null && command -v xdotool >/dev/null || (apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q xclip xdotool) >/dev/null 2>&1", { root: true });
        ready = true;
      }
      return exec(script);
    },
    /** Fjärrsidan kopierar text till CLIPBOARD (xclip ligger kvar i bakgrunden som ägare). */
    copy(text) {
      this.run(`printf '%s' '${text}' | xclip -selection clipboard -t UTF8_STRING >/dev/null 2>&1 &`);
    },
    paste() {
      try {
        return this.run("timeout 5 xclip -o -selection clipboard -t UTF8_STRING 2>/dev/null");
      } catch {
        return "";
      }
    },
  };
}

/** Finns containern? Saknas den hoppas testet över (eller fallerar om integration krävs). */
function needContainer(t, name) {
  try {
    execFileSync("docker", ["exec", name, "true"], { stdio: "ignore", timeout: 20000 });
    return true;
  } catch {
    if (requireIntegration) throw new Error(`docker-containern ${name} nås inte men REMOTISH_REQUIRE_INTEGRATION är satt`);
    t.skip(`docker-containern ${name} nås inte`);
    return false;
  }
}

const vncX = () => xSession(VNC_CONTAINER, "headless", "export DISPLAY=:1 XAUTHORITY=/home/headless/.Xauthority");
// Högsta displaynumret: xrdp numrerar sessionerna uppåt, och en omstartad container kan ha kvar
// gamla uttag (t.ex. X10) bredvid den levande sessionen.
const rdpX = (user) => xSession(RDP_CONTAINER, user, "export DISPLAY=:$(ls /tmp/.X11-unix | sed 's/X//' | sort -n | tail -1)");

async function waitUntil(fn, timeout, what) {
  const deadline = Date.now() + timeout;
  let last;
  while (Date.now() < deadline) {
    last = await fn();
    if (last === true) return;
    await sleep(300);
  }
  throw new Error(`tidsgräns: ${what} (senast: ${JSON.stringify(last)})`);
}

/** Urklipp åt båda hållen, och att inställningen stänger av det. */
async function clipboardRoundTrip(app, t, id, x, tag) {
  await app.eval(`window.__remotishRemote[${id}].canvas.focus()`);
  await app.waitFor(`document.activeElement?.dataset?.testid === "remote-canvas"`, 5000, "canvasen har fokus");

  // Fjärr → lokal: fjärrsidan kopierar, texten hamnar i Windows urklipp.
  const remote = `${tag}-fjärr-${Date.now() % 100000}`;
  x.copy(remote);
  await waitUntil(() => localClipboard.get() === remote || localClipboard.get(), 15000, "fjärrsidans urklipp i Windows");

  // Lokal → fjärr: Windows urklipp ändras medan fliken har fokus; fjärrsidan kan klistra in det.
  const local = `${tag}-lokal-${Date.now() % 100000}`;
  localClipboard.set(local);
  await waitUntil(() => x.paste() === local || x.paste(), 15000, "Windows urklipp på fjärrsidan");

  // Avstängt: fjärrsidans urklipp når inte Windows.
  await app.invoke("remote_settings_set", { settings: { ...(await app.invoke("remote_settings_get")), clipboard: false } });
  x.copy(`${tag}-ska-inte-komma`);
  await sleep(2500);
  assert.equal(localClipboard.get(), local, "urklipp avstängt: Windows urklipp ska vara orört");
  await app.invoke("remote_settings_set", { settings: { ...(await app.invoke("remote_settings_get")), clipboard: true } });

  const stats = await app.invoke("remote_stats", { id });
  t.diagnostic(`${tag} urklipp: in ${stats.clipboardIn}, ut ${stats.clipboardOut}`);
  assert.ok(stats.clipboardIn >= 1 && stats.clipboardOut >= 1, JSON.stringify(stats));
}

test("VNC: urklipp åt båda hållen (ServerCutText/ClientCutText) och inställningen stänger av det", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_VNC");
  if (!srv || !needContainer(t, VNC_CONTAINER)) return;
  const [host, port, password] = srv;
  await withLocalClipboard(t, () =>
    withApp(t, async (app) => {
      await quickConnect(app, `vnc://${host}:${port}`, { password });
      const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 20000);
      await waitForDesktop(app, s.id);
      await clipboardRoundTrip(app, t, s.id, vncX(), "vnc");
    }),
  );
});

test("RDP (xrdp): urklipp åt båda hållen över CLIPRDR", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_RDP");
  if (!srv || !needContainer(t, RDP_CONTAINER)) return;
  const [host, port, user, password] = srv;
  await withLocalClipboard(t, () =>
    withApp(t, async (app) => {
      await quickConnect(app, `rdp://${user}@${host}:${port}`, { user, password });
      const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 40000);
      await waitForDesktop(app, s.id, 40000, 0.05);
      await sleep(1500); // urklippskanalen initieras strax efter anslutningen
      await clipboardRoundTrip(app, t, s.id, rdpX(user), "rdp");
    }),
  );
});

/** Ändrar webbvyns yta (CDP-emulering, aldrig det riktiga fönstret) och returnerar flikytans storlek. */
async function setViewport(app, size) {
  if (size) await app.cdp.send("Emulation.setDeviceMetricsOverride", { width: size[0], height: size[1], deviceScaleFactor: 0, mobile: false });
  else await app.cdp.send("Emulation.clearDeviceMetricsOverride");
  await sleep(300);
  return app.eval(`(() => { const v = document.querySelector("[data-testid=remote] .viewport"); return [v.clientWidth, v.clientHeight]; })()`);
}

const fbSize = (app, id) => app.invoke("remote_fb_info", { id }).then((f) => [f[0], f[1]]);

test("VNC: fjärrskrivbordet följer flikens storlek (SetDesktopSize) och inspelningen fortsätter i ny storlek", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_VNC");
  if (!srv) return;
  const [host, port, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `vnc://${host}:${port}`, { password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 20000);
    await waitForDesktop(app, s.id);
    const original = await fbSize(app, s.id);
    await app.click("[data-testid=remote-record]");
    await app.waitForElement("[data-testid=remote-recording]", 5000);
    await sleep(1200);

    const view = await setViewport(app, [1300, 860]);
    const want = [view[0] & ~1, view[1]];
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_fb_info", {id: ${s.id}}).then(f => f[0] === ${want[0]} && f[1] === ${want[1]})`, 15000, `fjärrskrivbordet ${want.join("×")}`);
    // Servern (X) har bytt storlek, och canvasen visar den nya bilden.
    assert.equal(vncX().run("xdotool getdisplaygeometry").trim(), want.join(" "));
    await app.waitFor(`(() => { const c = window.__remotishRemote[${s.id}].canvas; return c.width === ${want[0]} && c.height === ${want[1]}; })()`, 5000, "canvasen i ny storlek");
    await waitForDesktop(app, s.id, 15000);
    await app.screenshot(join(shots, "remote-vnc-resized.png"));
    await sleep(1500);

    // Inspelningen: en fil per storlek.
    await app.click("[data-testid=remote-record]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_get_info", {id: ${s.id}}).then(i => !i.recording)`, 5000, "inspelningen stoppas");
    const dir = join(app.dir, "downloads", "Remotish-inspelningar");
    const avis = readdirSync(dir).filter((f) => f.endsWith(".avi")).map((f) => readAvi(join(dir, f)));
    t.diagnostic(`inspelningar: ${JSON.stringify(avis)}`);
    assert.equal(avis.length, 2, JSON.stringify(avis));
    assert.ok(avis.some((a) => a.width === original[0] && a.height === original[1] && a.frames >= 3), "första filen i ursprunglig storlek");
    assert.ok(avis.some((a) => a.width === want[0] && a.height === want[1] && a.frames >= 3), "andra filen i ny storlek");

    // 1:1-läget följer inte fliken.
    await app.click("[data-testid=remote-native]");
    await setViewport(app, [900, 650]);
    await sleep(1500);
    assert.deepEqual(await fbSize(app, s.id), want, "1:1 ändrar inte fjärrskrivbordet");
    await app.click("[data-testid=remote-fit]");
    await setViewport(app, null);
    // Tillbaka till serverns ursprungliga storlek (så att andra tester ser samma skrivbord).
    await sleep(1500);
    await app.invoke("remote_resize", { id: s.id, width: original[0], height: original[1], scale: 100 });
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_fb_info", {id: ${s.id}}).then(f => f[0] === ${original[0]} && f[1] === ${original[1]})`, 15000, "ursprunglig storlek");
  });
});

test("RDP (xrdp): fjärrskrivbordet följer flikens storlek (Display Control, annars ny anslutning i ny storlek)", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_RDP");
  if (!srv) return;
  const [host, port, user, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `rdp://${user}@${host}:${port}`, { user, password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 40000);
    await waitForDesktop(app, s.id, 40000, 0.05);
    await sleep(1000);

    for (const size of [[1250, 820], [1450, 900]]) {
      const view = await setViewport(app, size);
      const want = [view[0] & ~1, view[1] & ~1];
      const t0 = Date.now();
      await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_fb_info", {id: ${s.id}}).then(f => f[0] === ${want[0]} && f[1] === ${want[1]})`, 40000, `fjärrskrivbordet ${want.join("×")}`);
      await waitForSession(app, `s => s.id === ${s.id} && s.connected`, 30000);
      await waitForDesktop(app, s.id, 30000, 0.05);
      t.diagnostic(`xrdp ${want.join("×")} efter ${Date.now() - t0} ms`);
    }
    const stats = await app.invoke("remote_stats", { id: s.id });
    t.diagnostic(`storleksbyten ${stats.resizes}, återanslutningar ${stats.resizeReconnects}`);
    assert.ok(stats.resizes >= 2, JSON.stringify(stats));
    // xrdp 0.9 med Xorg erbjuder Display Control men byter inte storlek: då ansluter Remotish om
    // (första gången efter att servern inte svarat, sedan direkt).
    assert.equal((await app.invoke("sessions_list")).filter((x) => x.kind === "remote").length, 1, "samma flik");
    await app.screenshot(join(shots, "remote-xrdp-resized.png"));
    await setViewport(app, null);
  });
});

const RESIZE_CONTAINER = process.env.REMOTISH_TEST_RDP_RESIZE_CONTAINER ?? "remotish-xrdp10";

test("RDP (xrdp 0.10): fjärrskrivbordet byter storlek med Display Control i samma anslutning, utan återanslutning", async (t) => {
  // Servern (tests/docker/xrdp10) stöder storleksbyte under sessionen: ingen reservväg accepteras.
  const srv = needServer(t, "REMOTISH_TEST_RDP_RESIZE");
  if (!srv || !needContainer(t, RESIZE_CONTAINER)) return;
  const [host, port, user, password] = srv;
  const x = xSession(RESIZE_CONTAINER, user, "export DISPLAY=:$(ls /tmp/.X11-unix | sed 's/X//' | sort -n | tail -1)");
  await withApp(t, async (app) => {
    await quickConnect(app, `rdp://${user}@${host}:${port}`, { user, password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 40000);
    await waitForDesktop(app, s.id, 40000, 0.05);
    await sleep(1500);

    // Bevakar sessionen tätt under storleksbytena: den får aldrig kopplas ner eller ansluta om.
    const seen = new Set();
    let watching = true;
    const watcher = (async () => {
      while (watching) {
        const l = await app.invoke("sessions_list");
        const me = l.find((x) => x.id === s.id);
        if (!me) seen.add("sessionen saknas");
        else if (!me.connected || me.closed) seen.add(`${me.connected ? "" : "frånkopplad"} ${me.closed ? "stängd" : ""}: ${me.status}`.trim());
        else if (/igen/i.test(me.status)) seen.add(me.status);
        await sleep(50);
      }
    })();

    try {
      for (const size of [[1250, 820], [1450, 900]]) {
        const view = await setViewport(app, size);
        const want = [view[0] & ~1, view[1]];
        const t0 = Date.now();
        await app.waitFor(`window.__TAURI_INTERNALS__.invoke("remote_fb_info", {id: ${s.id}}).then(f => f[0] === ${want[0]} && f[1] === ${want[1]})`, 15000, `fjärrskrivbordet ${want.join("×")}`);
        t.diagnostic(`xrdp 0.10 ${want.join("×")} efter ${Date.now() - t0} ms`);
        // Servern (X) har bytt storlek, och canvasen visar den nya bilden.
        assert.equal(x.run("xdotool getdisplaygeometry").trim(), want.join(" "), "X-skärmen på servern");
        await app.waitFor(`(() => { const c = window.__remotishRemote[${s.id}].canvas; return c.width === ${want[0]} && c.height === ${want[1]}; })()`, 5000, "canvasen i ny storlek");
        await waitForDesktop(app, s.id, 15000, 0.05);
      }
    } finally {
      watching = false;
      await watcher;
    }
    assert.deepEqual([...seen], [], "sessionen ska inte kopplas ner eller ansluta om");
    const stats = await app.invoke("remote_stats", { id: s.id });
    t.diagnostic(`storleksbyten ${stats.resizes}, återanslutningar ${stats.resizeReconnects}`);
    assert.ok(stats.resizes >= 2, JSON.stringify(stats));
    assert.equal(stats.resizeReconnects, 0, `ingen återanslutning för storleksbyte: ${JSON.stringify(stats)}`);
    assert.equal((await app.invoke("sessions_list")).filter((x) => x.kind === "remote").length, 1, "samma flik");
    await app.screenshot(join(shots, "remote-xrdp10-resized.png"));
    await setViewport(app, null);
  });
});

/** CDP-tangenthändelser som från ett svenskt tangentbord: [code, key, skift]. */
const SV_KEYS = { " ": ["Space", " "], ">": ["IntlBackslash", ">", true], "/": ["Digit7", "/", true], "-": ["Slash", "-"], ".": ["Period", "."], å: ["BracketLeft", "å"], ä: ["Quote", "ä"], ö: ["Semicolon", "ö"] };
async function typeSwedish(app, text) {
  for (const ch of text) {
    if (ch === "\n") {
      await app.key("Enter");
      continue;
    }
    const [code, key, shift] = SV_KEYS[ch] ?? (/[a-z]/.test(ch) ? [`Key${ch.toUpperCase()}`, ch] : /\d/.test(ch) ? [`Digit${ch}`, ch] : []);
    assert.ok(code, `tecknet ${ch} saknas i testets tangentkarta`);
    const base = { key, code, text: key, unmodifiedText: key, modifiers: shift ? 8 : 0, windowsVirtualKeyCode: key.toUpperCase().charCodeAt(0) };
    await app.cdp.send("Input.dispatchKeyEvent", { type: "keyDown", ...base });
    await app.cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
  }
}

test("RDP (xrdp): tangentbordet som scancodes – Ctrl-genväg, text och å ä ö når en terminal", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_RDP");
  if (!srv || !needContainer(t, RDP_CONTAINER)) return;
  const [host, port, user, password] = srv;
  await withApp(t, async (app) => {
    const layout = await app.eval(`navigator.keyboard?.getLayoutMap ? navigator.keyboard.getLayoutMap().then(m => m.get("BracketLeft") ?? "") : "?"`);
    t.diagnostic(`lokal layout: BracketLeft = ${JSON.stringify(layout)}`);
    if (layout !== "å" && layout !== "?") {
      // Testet skriver som ett svenskt tangentbord; servern får Windows aktiva layout.
      t.skip(`Windows tangentbordslayout är inte svensk (BracketLeft = ${layout})`);
      return;
    }
    await quickConnect(app, `rdp://${user}@${host}:${port}`, { user, password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 40000);
    await waitForDesktop(app, s.id, 40000, 0.05);
    await sleep(1000);

    // En terminal på fjärrskrivbordet med fokus (pkill i ett eget anrop så att mönstret inte
    // träffar skriptet som startar terminalen).
    const x = rdpX(user);
    const file = "/tmp/remotish-e2e-kbd";
    x.run(`rm -f ${file}; pkill -f remotish-e2e-ter[m] || true`);
    x.run("(xfce4-terminal --disable-server --title=remotish-e2e-term >/dev/null 2>&1 &); timeout 15 xdotool search --sync --name remotish-e2e-term windowactivate --sync >/dev/null 2>&1");
    await sleep(1500);
    await app.eval(`window.__remotishRemote[${s.id}].canvas.focus()`);

    try {
      // Ctrl+U tömmer raden i skalet: genvägen måste nå servern som tangentkombination.
      await typeSwedish(app, "skrap");
      await app.key("u", { ctrl: true });
      await typeSwedish(app, `echo abc >${file}\n`);
      await typeSwedish(app, `echo åäö >>${file}\n`);
      let seen = "";
      await waitUntil(() => (seen = x.run(`cat ${file} 2>/dev/null || true`)) === "abc\nåäö\n" || seen, 15000, "texten i terminalen");
      await app.screenshot(join(shots, "remote-xrdp-keyboard.png"));
    } finally {
      x.run("pkill -f remotish-e2e-ter[m] || true");
    }
  });
});

// Ett X-fönster som täcker skärmen och skriver varje knapphändelse ("4 8" = tryck knapp 8) till en fil.
const X_BUTTON_LOGGER = `
import ctypes, signal, sys
signal.alarm(90)
x = ctypes.CDLL("libX11.so.6")
x.XOpenDisplay.restype = ctypes.c_void_p
x.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x.XDefaultRootWindow.restype = ctypes.c_ulong
x.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong]
x.XCreateSimpleWindow.restype = ctypes.c_ulong
x.XSelectInput.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]
x.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
d = x.XOpenDisplay(None)
w = x.XCreateSimpleWindow(d, x.XDefaultRootWindow(d), 0, 0, 2000, 1500, 0, 0, 0xffffff)
x.XStoreName(d, w, b"remotish-e2e-mouse")
x.XSelectInput(d, w, (1 << 2) | (1 << 3))
x.XMapWindow(d, w)
x.XFlush.argtypes = [ctypes.c_void_p]
x.XFlush(d)
x.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
ev = ctypes.create_string_buffer(192)
out = open(sys.argv[1], "w")
while True:
    x.XNextEvent(d, ev)
    kind = int.from_bytes(ev.raw[0:4], "little")
    if kind in (4, 5):
        out.write("%d %d\\n" % (kind, int.from_bytes(ev.raw[84:88], "little")))
        out.flush()
`;

test("RDP (xrdp): musens bakåt- och framåtknapp når fjärrdatorn (X-knapp 8 och 9) och webbvyn bläddrar inte", async (t) => {
  const srv = needServer(t, "REMOTISH_TEST_RDP");
  if (!srv || !needContainer(t, RDP_CONTAINER)) return;
  const [host, port, user, password] = srv;
  await withApp(t, async (app) => {
    await quickConnect(app, `rdp://${user}@${host}:${port}`, { user, password });
    const s = await waitForSession(app, `s => s.kind === "remote" && s.connected`, 40000);
    await waitForDesktop(app, s.id, 40000, 0.05);
    await sleep(1000);

    const x = rdpX(user);
    const log = "/tmp/remotish-e2e-mouse";
    const script = Buffer.from(X_BUTTON_LOGGER).toString("base64");
    // pkill i ett eget anrop, så att mönstret inte träffar skalet som har filnamnet på sin rad.
    x.run("pkill -f remotish-e2e-mous[e] || true");
    x.run(`rm -f ${log}; echo ${script} | base64 -d > ${log}.py`);
    x.run(`(python3 ${log}.py ${log} remotish-e2e-mouse >/dev/null 2>&1 &); timeout 15 xdotool search --sync --name remotish-e2e-mouse windowactivate --sync >/dev/null 2>&1`);
    await sleep(1500);

    try {
      const href = await app.eval("location.href");
      const p = await pagePos(app, s.id, 300, 300);
      await app.mouse("move", p.x, p.y);
      for (const button of ["back", "forward"]) {
        await app.mouse("down", p.x, p.y, { button });
        await sleep(50);
        await app.mouse("up", p.x, p.y, { button });
        await sleep(200);
      }
      let seen = "";
      await waitUntil(() => (seen = x.run(`cat ${log} 2>/dev/null || true`)) === "4 8\n5 8\n4 9\n5 9\n" || seen, 15000, "bakåt/framåt i X-sessionen");
      // Webbvyn ska inte ha bläddrat bakåt: samma sida och fliken finns kvar och är ansluten.
      assert.equal(await app.eval("location.href"), href);
      await waitForSession(app, `s => s.id === ${s.id} && s.connected`, 5000);
    } finally {
      x.run("pkill -f remotish-e2e-mous[e] || true");
    }
  });
});
