// UIKit regression: run this directory with `nsh test --target ios`. A shared
// element whose new view is made in an update that also runs a layout
// animation: the core places it at its pair's frame at once and then moves
// it, so it must move, while the other views made in that update appear in
// their place. UIKit finds a pressed view by where its animation ends, so the
// test reads where the views show from the window's pictures.
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

// The simulator's pictures are in Display P3: magenta is about (234, 51,
// 247), cyan (117, 250, 254), yellow (255, 251, 84), green (117, 251, 76)
// and blue (0, 0, 245).
const colors = {
  shared: (r: number, g: number, b: number) => r > 180 && g < 120 && b > 180,
  bar: (r: number, g: number, b: number) => r < 160 && g > 200 && b > 200,
  made: (r: number, g: number, b: number) => r > 200 && g > 200 && b < 140,
  newRow: (r: number, g: number, b: number) => r < 160 && g > 200 && b < 140,
  keptRow: (r: number, g: number, b: number) => r < 80 && g < 80 && b > 180,
};
type Boxes = Record<keyof typeof colors, Box | undefined>;

/** Where each color shows, in points. The rows of the picture (8- or 16-bit
 * RGB(A) PNG) are read a few at a time: a whole screen at once is more than
 * a JS call may take. */
async function look(app: App, name: string): Promise<Boxes & { taken: number }> {
  const png = await app.screenshot();
  const taken = Date.now();
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  let w = 0, h = 0, channels = 0, depth = 1;
  const idat: Uint8Array[] = [];
  for (let pos = 8; pos < png.length;) {
    const len = view.getUint32(pos);
    const type = String.fromCharCode(...png.subarray(pos + 4, pos + 8));
    const body = png.subarray(pos + 8, pos + 8 + len);
    if (type === "IHDR") {
      w = view.getUint32(pos + 8);
      h = view.getUint32(pos + 12);
      depth = body[8] / 8;
      channels = body[9] === 6 ? 4 : 3;
    } else if (type === "IDAT") idat.push(body);
    pos += 12 + len;
  }
  const joined = new Uint8Array(idat.reduce((n, b) => n + b.length, 0));
  let at = 0;
  for (const b of idat) {
    joined.set(b, at);
    at += b.length;
  }
  const raw = new Uint8Array(inflateSync(joined));
  const scale = w / app.layout("id:root")!.width;
  const pixel = channels * depth;
  const stride = w * pixel;
  const names = Object.keys(colors) as (keyof typeof colors)[];
  const found: Partial<Record<keyof typeof colors, [number, number, number, number]>> = {};
  let prev = new Uint8Array(stride);
  // Nothing of the app is below 600 points.
  for (let row = 0; row < Math.min(h, 600 * scale); row++) {
    if (row % 24 === 23) await app.wait(0);
    const filter = raw[row * (stride + 1)];
    const line = raw.slice(row * (stride + 1) + 1, (row + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= pixel ? line[i - pixel] : 0;
      const b = prev[i];
      const c = i >= pixel ? prev[i - pixel] : 0;
      let add = 0;
      if (filter === 1) add = a;
      else if (filter === 2) add = b;
      else if (filter === 3) add = (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        add = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      line[i] = (line[i] + add) & 0xff;
    }
    prev = line;
    // A 16-bit sample's high byte comes first.
    for (let x = 0, i = 0; x < w; x++, i += pixel) {
      const r = line[i], g = line[i + depth], b = line[i + 2 * depth];
      if (r > 240 && g > 240 && b > 240) continue;
      const name = names.find((n) => colors[n](r, g, b));
      if (!name) continue;
      const box = found[name];
      if (!box) found[name] = [x, row, x, row];
      else {
        box[0] = Math.min(box[0], x);
        box[2] = Math.max(box[2], x);
        box[3] = row;
      }
    }
  }
  const boxes = {} as Boxes;
  for (const n of names) {
    const b = found[n];
    boxes[n] = b && { left: b[0] / scale, top: b[1] / scale, width: (b[2] - b[0] + 1) / scale, height: (b[3] - b[1] + 1) / scale };
  }
  console.log(`${name}: ${names.map((n) => `${n} ${show(boxes[n])}`).join(", ")}`);
  return { ...boxes, taken };
}

const show = (b?: Box) => b ? `${[b.left, b.top, b.width, b.height].map((n) => n.toFixed(1)).join(" ")}` : "none";

/** Whether `box` is at `left`, `top`, `width` and `height`, within a point. */
const isAt = (box: Box | undefined, ...at: number[]) =>
  !!box && [box.left, box.top, box.width, box.height].every((n, i) => Math.abs(n - at[i]) <= 1);

/** Whether `n` is well between `from` and `to`. */
const between = (n: number | undefined, from: number, to: number) => n !== undefined && n > from + 1 && n < to - 1;

for (const mode of ["plain", "animated"]) {
  test(`a shared element moves in an update ${mode === "animated" ? "with" : "without"} a layout animation`, async () => {
    const app = await open("./App.tsx");
    await app.waitFor("text:closed");
    const before = await look(app, `${mode}-before`);
    expect(isAt(before.shared, 20, 110, 60, 60)).toBe(true);
    expect(isAt(before.bar, 20, 370, 60, 40)).toBe(true);
    expect(isAt(before.keptRow, 20, 430, 40, 40)).toBe(true);

    const pressed = Date.now();
    await app.press(`id:${mode}`);
    await app.waitFor("text:opened");
    await app.wait(300);
    const mid = await look(app, `${mode}-mid`);
    console.log(`${mode}-mid: taken ${mid.taken - pressed} ms after the press`);
    expect(between(mid.shared?.width, 60, 240)).toBe(true);
    expect(between(mid.shared?.height, 60, 240)).toBe(true);
    // New in that update, in their place at once.
    expect(isAt(mid.made, 280, 110, 40, 40)).toBe(true);
    expect(isAt(mid.newRow, 220, 430, 40, 40)).toBe(true);
    if (mode === "animated") {
      expect(between(mid.bar?.width, 60, 240)).toBe(true);
      expect(between(mid.keptRow?.top, 430, 470)).toBe(true);
    }

    await app.wait(Math.max(0, pressed + 13_000 - Date.now()));
    const after = await look(app, `${mode}-after`);
    expect(isAt(after.shared, 20, 110, 240, 240)).toBe(true);
    expect(isAt(after.bar, 20, 370, 240, 40)).toBe(true);
    expect(isAt(after.made, 280, 110, 40, 40)).toBe(true);
    expect(isAt(after.newRow, 220, 430, 40, 40)).toBe(true);
    expect(isAt(after.keptRow, 20, 470, 40, 40)).toBe(true);
  }, 180_000);
}
