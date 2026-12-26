// Run with --target android: `objectFit: "none"` shows an image at its own size, cropped where it is larger than its
// box, whatever the size of the box.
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

/** How many pixels of the image's middle row are red and black. */
async function colors(app: App) {
  const png = await app.screenshot();
  const scale = new DataView(png.buffer, png.byteOffset).getUint32(16) / app.layout("id:root")!.width;
  const frame = app.layout("id:band")!;
  const y = Math.round((frame.y + frame.height / 2) * scale);
  const { lines, pixel, width } = await decode(app, png, y + 1);
  let red = 0;
  let black = 0;
  for (let x = 0; x < width; x++) {
    const [r, g] = [lines[y][x * pixel], lines[y][x * pixel + 1]];
    if (g < 60 && r > 200) red++;
    if (g < 60 && r < 60) black++;
  }
  return { red, black, box: Math.round(frame.width * scale) };
}

test("an image shown at its own size does not shrink with its box", async () => {
  const app = await open("./ImageNone.tsx");
  await app.wait(500);
  const own = await colors(app);
  // The box shows the middle of the red band alone.
  expect(own.black).toBe(0);
  expect(own.red).toBeGreaterThan(own.box - 3);

  await app.press("id:switch");
  await app.waitFor("contain");
  await app.wait(500);
  // The whole image: a quarter of it is red.
  const whole = await colors(app);
  expect(whole.black).toBeGreaterThan(whole.red * 2);

  await app.press("id:switch");
  await app.waitFor("none");
  await app.wait(500);
  expect((await colors(app)).black).toBe(0);
}, 60_000);
