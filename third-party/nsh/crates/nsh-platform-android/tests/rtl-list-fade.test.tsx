// Mirrored RTL List keeps start's length and strength on the left, end's on the right.
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";
test("RTL List mirrored fades put start on left and end on right", async () => {
  const app = await open("./RtlListFade.tsx", { colorScheme: "light", reducedMotion: true });
  await app.wait(500);
  const f = app.layout("id:box")!, root = app.layout("id:root")!;
  async function measure() {
    const png = await app.screenshot(), view = new DataView(png.buffer, png.byteOffset, png.byteLength);
    const w = view.getUint32(16), pixel = png[25] === 6 ? 4 : 3, scale = w / root.width;
    const maxY = Math.ceil((f.y + 20) * scale), idat: Uint8Array[] = [];
    for (let at = 8; at < png.length; at += 12 + view.getUint32(at)) {
      if (String.fromCharCode(...png.subarray(at + 4, at + 8)) === "IDAT") idat.push(png.subarray(at + 8, at + 8 + view.getUint32(at)));
    }
    const joined = new Uint8Array(idat.reduce((s, p) => s + p.length, 0)); idat.reduce((at, p) => (joined.set(p, at), at + p.length), 0);
    const raw = new Uint8Array(inflateSync(joined)), stride = w * pixel, lines: Uint8Array[] = [];
    let above = new Uint8Array(stride);
    for (let y = 0; y <= maxY; y++) {
      const fl = raw[y * (stride + 1)], line = raw.slice(y * (stride + 1) + 1, (y + 1) * (stride + 1));
      for (let i = 0; i < stride && fl !== 0; i++) {
        const a = i >= pixel ? line[i - pixel] : 0, b = above[i], c = i >= pixel ? above[i - pixel] : 0, p = a + b - c;
        const q = Math.abs(p - a) <= Math.abs(p - b) ? (Math.abs(p - a) <= Math.abs(p - c) ? a : c) : Math.abs(p - b) <= Math.abs(p - c) ? b : c;
        line[i] += fl === 1 ? a : fl === 2 ? b : fl === 3 ? (a + b) >> 1 : q;
      }
      lines.push(line); above = line;
    }
    const len = (x0: number, step: number, y: number) => {
      for (let d = 0; d < 90 * scale; d++) { const i = (x0 + step * d) * pixel; if (lines[y][i] > 215 && lines[y][i] < 232 && lines[y][i + 1] < 18) return Math.round((d / scale) * 10) / 10; }
      return -1;
    };
    const x0 = Math.round(f.x * scale), xr = Math.round((f.x + f.width) * scale) - 1, y = Math.round((f.y + 10) * scale);
    return { left: len(x0, 1, y), right: len(xr, -1, y), rightEdgeG: lines[y][xr * pixel + 1] };
  }
  const init = await measure();
  await app.press("id:b5"); await app.wait(350);
  const s5 = await measure();
  await app.press("id:b300"); await app.wait(350);
  const s300 = await measure();
  const near = (v: number, t: number) => v >= t - 2 && v <= t + 2, fails: string[] = [];
  if (!near(init.left, 60) || init.right > 2) fails.push("init " + JSON.stringify(init));
  if (!(s5.rightEdgeG >= 95 && s5.rightEdgeG <= 165)) fails.push("s5 right edge not half-faded: " + JSON.stringify(s5));
  if (!near(s300.left, 60) || !near(s300.right, 10)) fails.push("s300 " + JSON.stringify(s300));
  expect(fails.join(" | ")).toBe("");
}, 120_000);
