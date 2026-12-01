<script lang="ts">
  // Terminalvy: xterm.js ritar byteströmmen från Rust-sessionen. Inmatning skickas tillbaka.
  // Tangentmappningen kommer från backenden och fångas innan xterm.js ser
  // tangenten. Vid återanslutning byts sessions-id och samma vy kopplas till den nya sessionen.
  import { onMount } from "svelte";
  import { Terminal, type IDisposable } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import { WebglAddon } from "@xterm/addon-webgl";
  import { Unicode11Addon } from "@xterm/addon-unicode11";
  import { SearchAddon } from "@xterm/addon-search";
  import { api } from "../lib/api";
  import { termApi, type KeyBinding, type TermInfo } from "../lib/api-term";
  import { app } from "../lib/state.svelte";
  import { term as termState } from "../lib/term-state.svelte";
  import { COLOR_SCHEMES } from "../lib/term-schemes";
  import { crtApi } from "../lib/api-crt";

  let {
    id,
    active,
    fontSize = 14,
    keymap = [],
    view,
    onzoom,
    onfind,
    oncontext,
    onpasteconfirm,
  }: {
    id: number;
    active: boolean;
    fontSize?: number;
    keymap?: KeyBinding[];
    /** Utseende och nyckelord från anslutningen (utseende och nyckelordsmarkering). */
    view?: TermInfo;
    /** Fråga före flerradsinklistring (fråga vid flerradsinklistring); svarar sant för att klistra in. */
    onpasteconfirm?: (lines: number) => Promise<boolean>;
    onzoom?: (delta: number | null) => void;
    onfind?: () => void;
    oncontext?: (e: MouseEvent) => void;
  } = $props();

  let host: HTMLDivElement;
  let term: Terminal | null = null;
  let fit: FitAddon | null = null;
  let search: SearchAddon | null = null;
  let attached = -1;

  // Svar på terminalfrågor (DSR, DA, OSC-färgfrågor) ger backendens emulator; xterm.js egna
  // svar filtreras bort så att servern inte får dubbla svar.
  const QUERY_REPLY = /^(\x1b\[\??\d+;\d+R|\x1b\[[?>]?[\d;]*c|\x1b\][\d;]+;rgb:[^\x07\x1b]*(\x07|\x1b\\)|\x1b\[\?[\d;]+\$y|\x1b\[[IO])$/;

  function theme() {
    const css = getComputedStyle(document.documentElement);
    const v = (n: string) => css.getPropertyValue(n).trim();
    const light = app.theme === "light";
    const scheme = view?.colorScheme ? COLOR_SCHEMES[view.colorScheme] : undefined;
    if (scheme) return { ...scheme, cursorAccent: scheme.background, selectionBackground: "rgba(128,128,160,0.40)" };
    return {
      background: v("--term-bg"),
      foreground: v("--term-fg"),
      cursor: v("--accent"),
      cursorAccent: v("--term-bg"),
      selectionBackground: light ? "rgba(91,95,232,0.22)" : "rgba(124,131,255,0.30)",
      black: light ? "#1f2328" : "#1b2029",
      red: light ? "#cf222e" : "#ff6b6b",
      green: light ? "#1a7f37" : "#3ecf8e",
      yellow: light ? "#9a6700" : "#f5b544",
      blue: light ? "#0969da" : "#6aa7ff",
      magenta: light ? "#8250df" : "#c792ea",
      cyan: light ? "#1b7c83" : "#56d4dd",
      white: light ? "#6e7781" : "#d8dee9",
      brightBlack: light ? "#57606a" : "#5c6773",
      brightRed: light ? "#a40e26" : "#ff8787",
      brightGreen: light ? "#2da44e" : "#69e0a8",
      brightYellow: light ? "#bf8700" : "#ffd36b",
      brightBlue: light ? "#218bff" : "#8ec1ff",
      brightMagenta: light ? "#a475f9" : "#dcb3ff",
      brightCyan: light ? "#3192aa" : "#7ee8ee",
      brightWhite: light ? "#8c959f" : "#ffffff",
    };
  }

  function refit() {
    if (!term || !fit || !host || host.clientWidth === 0) return;
    fit.fit();
  }

  /** Tangentkombination i samma form som backendens tangentmappning ("Ctrl+Shift+F5"). */
  function comboOf(e: KeyboardEvent): string {
    const parts: string[] = [];
    if (e.ctrlKey) parts.push("Ctrl");
    if (e.altKey) parts.push("Alt");
    if (e.shiftKey) parts.push("Shift");
    let k = e.key;
    if (/^Key[A-Z]$/.test(e.code)) k = e.code.slice(3);
    else if (/^Digit\d$/.test(e.code)) k = e.code.slice(5);
    else if (k === " ") k = "Space";
    else if (k.length === 1) k = k.toUpperCase();
    parts.push(k);
    return parts.join("+");
  }

  // ---------- åtgärder för verktygsfält och snabbmeny ----------

  // Urklippet går via backenden (Windows urklipp), så att kopiering fungerar även utan fokus.
  export function copy() {
    const sel = term?.getSelection() ?? "";
    if (sel) termApi.clipboardSet(sel).catch((e) => app.toast(String(e), "error"));
    return sel.length > 0;
  }

  /** Klistrar in urklippet med inställda fördröjningar och fråga vid flera rader (term_options.rs). */
  export async function paste() {
    const t = await termApi.clipboardGet().catch(() => "");
    term?.focus();
    if (!t) return;
    const lines = t.replace(/\r?\n$/, "").split(/\r?\n|\r/).length;
    const limit = termState.prefs.multilinePasteConfirm;
    if (limit !== null && limit !== undefined && lines > 1 && lines >= limit && onpasteconfirm && !(await onpasteconfirm(lines))) return;
    await termApi.paste(id, t).catch((e) => app.toast(String(e), "error"));
  }

  /** "Klistra in som citat": urklippet med citattecken (crt_ui.rs). */
  export async function pasteQuoted() {
    const t = await termApi.clipboardGet().catch(() => "");
    term?.focus();
    if (t) await crtApi.pasteQuoted(id, t).catch((e) => app.toast(String(e), "error"));
  }

  /** Markerad text (för utskrift av markeringen). */
  export function selection() {
    return term?.getSelection() ?? "";
  }

  // ---------- nyckelordsmarkering ----------

  type Rule = { re: RegExp; color: string };
  let rules: Rule[] = [];
  let decorations = new Map<number, IDisposable[]>();
  let scanned = 0;
  let scanQueued = false;

  function buildRules() {
    const flags = view?.keywordsMatchCase ? "g" : "gi";
    rules = [];
    for (const k of view?.keywords ?? []) {
      if (!k.text) continue;
      try {
        const src = k.regex ? k.text : `(?<![\\w])${k.text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?![\\w])`;
        rules.push({ re: new RegExp(src, flags), color: /^#[0-9a-f]{6}$/i.test(k.color ?? "") ? k.color! : "#f5b544" });
      } catch {
        // ogiltigt reguljärt uttryck: hoppas över
      }
    }
    for (const d of decorations.values()) d.forEach((x) => x.dispose());
    decorations = new Map();
    scanned = 0;
    queueScan();
  }

  function queueScan() {
    if (scanQueued) return;
    scanQueued = true;
    requestAnimationFrame(() => {
      scanQueued = false;
      scanKeywords();
    });
  }

  function scanKeywords() {
    const w = window as unknown as { __remotishKeywordHits?: Record<number, number> };
    if (!term || !rules.length) {
      (w.__remotishKeywordHits ??= {})[id] = 0;
      return;
    }
    const buf = term.buffer.active;
    const cursor = buf.baseY + buf.cursorY;
    const from = Math.max(0, Math.min(scanned, cursor), buf.length - term.rows - 500);
    for (let y = from; y < buf.length; y++) {
      decorations.get(y)?.forEach((d) => d.dispose());
      decorations.delete(y);
      const text = buf.getLine(y)?.translateToString(true) ?? "";
      if (!text.trim()) continue;
      const taken: [number, number][] = [];
      const made: IDisposable[] = [];
      for (const r of rules) {
        r.re.lastIndex = 0;
        for (const m of text.matchAll(r.re)) {
          const start = m.index ?? 0;
          const len = m[0].length;
          if (!len || taken.some(([a, b]) => start < b && start + len > a)) continue;
          taken.push([start, start + len]);
          const marker = term.registerMarker(y - cursor);
          if (!marker) continue;
          const d = term.registerDecoration({ marker, x: start, width: len, foregroundColor: r.color, layer: "top" });
          if (d) {
            d.onRender((el) => el.classList.add("kw-hit"));
            made.push(d, marker);
          } else marker.dispose();
        }
      }
      if (made.length) decorations.set(y, made);
    }
    scanned = cursor;
    let hits = 0;
    for (const d of decorations.values()) hits += d.length / 2;
    (w.__remotishKeywordHits ??= {})[id] = hits;
  }

  export function selectAll() {
    term?.selectAll();
  }

  export function clear() {
    term?.clear();
    term?.focus();
  }

  export function hasSelection() {
    return !!term?.hasSelection();
  }

  export function find(text: string, backwards = false, opts: { caseSensitive?: boolean; regex?: boolean } = {}) {
    if (!search || !text) return false;
    const o = {
      caseSensitive: opts.caseSensitive,
      regex: opts.regex,
      decorations: { matchBackground: "#f5b54455", activeMatchBackground: "#f5b544", matchOverviewRuler: "#f5b544", activeMatchColorOverviewRuler: "#f5b544" },
    };
    return backwards ? search.findPrevious(text, o) : search.findNext(text, o);
  }

  export function clearFind() {
    search?.clearDecorations();
    term?.clearSelection();
  }

  export function focus() {
    term?.focus();
  }

  /** Rullningslisten (SB_* via Screen.SendSpecial). */
  export function scroll(kind: string) {
    if (!term) return;
    const half = Math.max(1, Math.floor(term.rows / 2));
    switch (kind) {
      case "SB_BEGIN": term.scrollToTop(); break;
      case "SB_END": term.scrollToBottom(); break;
      case "SB_LINE_UP": term.scrollLines(-1); break;
      case "SB_LINE_DOWN": term.scrollLines(1); break;
      case "SB_PAGE_UP": term.scrollPages(-1); break;
      case "SB_PAGE_DOWN": term.scrollPages(1); break;
      case "SB_HALF_PAGE_UP": term.scrollLines(-half); break;
      case "SB_HALF_PAGE_DOWN": term.scrollLines(half); break;
    }
  }

  // ---------- emuleringar (emulation.rs) ----------

  const NAMED_KEYS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown", "Insert", "Delete", "Pause"]);
  const VT_KEYPAD = new Set(["vt100", "vt102", "vt220", "vt320", "linux"]);
  const WYSE = new Set(["wy50", "wy60", "tvi910", "tvi925"]);

  /** Tangenter som emuleringen kodar själv (i stället för xterm.js): funktions- och
   *  redigeringstangenter, den numeriska delen för VT-terminalerna, Backsteg för Wyse/TVI och
   *  Enter/Tab/Esc/Backsteg för TN3270. `null` = xterm.js sköter tangenten. */
  function emulationKey(e: KeyboardEvent): string | null {
    const emu = view?.emulation;
    if (!emu || emu === "xterm") return null;
    if (/^F([1-9]|1\d|2[0-4])$/.test(e.key) || NAMED_KEYS.has(e.key)) return e.key;
    if (e.code === "NumpadEnter" && (emu === "tn3270" || VT_KEYPAD.has(emu))) return e.code;
    if (VT_KEYPAD.has(emu) && (e.code === "NumLock" || /^Numpad(\d|Decimal|Add|Subtract|Multiply|Divide)$/.test(e.code))) {
      // Ctrl+Numpad +/- är zoom i appen.
      if (e.ctrlKey && (e.code === "NumpadAdd" || e.code === "NumpadSubtract")) return null;
      return e.code;
    }
    if (e.key === "Backspace" && (WYSE.has(emu) || emu === "tn3270")) return "Backspace";
    if (emu === "tn3270" && ["Enter", "Tab", "Escape"].includes(e.key)) return e.key;
    return null;
  }

  /** Lokala åtgärder från tangentfiler (rulla historiken). */
  function localAction(a: string | null) {
    if (!term || !a) return;
    if (a === "scrollPageUp") term.scrollPages(-1);
    else if (a === "scrollPageDown") term.scrollPages(1);
    else if (a === "scrollLineUp") term.scrollLines(-1);
    else if (a === "scrollLineDown") term.scrollLines(1);
    else if (a === "scrollEnd") term.scrollToBottom();
  }

  // ---------- klocka (ljudsignal / visuell signal) ----------

  let flash = $state(false);
  let audio: AudioContext | null = null;

  function ring() {
    const w = window as unknown as { __remotishBells?: Record<number, { audible: number; visual: number }> };
    const count = ((w.__remotishBells ??= {})[id] ??= { audible: 0, visual: 0 });
    if (view?.bellAudible ?? true) {
      count.audible++;
      // Helhetstesterna (fönster i bakgrunden) räknar bara; inget ljud för den som arbetar vid datorn.
      if (!view?.bellQuiet) beep();
    }
    if (view?.bellVisual) {
      count.visual++;
      flash = true;
      setTimeout(() => (flash = false), 180);
    }
  }

  function beep() {
    try {
      audio ??= new AudioContext();
      const osc = audio.createOscillator();
      const gain = audio.createGain();
      osc.frequency.value = 880;
      gain.gain.value = 0.08;
      osc.connect(gain).connect(audio.destination);
      osc.start();
      osc.stop(audio.currentTime + 0.12);
    } catch {
      // inget ljud tillgängligt
    }
  }

  onMount(() => {
    term = new Terminal({
      fontFamily: getComputedStyle(document.documentElement).getPropertyValue("--font-mono"),
      fontSize,
      lineHeight: 1.15,
      cursorBlink: true,
      cursorStyle: "bar",
      scrollback: 10000,
      allowProposedApi: true,
      theme: theme(),
      macOptionIsMeta: true,
      rightClickSelectsWord: false,
    });
    fit = new FitAddon();
    term.loadAddon(fit);
    search = new SearchAddon();
    term.loadAddon(search);
    const unicode = new Unicode11Addon();
    term.loadAddon(unicode);
    term.unicode.activeVersion = "11";
    term.open(host);
    try {
      term.loadAddon(new WebglAddon());
    } catch {
      // Utan WebGL ritar xterm.js med DOM; fungerar men långsammare.
    }
    term.onData((d) => {
      if (QUERY_REPLY.test(d)) return;
      api.termInput(id, d);
    });
    term.onResize(({ cols, rows }) => api.termResize(id, cols, rows));
    term.onBell(() => ring());
    term.onWriteParsed(() => queueScan());
    // Kopiera vid markering.
    term.onSelectionChange(() => {
      if (termState.prefs.copyOnSelect && term?.hasSelection()) copy();
    });
    // xterm.js egen inklistring (Ctrl+V i webbvyn) går också via backenden.
    host.addEventListener("paste", (e) => {
      e.preventDefault();
      e.stopPropagation();
      paste();
    }, true);
    buildRules();
    term.attachCustomKeyEventHandler((e) => {
      const down = e.type === "keydown";
      // Tangentmappning från anslutningens inställningar.
      if (keymap.length && (down || e.type === "keypress")) {
        const combo = comboOf(e);
        const hit = keymap.find((k) => k.combo === combo);
        if (hit) {
          if (down) {
            e.preventDefault();
            termApi.send({ kind: "one", id }, hit.data, true);
          }
          return false;
        }
      }
      // Emuleringens tangenter (VT220, SCO ANSI, Wyse, TVI, TN3270 …) kodas i backenden.
      const emuKey = emulationKey(e);
      if (emuKey && (down || e.type === "keypress")) {
        if (down) {
          e.preventDefault();
          termApi
            .key(id, emuKey, { shift: e.shiftKey, ctrl: e.ctrlKey, alt: e.altKey })
            .then(localAction)
            .catch((err) => app.toast(String(err), "error"));
        }
        return false;
      }
      if (!down) return true;
      const mod = e.ctrlKey && !e.altKey;
      // Kopiera markering med Ctrl+Shift+C, klistra in med Ctrl+Shift+V (som Windows Terminal).
      if (mod && e.shiftKey && e.code === "KeyC") {
        copy();
        return false;
      }
      if (mod && e.shiftKey && e.code === "KeyV") {
        e.preventDefault();
        paste();
        return false;
      }
      if (mod && e.shiftKey && e.code === "KeyF") {
        e.preventDefault();
        e.stopPropagation();
        onfind?.();
        return false;
      }
      if (mod && !e.shiftKey && (e.key === "=" || e.key === "+" || e.code === "NumpadAdd")) {
        e.preventDefault();
        onzoom?.(1);
        return false;
      }
      if (mod && !e.shiftKey && (e.key === "-" || e.code === "NumpadSubtract")) {
        e.preventDefault();
        onzoom?.(-1);
        return false;
      }
      if (mod && !e.shiftKey && e.key === "0") {
        e.preventDefault();
        onzoom?.(null);
        return false;
      }
      return true;
    });
    const ro = new ResizeObserver(() => refit());
    ro.observe(host);
    requestAnimationFrame(refit);
    return () => {
      ro.disconnect();
      delete (window as unknown as { __remotishTerms?: Record<number, Terminal> }).__remotishTerms?.[attached];
      term?.dispose();
      term = null;
    };
  });

  // Koppla vyn till sessionen (även efter återanslutning, då id byts).
  $effect(() => {
    const sid = id;
    if (!term || sid === attached) return;
    const w = window as unknown as { __remotishTerms?: Record<number, Terminal> };
    if (attached >= 0) {
      delete w.__remotishTerms?.[attached];
      term.write("\r\n\x1b[2m── Återansluter ──\x1b[0m\r\n");
    }
    attached = sid;
    // Testkrok: helhetstesterna läser vad xterm.js faktiskt visar.
    (w.__remotishTerms ??= {})[sid] = term;
    api.termAttach(sid, (data) => {
      if (attached === sid) term?.write(data);
    });
    api.termResize(sid, term.cols, term.rows);
  });

  $effect(() => {
    if (active && term) {
      requestAnimationFrame(() => {
        refit();
        term?.focus();
      });
      termApi.focus(id);
    }
  });

  $effect(() => {
    void app.theme;
    void view?.colorScheme;
    if (term) term.options.theme = theme();
  });

  // Terminalens utseende: typsnitt, markör och rullningshistorik per anslutning.
  $effect(() => {
    if (!term) return;
    const font = view?.fontFamily || getComputedStyle(document.documentElement).getPropertyValue("--font-mono");
    if (term.options.fontFamily !== font) {
      term.options.fontFamily = font;
      requestAnimationFrame(refit);
    }
    const style = view?.cursorStyle;
    term.options.cursorStyle = style === "block" || style === "underline" ? style : "bar";
    term.options.cursorBlink = view?.cursorBlink ?? true;
    if (view?.scrollback && term.options.scrollback !== view.scrollback) term.options.scrollback = view.scrollback;
  });

  $effect(() => {
    void view?.keywords;
    void view?.keywordsMatchCase;
    if (term) buildRules();
  });

  $effect(() => {
    const size = fontSize;
    if (term && term.options.fontSize !== size) {
      term.options.fontSize = size;
      requestAnimationFrame(refit);
    }
  });
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="term"
  class:bell-flash={flash}
  bind:this={host}
  data-testid="terminal"
  data-session={id}
  oncontextmenu={(e) => {
    e.preventDefault();
    // Högerklick klistrar in (om inställt); Skift+högerklick visar menyn.
    if (termState.prefs.pasteOnRightClick && !e.shiftKey) paste();
    else oncontext?.(e);
  }}
></div>

<style>
  .term {
    position: absolute;
    inset: 0;
    padding: 10px 4px 4px 12px;
    background: var(--term-bg);
  }
  /* Visuell signal: fönstret blinkar till. */
  .term.bell-flash {
    filter: invert(0.85) hue-rotate(180deg);
  }
  .term :global(.xterm) {
    height: 100%;
  }
  .term :global(.xterm-viewport) {
    background: transparent !important;
  }
</style>
