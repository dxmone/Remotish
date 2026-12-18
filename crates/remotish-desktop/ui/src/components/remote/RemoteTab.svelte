<script lang="ts">
  // Flik för grafiska sessioner (VNC och inbäddad RDP): canvas med fjärrskärmen, verktygsrad,
  // skalning, helskärm, inspelning och tangentbord/mus till fjärrsidan. I läget "Anpassa" följer
  // fjärrskrivbordets storlek fliken (se remote_resize i backenden); urklippet delas med
  // fjärrdatorn när canvasen har fokus (remote_focus).
  import { onMount } from "svelte";
  import {
    Minimize, Camera, Circle, Square, ClipboardPaste, RotateCw, Unplug, Scan, Expand, MonitorCog, X, EllipsisVertical, Keyboard,
  } from "@lucide/svelte";
  import { app } from "../../lib/state.svelte";
  import type { Tab } from "../../lib/state.svelte";
  import { errorText } from "../../lib/api";
  import { remoteApi, remoteEvents, type RemoteInfo, type RemoteInput, type RemoteSettings } from "../../lib/api-remote";
  import { FrameRenderer } from "./frames";
  import { KeyboardMapper, loadLayout } from "./keys";

  let { tab, active }: { tab: Tab; active: boolean } = $props();
  const id = $derived(tab.session!);
  const s = $derived(tab.session !== undefined ? app.sessions[tab.session] : undefined);

  let root: HTMLDivElement;
  let viewport: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let renderer: FrameRenderer | null = null;

  let info = $state<RemoteInfo | null>(null);
  let settings = $state<RemoteSettings>({ autoRecord: false, recordDir: null, clipboard: true });
  let fbSize = $state<[number, number]>([0, 0]);
  /** Fjärrsidans muspekare (CSS `cursor`), se frames.ts. */
  let remoteCursor = $state("default");
  let hasFrame = $state(false);
  let mode = $state<"fit" | "native">((localStorage.getItem("remotish-remote-scale") as "fit" | "native") ?? "fit");
  let fullscreen = $state(false);
  let focused = $state(false);
  let menuOpen = $state(false);
  let now = $state(Date.now());
  let vw = $state(0);
  let vh = $state(0);
  let dpr = $state(window.devicePixelRatio || 1);

  const connected = $derived(!!s?.connected);
  const closed = $derived(!!s?.closed);
  const recording = $derived(!!info?.recording);
  /** Inspelning kräver den globala behörigheten RecordVideos. */
  const mayRecord = $derived(app.rights?.recordVideos ?? true);
  const elapsed = $derived.by(() => {
    if (!info?.recordingSince) return "";
    const sec = Math.max(0, Math.floor((now - Date.parse(info.recordingSince)) / 1000));
    return `${String(Math.floor(sec / 60)).padStart(2, "0")}:${String(sec % 60).padStart(2, "0")}`;
  });

  // Canvasens visade storlek (CSS-pixlar). 1:1 = en fjärrpixel per skärmpixel.
  const display = $derived.by(() => {
    const [w, h] = fbSize;
    if (!w || !h) return { w: 0, h: 0, scale: 1 };
    const native = 1 / dpr;
    const scale = mode === "fit" && vw > 0 && vh > 0 ? Math.min(vw / w, vh / h, native) : native;
    return { w: Math.round(w * scale), h: Math.round(h * scale), scale };
  });

  // ---------- inmatning ----------

  /** Musrörelser skickas direkt men högst så här ofta (en mus på 1000 Hz ger annars lika många anrop). */
  const MOVE_MIN_MS = 4;
  let queue: RemoteInput[] = [];
  let flushScheduled = false;
  let moveTimer: ReturnType<typeof setTimeout> | undefined;
  let lastFlush = 0;
  function flush() {
    flushScheduled = false;
    clearTimeout(moveTimer);
    moveTimer = undefined;
    const batch = queue;
    queue = [];
    if (batch.length) {
      lastFlush = performance.now();
      remoteApi.input(id, batch);
    }
  }
  function enqueue(events: RemoteInput[]) {
    for (const ev of events) {
      // Samla musrörelser: bara den senaste behövs.
      const last = queue[queue.length - 1];
      if (ev.t === "move" && last?.t === "move") queue[queue.length - 1] = ev;
      else queue.push(ev);
    }
  }
  function send(events: RemoteInput[]) {
    if (!connected || events.length === 0) return;
    enqueue(events);
    if (!flushScheduled) {
      flushScheduled = true;
      queueMicrotask(flush);
    }
  }
  /** En musrörelse: skickas direkt, eller när `MOVE_MIN_MS` gått sedan förra sändningen. */
  function sendMove(ev: RemoteInput) {
    if (!connected) return;
    enqueue([ev]);
    if (flushScheduled || moveTimer !== undefined) return;
    const wait = lastFlush + MOVE_MIN_MS - performance.now();
    if (wait <= 0) {
      flushScheduled = true;
      queueMicrotask(flush);
    } else {
      moveTimer = setTimeout(flush, wait);
    }
  }

  // RDP: fysiska tangenter som scancodes (som mstsc); VNC: keysyms.
  const keys = new KeyboardMapper(send);
  $effect(() => {
    keys.mode = s?.protocol === "Vnc" ? "keysym" : "scancode";
  });

  function toggleFullscreen() {
    if (document.fullscreenElement) document.exitFullscreen();
    else root.requestFullscreen().catch(() => {});
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.code === "F11") {
      toggleFullscreen();
    } else if (e.ctrlKey && e.shiftKey && e.code === "KeyV") {
      typeClipboard();
    } else if (app.paletteInRemote && e.code === "KeyK" && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
      // Sökningen i stället för Ctrl+K på fjärrdatorn (inställning). Ctrl har inte skickats än:
      // modifierare skickas först med nästa tangent.
      keys.releaseAll();
      app.paletteOpen = true;
    } else if (!keys.keydown(e)) return;
    e.preventDefault();
    e.stopPropagation();
  }

  function onKeyUp(e: KeyboardEvent) {
    if (e.code === "F11") return;
    if (keys.keyup(e)) {
      e.preventDefault();
      e.stopPropagation();
    }
  }

  /** Fjärrkoordinat för en mushändelse (klipps mot bilden). */
  function remotePos(e: MouseEvent): { x: number; y: number } {
    const r = canvas.getBoundingClientRect();
    const [w, h] = fbSize;
    const x = Math.floor(((e.clientX - r.left) / r.width) * w);
    const y = Math.floor(((e.clientY - r.top) / r.height) * h);
    return { x: Math.min(Math.max(x, 0), w - 1), y: Math.min(Math.max(y, 0), h - 1) };
  }

  // Webbens knappnummer → protokollets (0 vänster, 1 höger, 2 mitten, 3 bakåt, 4 framåt).
  const BUTTONS: Record<number, number> = { 0: 0, 1: 2, 2: 1, 3: 3, 4: 4 };
  const pressed = new Set<number>();

  // `pointerrawupdate` kommer så fort musen rör sig; `pointermove` samlas till en per
  // skärmuppdatering (upp till 16 ms senare). Webbvyn har den första, `pointermove` är reserv.
  const rawPointer = typeof window !== "undefined" && "onpointerrawupdate" in window;
  function onPointerMove(e: PointerEvent) {
    if (!hasFrame || (rawPointer && e.type === "pointermove")) return;
    sendMove({ t: "move", ...remotePos(e) });
  }

  function onPointerDown(e: PointerEvent) {
    canvas.focus();
    const b = BUTTONS[e.button];
    if (b === undefined || !hasFrame) return;
    canvas.setPointerCapture(e.pointerId);
    pressed.add(b);
    const out: RemoteInput[] = [];
    keys.syncFrom(e, out);
    out.push({ t: "move", ...remotePos(e) }, { t: "button", button: b, down: true });
    send(out);
    e.preventDefault();
  }

  function onPointerUp(e: PointerEvent) {
    const b = BUTTONS[e.button];
    if (b === undefined || !pressed.has(b)) return;
    pressed.delete(b);
    send([{ t: "move", ...remotePos(e) }, { t: "button", button: b, down: false }]);
    e.preventDefault();
  }

  /** Bakåt/framåt-knapparna går till fjärrdatorn; webbvyn får inte själv bläddra i historiken. */
  function blockHistoryButton(e: MouseEvent) {
    if (e.button === 3 || e.button === 4) e.preventDefault();
  }

  let wheelAcc = 0;
  function onWheel(e: WheelEvent) {
    e.preventDefault();
    if (!hasFrame) return;
    // Ett hjulsteg ≈ 100 px (eller 3 rader); styrplattor ger små steg som samlas.
    wheelAcc += e.deltaMode === 1 ? e.deltaY * 33 : e.deltaMode === 2 ? e.deltaY * 100 : e.deltaY;
    const steps = Math.trunc(wheelAcc / 100);
    if (steps !== 0) {
      wheelAcc -= steps * 100;
      send([{ t: "move", ...remotePos(e) }, { t: "wheel", delta: Math.max(-10, Math.min(10, -steps)) }]);
    }
  }

  function onFocus() {
    focused = true;
    loadLayout();
    remoteApi.focus(id, true).catch(() => {});
  }

  function onBlur() {
    focused = false;
    remoteApi.focus(id, false).catch(() => {});
    keys.releaseAll();
    if (pressed.size) {
      send([...pressed].map((b) => ({ t: "button", button: b, down: false }) as RemoteInput));
      pressed.clear();
    }
  }

  // ---------- åtgärder ----------

  async function typeClipboard() {
    let text = "";
    try {
      text = await navigator.clipboard.readText();
    } catch {
      app.toast("Kunde inte läsa urklipp", "error");
      return;
    }
    if (!text) return;
    send([{ t: "clipboard", text }, { t: "text", text }]);
    canvas.focus();
  }

  function ctrlAltDel() {
    send([{ t: "ctrlAltDel" }]);
    canvas.focus();
  }

  async function toggleRecord() {
    const path = await app.run(() => remoteApi.record(id));
    if (path) app.toast(`Inspelning sparad: ${path}`, "success");
    refreshInfo();
  }

  async function screenshot() {
    const path = await app.run(() => remoteApi.screenshot(id));
    if (path) app.toast(`Skärmbild sparad: ${path}`, "success");
  }

  let retryPassword = $state("");
  // Fel lösenord: fråga efter ett nytt i stället för att försöka med samma.
  const authFailed = $derived(closed && /autentisering|lösenord|password|logon|credential|authenticat|nla|credssp/i.test(s?.status ?? ""));

  async function reconnect(fitResolution = false) {
    hasFrame = false;
    const opts = fitResolution
      ? { width: Math.floor(viewport.clientWidth), height: Math.floor(viewport.clientHeight) }
      : { password: authFailed && retryPassword ? retryPassword : undefined };
    retryPassword = "";
    await app.run(() => remoteApi.reconnect(id, opts));
  }

  function setMode(m: "fit" | "native") {
    mode = m;
    localStorage.setItem("remotish-remote-scale", m);
  }

  // ---------- storleksbyte ----------
  // I läget "Anpassa" begärs en ny skrivbordsstorlek (flikens yta) när fliken ändrar storlek,
  // med fördröjning så att ett fönster som dras i bara ger en begäran. Storleken när sessionen
  // blev klar räknas som utgångsläge, så att en anslutning (eller återanslutning) inte i sig
  // ger en storleksändring.
  let resizeBase: string | null = null;
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  const viewKey = () => `${vw}x${vh}`;

  $effect(() => {
    if (!connected) resizeBase = null;
    else if (hasFrame && resizeBase === null && vw > 0) resizeBase = viewKey();
  });

  function scheduleResize() {
    clearTimeout(resizeTimer);
    if (mode !== "fit" || !connected || !hasFrame || info?.fixedSize || vw < 100 || vh < 100) return;
    if (resizeBase === null || resizeBase === viewKey()) return;
    resizeTimer = setTimeout(() => {
      if (mode !== "fit" || !connected) return;
      resizeBase = viewKey();
      remoteApi.resize(id, Math.floor(viewport.clientWidth), Math.floor(viewport.clientHeight), 100).catch(() => {});
    }, 400);
  }

  $effect(() => {
    void mode;
    void vw;
    void vh;
    scheduleResize();
  });

  async function setAutoRecord(on: boolean) {
    settings = { ...settings, autoRecord: on };
    await app.run(() => remoteApi.setSettings(settings));
  }

  async function setClipboard(on: boolean) {
    settings = { ...settings, clipboard: on };
    await app.run(() => remoteApi.setSettings(settings));
  }

  async function refreshInfo() {
    try {
      info = await remoteApi.info(id);
    } catch {
      // sessionen stängd
    }
  }

  onMount(() => {
    renderer = new FrameRenderer(
      canvas,
      (seq) => {
        hasFrame = true;
        remoteApi.ack(id, seq);
      },
      (w, h) => (fbSize = [w, h]),
      (c) => (remoteCursor = c),
    );
    remoteApi.attach(id, (data) => renderer?.push(data)).catch((e) => app.toast(errorText(e), "error"));
    refreshInfo();
    remoteApi.settings().then((v) => (settings = v)).catch(() => {});
    const un = remoteEvents.info((i) => {
      if (i.id === id) info = i;
    });
    const ro = new ResizeObserver(() => {
      vw = viewport.clientWidth;
      vh = viewport.clientHeight;
      dpr = window.devicePixelRatio || 1;
    });
    ro.observe(viewport);
    if (rawPointer) canvas.addEventListener("pointerrawupdate", onPointerMove as EventListener);
    const fs = () => {
      const on = document.fullscreenElement === root;
      if (on !== fullscreen) {
        fullscreen = on;
        remoteApi.fullscreen(on).catch(() => {});
      }
    };
    document.addEventListener("fullscreenchange", fs);
    const timer = setInterval(() => (now = Date.now()), 1000);
    // Testkrok: helhetstesterna läser canvasens pixlar och ritstatistik.
    const w = window as unknown as { __remotishRemote?: Record<number, unknown> };
    (w.__remotishRemote ??= {})[id] = { canvas, stats: () => renderer?.stats };
    return () => {
      ro.disconnect();
      if (rawPointer) canvas.removeEventListener("pointerrawupdate", onPointerMove as EventListener);
      clearTimeout(moveTimer);
      clearTimeout(resizeTimer);
      un.then((f) => f());
      document.removeEventListener("fullscreenchange", fs);
      clearInterval(timer);
      if (document.fullscreenElement === root) {
        document.exitFullscreen();
        remoteApi.fullscreen(false).catch(() => {});
      }
      remoteApi.detach(id).catch(() => {});
      delete w.__remotishRemote?.[id];
      renderer = null;
    };
  });

  // Inspelning och upplösning kan ändras när sessionen ändras (t.ex. automatisk inspelning
  // som startar innan vyn hunnit lyssna på händelser).
  $effect(() => {
    void s?.status;
    void s?.connected;
    refreshInfo();
  });

  // Fokus till fjärrskärmen när fliken visas och sessionen är ansluten.
  $effect(() => {
    // Även när första bilden kommer: dialoger som stängs kan ha flyttat fokus.
    if (active && connected && hasFrame && canvas) requestAnimationFrame(() => canvas.focus());
  });
</script>

<svelte:window
  onkeydown={(e) => {
    if (active && e.code === "F11" && e.target !== canvas) {
      e.preventDefault();
      toggleFullscreen();
    }
  }}
  onclick={() => (menuOpen = false)}
/>

<div class="remote" class:fullscreen bind:this={root} data-testid="remote" data-session={id}>
  <div class="toolbar" role="toolbar" aria-label="Fjärrskrivbord">
    <div class="state">
      <span class="pill" class:ok={connected} class:bad={closed} data-testid="remote-status">
        <Circle size={7} fill="currentColor" strokeWidth={0} />
        {s?.status ?? ""}
      </span>
      {#if fbSize[0] > 0}
        <span class="res">{fbSize[0]} × {fbSize[1]}</span>
        {#if mode === "fit" && display.scale < 1 / dpr - 0.001}
          <span class="res">{Math.round(display.scale * dpr * 100)} %</span>
        {/if}
      {/if}
      {#if recording}
        <span class="rec" data-testid="remote-recording" title="Spelar in"><span class="rec-dot"></span>REC {elapsed}</span>
      {/if}
    </div>
    <div class="actions">
      <button class="btn ghost sm" title="Skicka Ctrl+Alt+Del" disabled={!connected} onclick={ctrlAltDel} data-testid="remote-cad">
        <Keyboard size={15} />Ctrl+Alt+Del
      </button>
      <button class="btn ghost sm icon" title="Skriv urklippets text (Ctrl+Skift+V)" aria-label="Skriv urklipp" disabled={!connected} onclick={typeClipboard}>
        <ClipboardPaste size={15} />
      </button>
      <span class="sep"></span>
      <div class="seg" role="group" aria-label="Skalning">
        <button class:on={mode === "fit"} title="Anpassa till fönstret" onclick={() => setMode("fit")} data-testid="remote-fit"><Scan size={14} />Anpassa</button>
        <button class:on={mode === "native"} title="Verklig storlek med rullningslister" onclick={() => setMode("native")} data-testid="remote-native">1:1</button>
      </div>
      {#if info?.canResize}
        <button class="btn ghost sm icon" title="Anpassa upplösningen till fönstret (ansluter igen)" aria-label="Anpassa upplösning" onclick={() => reconnect(true)}>
          <MonitorCog size={15} />
        </button>
      {/if}
      <button class="btn ghost sm icon" title={fullscreen ? "Lämna helskärm (F11)" : "Helskärm (F11)"} aria-label="Helskärm" onclick={toggleFullscreen} data-testid="remote-fullscreen">
        {#if fullscreen}<Minimize size={15} />{:else}<Expand size={15} />{/if}
      </button>
      <span class="sep"></span>
      <button class="btn ghost sm icon" title="Spara skärmbild" aria-label="Skärmbild" disabled={!hasFrame} onclick={screenshot} data-testid="remote-screenshot">
        <Camera size={15} />
      </button>
      <button class="btn ghost sm" class:recording title={recording ? "Stoppa inspelningen" : mayRecord ? "Spela in sessionen (5 bilder/s)" : "Du får inte spela in sessioner (kräver behörigheten RecordVideos)"} disabled={(!connected || !mayRecord) && !recording} onclick={toggleRecord} data-testid="remote-record">
        {#if recording}<Square size={13} fill="currentColor" />Stoppa{:else}<Circle size={13} fill="currentColor" class="rec-icon" />Spela in{/if}
      </button>
      <div class="menu-wrap">
        <button class="btn ghost sm icon" title="Fler alternativ" aria-label="Fler alternativ" onclick={(e) => (e.stopPropagation(), (menuOpen = !menuOpen))} data-testid="remote-more">
          <EllipsisVertical size={15} />
        </button>
        {#if menuOpen}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div class="menu" role="menu" tabindex="-1" onclick={(e) => e.stopPropagation()}>
            <label class="menu-item">
              <input type="checkbox" checked={settings.autoRecord && mayRecord} disabled={!mayRecord} onchange={(e) => setAutoRecord(e.currentTarget.checked)} data-testid="remote-autorecord" />
              <span>Spela in RDP/VNC automatiskt</span>
            </label>
            {#if !mayRecord}
              <div class="menu-note" data-testid="remote-record-denied">Inspelning kräver behörigheten RecordVideos i den här miljön.</div>
            {/if}
            <label class="menu-item">
              <input type="checkbox" checked={settings.clipboard} onchange={(e) => setClipboard(e.currentTarget.checked)} data-testid="remote-clipboard" />
              <span>Dela urklipp med fjärrdatorn</span>
            </label>
            {#if info?.lastRecording}
              <div class="menu-note" title={info.lastRecording}>Senaste: {info.lastRecording}</div>
            {/if}
          </div>
        {/if}
      </div>
    </div>
  </div>

  <div class="viewport" class:native={mode === "native"} bind:this={viewport}>
    <div class="stage" style:width="{display.w}px" style:height="{display.h}px">
      <canvas
        bind:this={canvas}
        class:focused
        class:hidden={!hasFrame}
        style:width="{display.w}px"
        style:height="{display.h}px"
        style:cursor={remoteCursor}
        tabindex="0"
        data-testid="remote-canvas"
        onkeydown={onKeyDown}
        onkeyup={onKeyUp}
        onpointermove={onPointerMove}
        onpointerdown={onPointerDown}
        onpointerup={onPointerUp}
        onwheel={onWheel}
        onfocus={onFocus}
        onblur={onBlur}
        oncontextmenu={(e) => e.preventDefault()}
        onmouseup={blockHistoryButton}
        onauxclick={blockHistoryButton}
      ></canvas>
    </div>

    {#if closed}
      <div class="overlay" data-testid="remote-overlay">
        <div class="card">
          <div class="badge bad"><Unplug size={20} /></div>
          <div class="title">Frånkopplad</div>
          <div class="detail" data-testid="remote-error">{(s?.status ?? "").replace(/^Frånkopplad:?\s*/, "") || "Sessionen avslutades."}</div>
          <form class="retry" onsubmit={(e) => (e.preventDefault(), reconnect())}>
            {#if authFailed}
              <input class="input" type="password" placeholder="Nytt lösenord" bind:value={retryPassword} data-testid="remote-retry-password" aria-label="Nytt lösenord" />
            {/if}
            <div class="buttons">
              <button class="btn primary" type="submit" data-testid="remote-reconnect"><RotateCw size={15} />Anslut igen</button>
              <button class="btn" type="button" onclick={() => app.closeTab(tab.key)}><X size={15} />Stäng flik</button>
            </div>
          </form>
        </div>
      </div>
    {:else if !connected || !hasFrame}
      <div class="overlay soft" data-testid="remote-overlay">
        <div class="card">
          <div class="spinner" aria-hidden="true"></div>
          <div class="title">{connected ? "Väntar på bild…" : "Ansluter"}</div>
          <div class="detail">{s?.status ?? ""}</div>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  .remote {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    height: 44px;
    padding: 0 var(--space-2) 0 var(--space-3);
    border-bottom: 1px solid var(--border);
    background: var(--bg-elevated);
    flex: none;
  }
  .state {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-width: 0;
    flex: 1;
    font-size: var(--text-sm);
  }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    max-width: 420px;
    padding: 3px 10px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .pill :global(svg) {
    color: var(--warning);
    flex: none;
  }
  .pill.ok :global(svg) {
    color: var(--success);
  }
  .pill.bad :global(svg) {
    color: var(--danger);
  }
  .res {
    color: var(--text-faint);
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .rec {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 9px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--danger) 16%, transparent);
    color: var(--danger);
    font-size: var(--text-xs);
    font-weight: 700;
    letter-spacing: 0.04em;
    font-variant-numeric: tabular-nums;
  }
  .rec-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: currentColor;
    animation: pulse 1.2s ease-in-out infinite;
  }
  @keyframes pulse {
    50% {
      opacity: 0.25;
    }
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex: none;
  }
  .actions :global(.rec-icon) {
    color: var(--danger);
  }
  .btn.recording {
    color: var(--danger);
  }
  .sep {
    width: 1px;
    height: 18px;
    margin: 0 6px;
    background: var(--border);
  }
  .seg {
    display: inline-flex;
    padding: 2px;
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    border: 1px solid var(--border);
  }
  .seg button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 22px;
    padding: 0 9px;
    border: 0;
    border-radius: var(--radius-xs);
    background: none;
    color: var(--text-muted);
    font-size: var(--text-xs);
    font-weight: 500;
    cursor: pointer;
  }
  .seg button.on {
    background: var(--surface-active);
    color: var(--text);
  }
  .menu-wrap {
    position: relative;
  }
  .menu {
    position: absolute;
    right: 0;
    top: calc(100% + 6px);
    z-index: 20;
    min-width: 260px;
    max-width: 380px;
    max-height: calc(100vh - 120px);
    overflow-y: auto;
    padding: 6px;
    border-radius: var(--radius-md);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    box-shadow: var(--shadow-lg);
  }
  .menu-item {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    border-radius: var(--radius-sm);
    font-size: var(--text-sm);
    cursor: pointer;
  }
  .menu-item:hover {
    background: var(--surface-hover);
  }
  .menu-item input {
    accent-color: var(--accent);
  }
  .menu-note {
    padding: 4px 10px 6px;
    color: var(--text-faint);
    font-size: var(--text-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .viewport {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    overflow: hidden;
    background:
      radial-gradient(circle at 50% 40%, color-mix(in srgb, var(--accent) 6%, transparent), transparent 60%),
      var(--bg-sunken);
  }
  .viewport.native {
    overflow: auto;
  }
  .stage {
    margin: auto;
    flex: none;
    box-shadow: 0 10px 40px -12px rgba(0, 0, 0, 0.6);
  }
  canvas {
    display: block;
    outline: none;
    cursor: default;
    background: #000;
    touch-action: none;
  }
  canvas.hidden {
    visibility: hidden;
  }
  .overlay {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    overflow: auto;
    padding: 16px;
    background: var(--scrim);
    backdrop-filter: blur(3px);
    animation: fade 160ms var(--ease);
  }
  .overlay.soft {
    background: transparent;
    backdrop-filter: none;
  }
  .card {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 10px;
    min-width: 300px;
    max-width: 480px;
    padding: 28px 32px;
    border-radius: var(--radius-lg);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    box-shadow: var(--shadow-lg);
    text-align: center;
  }
  .title {
    font-family: var(--font-display);
    font-size: var(--text-lg);
    font-weight: 600;
  }
  .detail {
    color: var(--text-muted);
    font-size: var(--text-sm);
    user-select: text;
    overflow-wrap: anywhere;
  }
  .badge {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent);
  }
  .badge.bad {
    background: color-mix(in srgb, var(--danger) 14%, transparent);
    color: var(--danger);
  }
  .retry {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-3);
    width: 100%;
    margin-top: 8px;
  }
  .retry .input {
    max-width: 280px;
  }
  .buttons {
    display: flex;
    justify-content: center;
    gap: var(--space-2);
  }
  .spinner {
    width: 30px;
    height: 30px;
    border-radius: 50%;
    border: 3px solid var(--border-strong);
    border-top-color: var(--accent);
    animation: spin 0.9s linear infinite;
    margin-bottom: 4px;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  /* Helskärm: bara fjärrskärmen; verktygsraden glider fram vid överkanten. */
  .remote.fullscreen .toolbar {
    position: absolute;
    top: 0;
    left: 50%;
    z-index: 10;
    transform: translate(-50%, calc(-100% + 6px));
    border: 1px solid var(--border);
    border-top: 0;
    border-radius: 0 0 var(--radius-md) var(--radius-md);
    box-shadow: var(--shadow-lg);
    width: min(1100px, 96vw);
    transition: transform 160ms var(--ease);
  }
  .remote.fullscreen .toolbar:hover,
  .remote.fullscreen .toolbar:focus-within {
    transform: translate(-50%, 0);
  }
  .remote.fullscreen .viewport {
    background: #000;
  }
  .remote.fullscreen .stage {
    box-shadow: none;
  }
</style>
