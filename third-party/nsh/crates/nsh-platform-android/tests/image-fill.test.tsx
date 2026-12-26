// Run with --target android: `objectFit: "fill"` stretches an image of another shape than its box sharply.
import { inflateSync } from "zlib";
import { type App, expect, open, test } from "nsh/test";

/** The rows of 8-bit RGB or RGBA PNG `png` up to `rows`, a few at a time: a whole screen is more than a JS call may take. */
async function decode(app: App, png: Uint8Array, rows: number) {
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const width = view.getUint32(16);
  const pixel = png[25] === 6 ? 4 : 3;
  const idat: number[] = [];
  const parts: Uint8Array[] = [];
  for (let at = 8; at < png.length; at += 12 + view.getUint32(at)) {
    if (String.fromCharCode(...png.subarray(at + 4, at + 8)) !== "IDAT") continue;
    parts.push(png.subarray(at + 8, at + 8 + view.getUint32(at)));
    idat.push(parts[parts.length - 1].length);
  }
  const joined = new Uint8Array(idat.reduce((sum, length) => sum + length, 0));
  parts.reduce((at, part) => (joined.set(part, at), at + part.length), 0);
  const raw = new Uint8Array(inflateSync(joined));
  const stride = width * pixel;
  const lines: Uint8Array[] = [];
  let above = new Uint8Array(stride);
  for (let row = 0; row < rows; row++) {
    if (row % 24 === 23) await app.wait(0);
    const filter = raw[row * (stride + 1)];
    const line = raw.slice(row * (stride + 1) + 1, (row + 1) * (stride + 1));
    for (let i = 0; i < stride && filter !== 0; i++) {
      const a = i >= pixel ? line[i - pixel] : 0;
      const b = above[i];
      const c = i >= pixel ? above[i - pixel] : 0;
      const p = a + b - c;
      const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
      const paeth = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      line[i] += filter === 1 ? a : filter === 2 ? b : filter === 3 ? (a + b) >> 1 : paeth;
    }
    lines.push(line);
    above = line;
  }
  return { lines, pixel, width };
}

/** How many pixels between the image's black and red halves, down its middle, are neither. */
async function edge(app: App) {
  const png = await app.screenshot();
  const scale = new DataView(png.buffer, png.byteOffset).getUint32(16) / app.layout("id:root")!.width;
  const frame = app.layout("id:halves")!;
  const x = Math.round((frame.x + frame.width / 2) * scale);
  const { lines, pixel } = await decode(app, png, Math.round((frame.y + frame.height) * scale));
  const red = lines.slice(Math.round(frame.y * scale) + 2, -2).map((line) => line[x * pixel]);
  expect(red[0]).toBeLessThan(10);
  expect(red[red.length - 1]).toBeGreaterThan(245);
  return red.filter((value) => value >= 10 && value <= 245).length;
}

test("a wide image that fills a square is sharp across its shorter side", async () => {
  const app = await open("./ImageFill.tsx");
  await app.wait(500);
  expect(await edge(app)).toBeLessThan(5);
}, 30_000);
