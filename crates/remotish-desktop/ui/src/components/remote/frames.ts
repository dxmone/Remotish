// Ritar bildmeddelanden från backenden (se src/remote.rs) på en canvas.
//
// Meddelande (little endian): huvud 12 byte [0x52, 1, bredd u16, höjd u16, antal u16, löpnummer u32],
// sedan per område 16 byte [x, y, b, h (u16), kodning u8 (0 RGBA, 1 PNG, 2 JPEG), 3 byte, längd u32] + data.
//
// Pekarmeddelande (RDP, kvitteras inte): 12 byte [0x50, 1, typ u8 (0 standard, 1 dold, 2 bild), 1 byte,
// b, h, hotspot x, hotspot y (u16)], sedan PNG för typ 2. Blir CSS-pekaren på canvasen.

export type FrameStats = {
  frames: number;
  rects: number;
  bytes: number;
  drawMs: number;
  maxDrawMs: number;
  /** performance.now() när det senaste bildmeddelandet kom fram respektive var ritat (mätningar). */
  lastArrival: number;
  lastDrawn: number;
};

type Item = { x: number; y: number; image?: ImageData; bitmap?: Promise<ImageBitmap> };

export class FrameRenderer {
  private queue: Promise<void> = Promise.resolve();
  private ctx: CanvasRenderingContext2D;
  stats: FrameStats = { frames: 0, rects: 0, bytes: 0, drawMs: 0, maxDrawMs: 0, lastArrival: 0, lastDrawn: 0 };

  constructor(
    private canvas: HTMLCanvasElement,
    /** Meddelandet är ritat (kvittens till backenden). */
    private onDrawn: (seq: number) => void,
    /** Bildbuffertens storlek ändrades. */
    private onSize: (w: number, h: number) => void,
    /** Fjärrsidans muspekare som CSS-värde för `cursor`. */
    private onPointer: (cursor: string) => void = () => {},
  ) {
    this.ctx = canvas.getContext("2d", { alpha: false })!;
  }

  /** Köar ett meddelande; meddelanden ritas i ordning. */
  push(data: ArrayBuffer) {
    const arrival = performance.now();
    if (data.byteLength >= 1 && new Uint8Array(data, 0, 1)[0] === 0x52) this.stats.lastArrival = arrival;
    this.queue = this.queue.then(() => this.draw(data)).catch((e) => console.error("Remotish: kunde inte rita bild", e));
  }

  private async pointer(buf: ArrayBuffer) {
    const dv = new DataView(buf);
    if (buf.byteLength < 12 || dv.getUint8(1) !== 1) return;
    const kind = dv.getUint8(2);
    if (kind === 1) return this.onPointer("none");
    if (kind !== 2 || buf.byteLength <= 12) return this.onPointer("default");
    const hx = dv.getUint16(8, true);
    const hy = dv.getUint16(10, true);
    const url = await new Promise<string>((resolve, reject) => {
      const r = new FileReader();
      r.onload = () => resolve(r.result as string);
      r.onerror = () => reject(r.error);
      r.readAsDataURL(new Blob([new Uint8Array(buf, 12)], { type: "image/png" }));
    });
    // Webbvyn visar pekarbilder upp till 128×128; större faller tillbaka på standardpilen.
    this.onPointer(`url("${url}") ${hx} ${hy}, default`);
  }

  private async draw(buf: ArrayBuffer) {
    const t0 = performance.now();
    const dv = new DataView(buf);
    if (buf.byteLength >= 1 && dv.getUint8(0) === 0x50) return this.pointer(buf);
    if (buf.byteLength < 12 || dv.getUint8(0) !== 0x52 || dv.getUint8(1) !== 1) return;
    const fw = dv.getUint16(2, true);
    const fh = dv.getUint16(4, true);
    const n = dv.getUint16(6, true);
    const seq = dv.getUint32(8, true);
    if (this.canvas.width !== fw || this.canvas.height !== fh) {
      this.canvas.width = fw;
      this.canvas.height = fh;
      this.onSize(fw, fh);
    }
    const items: Item[] = [];
    let off = 12;
    for (let i = 0; i < n && off + 16 <= buf.byteLength; i++) {
      const x = dv.getUint16(off, true);
      const y = dv.getUint16(off + 2, true);
      const w = dv.getUint16(off + 4, true);
      const h = dv.getUint16(off + 6, true);
      const enc = dv.getUint8(off + 8);
      const len = dv.getUint32(off + 12, true);
      const start = off + 16;
      off = start + len;
      if (off > buf.byteLength || w === 0 || h === 0) break;
      if (enc === 0) {
        items.push({ x, y, image: new ImageData(new Uint8ClampedArray(buf, start, len), w, h) });
      } else {
        // Avkodas parallellt av webbvyn; ritas i ordning nedan.
        const blob = new Blob([new Uint8Array(buf, start, len)], { type: enc === 1 ? "image/png" : "image/jpeg" });
        items.push({ x, y, bitmap: createImageBitmap(blob) });
      }
    }
    const bitmaps = await Promise.all(items.map((i) => i.bitmap ?? Promise.resolve(null)));
    items.forEach((it, i) => {
      const bmp = bitmaps[i];
      if (it.image) this.ctx.putImageData(it.image, it.x, it.y);
      else if (bmp) {
        this.ctx.drawImage(bmp, it.x, it.y);
        bmp.close();
      }
    });
    const ms = performance.now() - t0;
    this.stats.frames++;
    this.stats.rects += items.length;
    this.stats.bytes += buf.byteLength;
    this.stats.drawMs += ms;
    this.stats.maxDrawMs = Math.max(this.stats.maxDrawMs, ms);
    this.stats.lastDrawn = performance.now();
    this.onDrawn(seq);
  }
}
