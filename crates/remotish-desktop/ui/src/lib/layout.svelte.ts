// Flikgrupper och sida vid sida (flikgrupper, Fönster → Under varandra/
// Tile Horizontally/Cascade). Fliklistan ligger i `app.tabs`; här finns bara vilken grupp varje
// flik hör till, gruppernas riktning, gruppernas aktiva flik och visningsläget.

import { app, type Tab } from "./state.svelte";

/** `tabs`: flikar (med flikgrupper), `tile-v`: sessionerna under varandra, `tile-h`: bredvid
 *  varandra, `grid`: rutnät, `cascade`: överlappande. */
export type LayoutMode = "tabs" | "tile-v" | "tile-h" | "grid" | "cascade";
/** Flikgruppernas riktning: `row` = sida vid sida (ny grupp till höger), `column` = under varandra. */
export type GroupDir = "row" | "column";

function stored<T>(key: string, fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return v === null ? fallback : (JSON.parse(v) as T);
  } catch {
    return fallback;
  }
}

function store(key: string, v: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(v));
  } catch {
    // utan lagring gäller valet bara den här gången
  }
}

export const LAYOUT_LABELS: Record<LayoutMode, string> = {
  tabs: "Flikar",
  "tile-v": "Sida vid sida, under varandra",
  "tile-h": "Sida vid sida, bredvid varandra",
  grid: "Rutnät",
  cascade: "Överlappande",
};

class LayoutState {
  mode = $state<LayoutMode>(stored("remotish-layout", "tabs"));
  dir = $state<GroupDir>(stored("remotish-group-dir", "row"));
  /** Flikens grupp (saknas = grupp 0). */
  group = $state<Record<string, number>>({});
  /** Den synliga fliken i varje grupp. */
  groupActive = $state<Record<number, string>>({});

  setMode(m: LayoutMode) {
    this.mode = m;
    store("remotish-layout", m);
  }

  groupOf(key: string): number {
    return this.group[key] ?? 0;
  }

  /** Grupperna i ordning (minst en). */
  groups(): number[] {
    const gs = [...new Set(app.tabs.map((t) => this.groupOf(t.key)))].sort((a, b) => a - b);
    return gs.length ? gs : [0];
  }

  /** Flikarna i gruppordning (flikfältet och flikytorna visas i samma ordning). */
  ordered(): Tab[] {
    const gs = this.groups();
    return gs.flatMap((g) => app.tabs.filter((t) => this.groupOf(t.key) === g));
  }

  tabsIn(g: number): Tab[] {
    return app.tabs.filter((t) => this.groupOf(t.key) === g);
  }

  /** Den synliga fliken i gruppen. */
  shownIn(g: number): string | undefined {
    const tabs = this.tabsIn(g);
    const k = this.groupActive[g];
    return tabs.some((t) => t.key === k) ? k : tabs[0]?.key;
  }

  /** Den aktiva fliken visas i sin grupp. */
  noteActive(key: string) {
    const g = this.groupOf(key);
    if (this.groupActive[g] !== key) this.groupActive[g] = key;
  }

  /** Flyttar fliken till en grupp; tomma grupper försvinner och numren packas. */
  moveToGroup(key: string, g: number) {
    this.group[key] = g;
    this.groupActive[g] = key;
    this.compact();
    app.active = key;
  }

  /** Ny flikgrupp till höger (`row`) eller nedanför (`column`), som när en flik dras till kanten. */
  newGroup(key: string, dir: GroupDir) {
    // En riktning åt gången: finns redan grupper läggs de om i den nya riktningen.
    this.setDir(dir);
    const next = Math.max(...this.groups()) + 1;
    this.moveToGroup(key, next);
  }

  setDir(d: GroupDir) {
    this.dir = d;
    store("remotish-group-dir", d);
  }

  /** "Samla i en flikgrupp". */
  single() {
    this.group = {};
    this.groupActive = { 0: app.active };
  }

  private compact() {
    const gs = this.groups();
    const map = new Map(gs.map((g, i) => [g, i]));
    const group: Record<string, number> = {};
    for (const t of app.tabs) {
      const g = map.get(this.groupOf(t.key)) ?? 0;
      if (g) group[t.key] = g;
    }
    const active: Record<number, string> = {};
    for (const [g, k] of Object.entries(this.groupActive)) {
      const n = map.get(Number(g));
      if (n !== undefined) active[n] = k;
    }
    this.group = group;
    this.groupActive = active;
  }

  /** Flikar vars innehåll visas i lägena sida vid sida/överlappande (sessionerna). */
  tiled(): Tab[] {
    return this.ordered().filter((t) => t.session !== undefined);
  }

  /** Gäller sida vid sida just nu? (Kräver minst en session; annars visas flikar.) */
  tiling(): boolean {
    return this.mode !== "tabs" && this.tiled().length > 0;
  }
}

export const layout = new LayoutState();

/** Var flikytan för en flik ligger (CSS), eller null när den är dold. */
export function paneRect(tab: Tab, tabbar: number): Record<string, string> | null {
  if (layout.tiling()) {
    const tiles = layout.tiled();
    const i = tiles.findIndex((t) => t.key === tab.key);
    const top = `${tabbar}px`;
    const h = `(100% - ${tabbar}px)`;
    if (i < 0) {
      // Inställningar, redigerare … visas ovanpå sessionerna när de är aktiva.
      return app.active === tab.key ? { left: "0", top, width: "100%", height: `calc${h}`, "z-index": "50" } : null;
    }
    const n = tiles.length;
    if (layout.mode === "cascade") {
      const step = 28;
      return {
        left: `${i * step}px`,
        top: `calc(${top} + ${i * step}px)`,
        width: `calc(78% - ${0}px)`,
        height: `calc(${h} * 0.78)`,
        "z-index": String(app.active === tab.key ? 40 : 10 + i),
      };
    }
    let cols = 1;
    let rows = 1;
    if (layout.mode === "tile-v") rows = n;
    else if (layout.mode === "tile-h") cols = n;
    else {
      cols = Math.ceil(Math.sqrt(n));
      rows = Math.ceil(n / cols);
    }
    const c = i % cols;
    const r = Math.floor(i / cols);
    return {
      left: `calc(100% * ${c} / ${cols})`,
      top: `calc(${top} + ${h} * ${r} / ${rows})`,
      width: `calc(100% / ${cols})`,
      height: `calc(${h} / ${rows})`,
    };
  }
  const gs = layout.groups();
  const g = layout.groupOf(tab.key);
  if (layout.shownIn(g) !== tab.key) return null;
  const i = Math.max(0, gs.indexOf(g));
  const n = gs.length;
  if (layout.dir === "row") return { left: `calc(100% * ${i} / ${n})`, top: `${tabbar}px`, width: `calc(100% / ${n})`, height: `calc(100% - ${tabbar}px)` };
  return { left: "0", top: `calc(100% * ${i} / ${n} + ${tabbar}px)`, width: "100%", height: `calc(100% / ${n} - ${tabbar}px)` };
}

/** Var flikgruppens flikfält ligger (CSS). I lägena sida vid sida finns ett gemensamt flikfält. */
export function tabbarRect(g: number, tabbar: number): Record<string, string> {
  const gs = layout.groups();
  const i = Math.max(0, gs.indexOf(g));
  const n = gs.length;
  if (layout.tiling() || n === 1) return { left: "0", top: "0", width: "100%", height: `${tabbar}px` };
  if (layout.dir === "row") return { left: `calc(100% * ${i} / ${n})`, top: "0", width: `calc(100% / ${n})`, height: `${tabbar}px` };
  return { left: "0", top: `calc(100% * ${i} / ${n})`, width: "100%", height: `${tabbar}px` };
}
