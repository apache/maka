// Reads colors from a screenshot of the app.
import { inflateSync } from "zlib";
import type { App } from "nsh/test";

/** The picture's pixels, down to the row `last(w)` (each row needs those above it, and a screen's take seconds). */
function pngPixels(png: Uint8Array, last: (w: number) => number) {
  const v = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const w = v.getUint32(16), h = Math.min(v.getUint32(20), last(w) + 1), px = png[25] === 6 ? 4 : 3;
  const parts: Uint8Array[] = [];
  for (let a = 8; a < png.length; a += 12 + v.getUint32(a))
    if (String.fromCharCode(...png.subarray(a + 4, a + 8)) === "IDAT") parts.push(png.subarray(a + 8, a + 8 + v.getUint32(a)));
  const all = new Uint8Array(parts.reduce((s, p) => s + p.length, 0));
  let off = 0;
  for (const p of parts) { all.set(p, off); off += p.length; }
  const raw = new Uint8Array(inflateSync(all)), stride = w * px, prev = new Uint8Array(stride), buf = new Uint8Array(w * h * px);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)], line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= px ? line[i - px] : 0, b = prev[i], c = i >= px ? prev[i - px] : 0;
      const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
      line[i] += f === 1 ? a : f === 2 ? b : f === 3 ? (a + b) >> 1 : f === 4 ? (pa <= pb && pa <= pc ? a : pb <= pc ? b : c) : 0;
    }
    buf.set(line, y * stride);
    prev.set(line);
  }
  return { w, h, px, buf };
}

/** The color in the middle of each view, by its `testID`. The view that fills the window has the `testID` `root`. */
export async function middles(app: App, ids: string[]) {
  const at = ids.map((id) => app.layout("id:" + id)!).map((f) => ({ x: f.x + f.width / 2, y: f.y + f.height / 2 }));
  const scale = (w: number) => w / app.layout("id:root")!.width;
  const { w, px, buf } = pngPixels(await app.screenshot(), (w) => Math.round(Math.max(...at.map((p) => p.y)) * scale(w)));
  const s = scale(w);
  return at.map(({ x, y }) => {
    const i = (Math.round(y * s) * w + Math.round(x * s)) * px;
    return [buf[i], buf[i + 1], buf[i + 2]];
  });
}
