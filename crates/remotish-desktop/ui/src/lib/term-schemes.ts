// Färgscheman för terminalen. Namnen följer
// vanliga terminalscheman där det finns en motsvarighet; `null` = appens tema.

import type { ITheme } from "@xterm/xterm";

const ansi = (c: string[]) => ({
  black: c[0], red: c[1], green: c[2], yellow: c[3], blue: c[4], magenta: c[5], cyan: c[6], white: c[7],
  brightBlack: c[8], brightRed: c[9], brightGreen: c[10], brightYellow: c[11], brightBlue: c[12], brightMagenta: c[13], brightCyan: c[14], brightWhite: c[15],
});

/** Windows-konsolens traditionella ANSI-palett. */
const TRADITIONAL = ["#000000", "#800000", "#008000", "#808000", "#000080", "#800080", "#008080", "#c0c0c0", "#808080", "#ff0000", "#00ff00", "#ffff00", "#0000ff", "#ff00ff", "#00ffff", "#ffffff"];
const SOLARIZED = ["#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5", "#002b36", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3"];
const MONOKAI = ["#272822", "#f92672", "#a6e22e", "#f4bf75", "#66d9ef", "#ae81ff", "#a1efe4", "#f8f8f2", "#75715e", "#f92672", "#a6e22e", "#f4bf75", "#66d9ef", "#ae81ff", "#a1efe4", "#f9f8f5"];

export const COLOR_SCHEMES: Record<string, ITheme> = {
  Traditional: { background: "#000000", foreground: "#c0c0c0", cursor: "#c0c0c0", ...ansi(TRADITIONAL) },
  "White / Black": { background: "#000000", foreground: "#ffffff", cursor: "#ffffff", ...ansi(TRADITIONAL) },
  "Black / White": { background: "#ffffff", foreground: "#000000", cursor: "#000000", ...ansi(TRADITIONAL) },
  "Green / Black": { background: "#000000", foreground: "#00ff00", cursor: "#00ff00", ...ansi(TRADITIONAL) },
  "Yellow / Black": { background: "#000000", foreground: "#ffff00", cursor: "#ffff00", ...ansi(TRADITIONAL) },
  "Floral White / Dark Cyan": { background: "#008b8b", foreground: "#fffaf0", cursor: "#fffaf0", ...ansi(TRADITIONAL) },
  "Solarized Dark": { background: "#002b36", foreground: "#839496", cursor: "#93a1a1", ...ansi(SOLARIZED) },
  "Solarized Light": { background: "#fdf6e3", foreground: "#657b83", cursor: "#586e75", ...ansi(SOLARIZED) },
  Monokai: { background: "#272822", foreground: "#f8f8f2", cursor: "#f8f8f0", ...ansi(MONOKAI) },
};

export const SCHEME_NAMES = Object.keys(COLOR_SCHEMES);
