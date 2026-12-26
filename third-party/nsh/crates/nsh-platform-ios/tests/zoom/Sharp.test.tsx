// A zoomed-in image is decoded again at its zoomed size once a zoom ends,
// after a `zoomTo` as after a pinch, with or without animation
// (`Sharp.tsx`): UIKit reports the end of a zoom only after a pinch or its
// own zoom animation, and NSH sets the scale itself. Run with
// `nsh test crates/nsh-platform-ios/tests/zoom --target ios`; this file runs on
// `--target macos` and `--target android` too.
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

const black = (r: number, g: number, b: number) => r < 40 && g < 40 && b < 40;
// The simulator's screenshots are in Display P3, where the PNG's red is
// about (234, 51, 35).
const red = (r: number, g: number, b: number) => r > 180 && g < 100 && b < 100;

/**
 * How many pixels the image's black half takes to turn red, along the
 * middle of the rows of 8- or 16-bit RGB or RGBA PNG `png` that show both
 * (the simulator's are 16-bit RGBA); `null` before the zoomed image shows.
 * Sharp, one or two; decoded at its unzoomed size and scaled up twelve
 * times, about seven. Rows are unfiltered a few at a time, with a pause
 * between (`pause`), and only down to the image: a whole screen at once is
 * more than a JS call may take.
 */
async function edge(png: Uint8Array, pause: () => Promise<void>): Promise<number | null> {
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  let pos = 8;
  let width = 0;
  let height = 0;
  let channels = 0;
  let depth = 1;
  const idat: Uint8Array[] = [];
  while (pos < png.length) {
    const len = view.getUint32(pos);
    const type = String.fromCharCode(...png.subarray(pos + 4, pos + 8));
    const body = png.subarray(pos + 8, pos + 8 + len);
    if (type === "IHDR") {
      width = view.getUint32(pos + 8);
      height = view.getUint32(pos + 12);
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
  const pixel = channels * depth;
  const stride = width * pixel;
  let prev = new Uint8Array(stride);
  const both: Uint8Array[] = [];
  for (let row = 0; row < height; row++) {
    if (row % 24 === 23) await pause();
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
    let sawBlack = false;
    let sawRed = false;
    for (let i = 0; i < stride; i += pixel) {
      if (black(line[i], line[i + depth], line[i + 2 * depth])) sawBlack = true;
      else if (red(line[i], line[i + depth], line[i + 2 * depth])) sawRed = true;
    }
    if (sawBlack && sawRed) both.push(line);
    else if (both.length > 0) break;
  }
  if (both.length === 0) return null;
  const line = both[both.length >> 1];
  // A 16-bit sample's high byte comes first.
  const sample = (x: number, c: number) => line[x * pixel + c * depth];
  const isRed = (x: number) => red(sample(x, 0), sample(x, 1), sample(x, 2));
  const isBlack = (x: number) => black(sample(x, 0), sample(x, 1), sample(x, 2));
  let firstRed = 0;
  while (firstRed < width && !isRed(firstRed)) firstRed++;
  // Only the zoomed image: its red half shows from the viewport's middle on,
  // hundreds of pixels.
  if (!isRed(firstRed + 100)) return null;
  let lastBlack = firstRed - 1;
  while (lastBlack >= 0 && !isBlack(lastBlack)) lastBlack--;
  return lastBlack < 0 ? null : firstRed - lastBlack - 1;
}

/** The image's edge once a zoom-in settles: under `sharp` pixels within about 5 s. */
async function settledEdge(app: App, sharp = 4): Promise<number> {
  let width: number | null = null;
  for (let i = 0; i < 20; i++) {
    width = await edge(await app.screenshot(), () => app.wait(0));
    console.log(`try ${i}: ${width ?? "no zoomed image yet"}`);
    if (width !== null && width < sharp) break;
    await app.wait(250);
  }
  return width ?? Infinity;
}

test("an animated zoomTo decodes a zoomed-in image again, sharp", async () => {
  const app = await open("./Sharp.tsx");
  await app.waitFor("text:loaded:2000x400");
  await app.press("text:Ease in");
  await app.waitFor("text:zoom:12.0");
  expect(await settledEdge(app)).toBeLessThan(4);
}, 120_000);

test("a zoomTo without animation decodes it again too", async () => {
  const app = await open("./Sharp.tsx");
  await app.waitFor("text:loaded:2000x400");
  await app.press("text:Jump in");
  await app.waitFor("text:zoom:12.0");
  expect(await settledEdge(app)).toBeLessThan(4);
}, 120_000);

test("an image from a file is decoded again too", async () => {
  const app = await open("./Sharp.tsx");
  await app.waitFor("text:loaded:2000x400");
  await app.press("text:From a file");
  await app.waitFor("text:loaded:file:2000x400");
  await app.press("text:Ease in");
  await app.waitFor("text:zoom:12.0");
  expect(await settledEdge(app)).toBeLessThan(4);
}, 120_000);

test("an image stretched to a view of another shape is sharp", async () => {
  const app = await open("./Stretched.tsx");
  await app.waitFor("text:loaded:80x1600");
  // Each of its 80 columns is 6 pixels wide on a 3× screen, and the edge
  // is smoothed over one of them. Decoded too small, a column takes 20.
  expect(await settledEdge(app, 7)).toBeLessThan(7);
}, 120_000);
