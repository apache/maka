// UIKit regression: run this directory with `nsh test --target ios`.
// While a push drawer has a stack aside, UIKit takes the part of its page past
// the window's edge as covered, and a change of the appearance (as for the
// pictures the app switcher takes) puts the page's scroll indicator as far in
// as the stack was moved. The stack coming back changes neither, so the
// indicator must not stay there. The test reads where it is from the window's
// picture: the one tall gray thing on a white page.
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

/** How far the scroll indicator is from the page's right edge, in points,
 * while it shows; -1 without one. */
async function indicator(app: App): Promise<number> {
  const button = app.layout("id:move")!;
  const from = button.y + button.height;
  await app.drag("id:page", { x: 0, y: -100 });
  const png = await app.screenshot();
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  let pos = 8;
  let w = 0;
  let h = 0;
  let channels = 0;
  let depth = 1;
  const idat: Uint8Array[] = [];
  while (pos < png.length) {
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
  const scale = w / button.width;
  const pixel = channels * depth;
  const stride = w * pixel;
  const grays = new Uint32Array(w);
  let prev = new Uint8Array(stride);
  for (let row = 0; row < h; row++) {
    // A whole screen at once is more than a JS call may take.
    if (row % 24 === 23) await app.wait(0);
    const filter = raw[row * (stride + 1)];
    const line = raw.slice(row * (stride + 1) + 1, (row + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= pixel ? line[i - pixel] : 0;
      const b = prev[i];
      const c = i >= pixel ? prev[i - pixel] : 0;
      let plus = 0;
      if (filter === 1) plus = a;
      else if (filter === 2) plus = b;
      else if (filter === 3) plus = (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        plus = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      line[i] = (line[i] + plus) & 0xff;
    }
    prev = line;
    if (row < from * scale) continue;
    for (let x = 0, i = 0; x < w; x++, i += pixel) if (line[i] < 220) grays[x]++;
  }
  // Taller than 20 points: no text or home indicator is.
  const last = grays.reduce((found, n, x) => (n > 20 * scale ? x : found), -1);
  return last < 0 ? -1 : button.width - (last + 1) / scale;
}

test("the scroll indicator is at the edge once a stack moved aside is back", async () => {
  const app = await open("./Indicator.tsx", { colorScheme: "light" });
  await app.waitFor("text:in place");
  // Not scrolled before: UIKit leaves the indicator of a page that was alone.
  await app.press("id:move");
  await app.waitFor("text:aside");
  await app.wait(500);
  for (const scheme of ["dark", "light"] as const) {
    await app.setColorScheme(scheme);
    await app.wait(400);
  }
  await app.press("id:move");
  await app.waitFor("text:in place");
  await app.wait(800);
  const right = await indicator(app);
  expect(right).toBeGreaterThanOrEqual(0);
  expect(right).toBeLessThan(12);
}, 120_000);
