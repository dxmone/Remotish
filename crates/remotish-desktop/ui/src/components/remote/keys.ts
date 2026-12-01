// Tangentbord till fjärrsidan. Två lägen:
//
// - "keysym" (VNC, som remote_view.rs i det gamla gränssnittet): skrivbara tecken skickas som text
//   (keysym), övriga tangenter som namngivna tangenter.
// - "scancode" (RDP, som mstsc): den fysiska tangenten (KeyboardEvent.code) skickas som PC/AT
//   set 1-scancode och servern tolkar den med klientens tangentbordslayout, som skickas vid
//   anslutningen. Då fungerar Ctrl/Alt/Win-genvägar, tangentupprepning och program som läser
//   tangenttryck precis som i mstsc.
//
// Regeln för RDP (vad som blir scancode och vad som blir Unicode-tecken):
// 1. Tangenter utan tecken (Enter, piltangenter, F1–F12, Esc, Tab, modifierare, CapsLock …) och
//    alla tangenter med Ctrl, Alt eller Win nedtryckt: scancode.
// 2. Tecken med AltGr (t.ex. @ $ { \ | på svenskt tangentbord): scancode tillsammans med höger Alt,
//    så att serverns layout ger samma tecken.
// 3. Övriga tecken: scancode om den lokala layouten bekräftar att tangenten ger tecknet
//    (navigator.keyboard.getLayoutMap), annars Unicode-tecken. Unicode blir det alltså för tecken
//    från döda tangenter (é, ü, ~ …: den döda tangenten skickas inte, det sammansatta tecknet
//    skickas som Unicode), IME och tangenter som saknar scancode. Unicode kräver att servern
//    stöder Unicode-inmatning (Windows gör det, xrdp 0.9 gör det inte).
//
// Modifierare synkas när en annan tangent trycks, så att AltGr (som Windows rapporterar som
// Ctrl+Alt) kan ge rätt tecken utan att vänster Ctrl når fjärrsidan.

import type { RemoteInput } from "../../lib/api-remote";

type Mod = "Shift" | "Ctrl" | "Alt" | "Meta" | "AltGr";
const MODS: Mod[] = ["Shift", "Ctrl", "Alt", "Meta", "AltGr"];

export type KeyMode = "keysym" | "scancode";

const MODIFIERS: Record<string, Mod> = {
  ShiftLeft: "Shift",
  ShiftRight: "Shift",
  ControlLeft: "Ctrl",
  ControlRight: "Ctrl",
  AltLeft: "Alt",
  AltRight: "Alt",
  MetaLeft: "Meta",
  MetaRight: "Meta",
  OSLeft: "Meta",
  OSRight: "Meta",
};

/** Modifierarnas scancodes (vänster variant; AltGr = höger Alt). */
const MOD_SCANCODE: Record<Mod, [number, boolean]> = {
  Shift: [0x2a, false],
  Ctrl: [0x1d, false],
  Alt: [0x38, false],
  Meta: [0x5b, true],
  AltGr: [0x38, true],
};

/** KeyboardEvent.code → PC/AT set 1-scancode och om den är "extended" (E0-prefix). */
export const SCANCODES: Record<string, [number, boolean]> = {
  Escape: [0x01, false],
  Minus: [0x0c, false],
  Equal: [0x0d, false],
  Backspace: [0x0e, false],
  Tab: [0x0f, false],
  BracketLeft: [0x1a, false],
  BracketRight: [0x1b, false],
  Enter: [0x1c, false],
  ControlLeft: [0x1d, false],
  Semicolon: [0x27, false],
  Quote: [0x28, false],
  Backquote: [0x29, false],
  ShiftLeft: [0x2a, false],
  Backslash: [0x2b, false],
  Comma: [0x33, false],
  Period: [0x34, false],
  Slash: [0x35, false],
  ShiftRight: [0x36, false],
  NumpadMultiply: [0x37, false],
  AltLeft: [0x38, false],
  Space: [0x39, false],
  CapsLock: [0x3a, false],
  NumLock: [0x45, false],
  ScrollLock: [0x46, false],
  Numpad7: [0x47, false],
  Numpad8: [0x48, false],
  Numpad9: [0x49, false],
  NumpadSubtract: [0x4a, false],
  Numpad4: [0x4b, false],
  Numpad5: [0x4c, false],
  Numpad6: [0x4d, false],
  NumpadAdd: [0x4e, false],
  Numpad1: [0x4f, false],
  Numpad2: [0x50, false],
  Numpad3: [0x51, false],
  Numpad0: [0x52, false],
  NumpadDecimal: [0x53, false],
  IntlBackslash: [0x56, false],
  F11: [0x57, false],
  F12: [0x58, false],
  IntlRo: [0x73, false],
  IntlYen: [0x7d, false],
  NumpadEnter: [0x1c, true],
  ControlRight: [0x1d, true],
  NumpadDivide: [0x35, true],
  PrintScreen: [0x37, true],
  AltRight: [0x38, true],
  Home: [0x47, true],
  ArrowUp: [0x48, true],
  PageUp: [0x49, true],
  ArrowLeft: [0x4b, true],
  ArrowRight: [0x4d, true],
  End: [0x4f, true],
  ArrowDown: [0x50, true],
  PageDown: [0x51, true],
  Insert: [0x52, true],
  Delete: [0x53, true],
  MetaLeft: [0x5b, true],
  MetaRight: [0x5c, true],
  ContextMenu: [0x5d, true],
};
"QWERTYUIOP".split("").forEach((c, i) => (SCANCODES[`Key${c}`] = [0x10 + i, false]));
"ASDFGHJKL".split("").forEach((c, i) => (SCANCODES[`Key${c}`] = [0x1e + i, false]));
"ZXCVBNM".split("").forEach((c, i) => (SCANCODES[`Key${c}`] = [0x2c + i, false]));
"1234567890".split("").forEach((c, i) => (SCANCODES[`Digit${c}`] = [0x02 + i, false]));
for (let i = 1; i <= 10; i++) SCANCODES[`F${i}`] = [0x3a + i, false];

export function scancodeFor(code: string): [number, boolean] | null {
  return SCANCODES[code] ?? null;
}

/** Lokal layout: KeyboardEvent.code → tecknet tangenten ger utan modifierare. */
export type LayoutMap = { get(code: string): string | undefined } | null;

let layoutMap: LayoutMap = null;

/** Läser den lokala tangentbordslayouten (Chromium/WebView2). Utan den litar vi på den fysiska tangenten. */
export async function loadLayout(): Promise<LayoutMap> {
  try {
    const kb = (navigator as unknown as { keyboard?: { getLayoutMap?: () => Promise<LayoutMap> } }).keyboard;
    if (kb?.getLayoutMap) layoutMap = await kb.getLayoutMap();
  } catch {
    // inte tillgängligt
  }
  return layoutMap;
}

/** Ger tangenten `code` tecknet `key` med den lokala layouten? (Regel 3 ovan.) */
export function producesKey(code: string, key: string, shift: boolean, layout: LayoutMap): boolean {
  if (!layout) return true;
  const base = layout.get(code);
  if (base === undefined) return true;
  if (key.toLowerCase() === base.toLowerCase()) return true;
  // Skift + tangent vars grundtecken inte är en bokstav (Skift+7 = "/"): skifttecknet är okänt
  // för layoutkartan, men det är tangenten användaren tryckte.
  return shift && base.toLowerCase() === base.toUpperCase();
}

/** KeyboardEvent.key → backendens tangentnamn. */
const NAMED: Record<string, string> = {
  Enter: "Enter",
  Backspace: "Backspace",
  Tab: "Tab",
  Escape: "Escape",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  Insert: "Insert",
  Delete: "Delete",
};
for (let i = 1; i <= 12; i++) NAMED[`F${i}`] = `F${i}`;

/** Fysisk bokstavs-/siffertangent → tecken (för Ctrl/Alt + tangent, oberoende av layout). */
export function codeChar(code: string): string | null {
  const m = /^(?:Key([A-Z])|Digit(\d))$/.exec(code);
  return m ? (m[1] ?? m[2]).toLowerCase() : null;
}

export function namedKey(key: string): string | null {
  return NAMED[key] ?? null;
}

type KeyLike = Pick<KeyboardEvent, "code" | "key" | "shiftKey" | "ctrlKey" | "altKey" | "metaKey" | "repeat"> & {
  getModifierState(k: string): boolean;
};

type Want = Record<Mod, boolean>;

export class KeyboardMapper {
  private sent: Want = { Shift: false, Ctrl: false, Alt: false, Meta: false, AltGr: false };
  /** Win/Alt nedtryckt utan annan tangent: skickas ensam när den släpps (Startmenyn, menyrad). */
  private solo: Mod | null = null;
  /** Tangenter som skickats som scancode och ännu inte släppts (code → scancode). */
  private down = new Map<string, [number, boolean]>();

  constructor(
    private emit: (events: RemoteInput[]) => void,
    public mode: KeyMode = "keysym",
    private layout: () => LayoutMap = () => layoutMap,
  ) {}

  private modEvent(m: Mod, down: boolean): RemoteInput {
    if (this.mode === "scancode") {
      const [code, ext] = MOD_SCANCODE[m];
      return { t: "scancode", code, ext, down };
    }
    return { t: "key", key: m === "AltGr" ? "Alt" : m, down };
  }

  private sync(want: Want, out: RemoteInput[]) {
    for (const m of MODS) {
      if (want[m] !== this.sent[m]) {
        out.push(this.modEvent(m, want[m]));
        this.sent[m] = want[m];
      }
    }
  }

  /** RDP: skickar tangenten som scancode enligt regeln överst. Returnerar false för Unicode-reserven. */
  private scancodeKey(e: KeyLike, altGr: boolean, want: Want, out: RemoteInput[]): boolean {
    const sc = scancodeFor(e.code);
    if (!sc || e.key === "Dead" || e.key === "Process" || e.key === "Unidentified") return false;
    const printable = [...e.key].length === 1;
    if (printable && !want.Ctrl && !want.Alt && !want.Meta) {
      if (altGr) want.AltGr = true;
      else if (!producesKey(e.code, e.key, e.shiftKey, this.layout())) return false;
    }
    this.sync(want, out);
    out.push({ t: "scancode", code: sc[0], ext: sc[1], down: true });
    this.down.set(e.code, sc);
    return true;
  }

  /** Returnerar true om händelsen hanterades (och webbvyns standard ska stoppas). */
  keydown(e: KeyLike): boolean {
    const mod = MODIFIERS[e.code];
    if (mod) {
      if (!e.repeat) this.solo = mod === "Meta" || mod === "Alt" ? mod : null;
      return true;
    }
    this.solo = null;
    // AltGr: Windows rapporterar Ctrl+Alt; tecknet skiljer sig då från tangentens grundtecken.
    const altGr = e.getModifierState("AltGraph") || (e.ctrlKey && e.altKey && [...e.key].length === 1 && e.key.toLowerCase() !== codeChar(e.code));
    const want: Want = { Shift: e.shiftKey, Ctrl: e.ctrlKey && !altGr, Alt: e.altKey && !altGr, Meta: e.metaKey, AltGr: false };
    const out: RemoteInput[] = [];
    if (this.mode === "scancode" && this.scancodeKey(e, altGr, want, out)) {
      this.emit(out);
      return true;
    }
    const named = namedKey(e.key);
    if (named) {
      this.sync(want, out);
      out.push({ t: "key", key: named, down: true });
    } else if ([...e.key].length === 1) {
      if (want.Ctrl || want.Alt || want.Meta) {
        // Ctrl/Alt + tangent: tecknet för den fysiska tangenten med modifieraren nedtryckt.
        this.sync(want, out);
        out.push({ t: "text", text: codeChar(e.code) ?? e.key.toLowerCase() });
      } else {
        this.sync(want, out);
        out.push({ t: "text", text: e.key });
      }
    } else if (e.key === "Dead" || e.key === "Process" || e.key === "Unidentified") {
      return true; // döda tangenter: det sammansatta tecknet kommer med nästa tangent
    } else {
      return false;
    }
    this.emit(out);
    return true;
  }

  keyup(e: KeyLike): boolean {
    const mod = MODIFIERS[e.code];
    const out: RemoteInput[] = [];
    if (mod) {
      if (e.code === "AltRight" && this.sent.AltGr) {
        out.push(this.modEvent("AltGr", false));
        this.sent.AltGr = false;
      } else if (this.solo === mod && !this.sent[mod]) {
        out.push(this.modEvent(mod, true), this.modEvent(mod, false));
      } else if (this.sent[mod]) {
        out.push(this.modEvent(mod, false));
        this.sent[mod] = false;
      }
      this.solo = null;
    } else if (this.down.has(e.code)) {
      const [code, ext] = this.down.get(e.code)!;
      this.down.delete(e.code);
      out.push({ t: "scancode", code, ext, down: false });
    } else {
      const named = namedKey(e.key);
      if (!named) return [...e.key].length === 1;
      out.push({ t: "key", key: named, down: false });
    }
    if (out.length) this.emit(out);
    return true;
  }

  /** Synkar modifierare från en mushändelse (t.ex. Skift+klick). */
  syncFrom(e: Pick<MouseEvent, "shiftKey" | "ctrlKey" | "altKey" | "metaKey">, out: RemoteInput[]) {
    this.sync({ Shift: e.shiftKey, Ctrl: e.ctrlKey, Alt: e.altKey, Meta: e.metaKey, AltGr: false }, out);
  }

  /** Släpper alla tangenter och modifierare (fokus lämnar vyn). */
  releaseAll() {
    const out: RemoteInput[] = [];
    for (const [code, ext] of this.down.values()) out.push({ t: "scancode", code, ext, down: false });
    this.down.clear();
    this.sync({ Shift: false, Ctrl: false, Alt: false, Meta: false, AltGr: false }, out);
    this.solo = null;
    if (out.length) this.emit(out);
  }
}
