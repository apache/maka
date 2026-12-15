// `contentBackground` on the web (#5336): a page pushed over another has
// the window's color under its content, on by default, so neither what is
// under the stack nor the page below during a slide shows through; set off,
// the page stays transparent and the red view under the stack shows. Run with
// `nsh test crates/nsh-platform-web/tests/content-background --target web`.
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";

/** The color at (`x`, `y`) of 8-bit RGB or RGBA PNG `png`, as `[r, g, b]`. */
function pixel(png: Uint8Array, x: number, y: number): number[] {
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  let pos = 8;
  let width = 0;
  let channels = 0;
  const idat: Uint8Array[] = [];
  while (pos < png.length) {
    const len = view.getUint32(pos);
    const type = String.fromCharCode(...png.subarray(pos + 4, pos + 8));
    const body = png.subarray(pos + 8, pos + 8 + len);
    if (type === "IHDR") {
      width = view.getUint32(pos + 8);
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
  const stride = width * channels;
  let prev = new Uint8Array(stride);
  for (let row = 0; row <= y; row++) {
    const filter = raw[row * (stride + 1)];
    const line = raw.slice(row * (stride + 1) + 1, (row + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= channels ? line[i - channels] : 0;
      const b = prev[i];
      const c = i >= channels ? prev[i - channels] : 0;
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
  }
  return [...prev.subarray(x * channels, x * channels + 3)];
}

const RED = [255, 0, 0];
// The page's window colors (nsh-cli's web.rs LIGHT and DARK).
const LIGHT = [255, 255, 255];
const DARK = [0, 0, 0];

test("a page is opaque in the window's color unless contentBackground is off", async () => {
  const app = await open("./App.tsx", { width: 400, height: 400 });
  const shot = await app.screenshot();
  // The middle of the window in pixels (the screenshot is at the page's scale).
  const scale = new DataView(shot.buffer, shot.byteOffset).getUint32(16) / 400;
  const mid = Math.round(200 * scale);
  expect(pixel(shot, mid, mid)).toEqual(LIGHT);
  await app.setColorScheme("dark");
  await app.waitUntil(async () => pixel(await app.screenshot(), mid, mid).join() === DARK.join());

  await app.press("text:Clear");
  await app.waitFor("text:Back");
  await app.waitUntil(async () => pixel(await app.screenshot(), mid, mid).join() === RED.join());

  await app.press("text:Back");
  await app.waitFor("text:Clear");
  await app.waitUntil(async () => pixel(await app.screenshot(), mid, mid).join() === DARK.join());
});
