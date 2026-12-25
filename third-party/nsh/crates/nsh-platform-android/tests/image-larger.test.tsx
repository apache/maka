// Run with --target android: an image is decoded again once its view is laid out larger than it was decoded for, so
// a thumbnail that opens is sharp (`Mounter.sharpenImage`).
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

/** How many pixels each image's black half takes to turn red: a few where it is sharp. */
async function edges(app: App) {
  const scale = new DataView((await app.screenshot()).buffer).getUint32(16) / app.layout("id:root-size")!.width;
  const middles = ["id:contain", "id:cover", "id:drawing"].map((id) => {
    const frame = app.layout(id)!;
    return Math.round((frame.y + frame.height / 2) * scale);
  });
  const { lines, pixel, width } = await decode(app, await app.screenshot(), Math.max(...middles) + 1);
  return middles.map((y) => {
    const line = lines[y];
    let blurred = 0;
    for (let x = 0; x < width; x++) {
      const [r, g] = [line[x * pixel], line[x * pixel + 1]];
      if (g < 60 && r > 30 && r < 225) blurred++;
    }
    return blurred;
  });
}

for (const press of ["larger", "animated"]) {
  test(`an image is sharp once its view is larger (${press})`, async () => {
    const app = await open("./ImageLarger.tsx");
    await app.waitFor("Loads: 3");
    await app.press(`id:${press}`);
    await app.wait(800);
    for (const blurred of await edges(app)) expect(blurred).toBeLessThan(8);
    // The app heard of each image once.
    await app.waitFor("Loads: 3");
  }, 60_000);
}
