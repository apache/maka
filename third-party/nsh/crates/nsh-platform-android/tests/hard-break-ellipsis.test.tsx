// Ellipsized hard-broken lines keep every character that fits the box width (explicit and content-sized).
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";
const IDS = ["cjk", "dnl", "crlf", "sp", "n2", "emoji", "tight", "ls", "af", "aw", "ac", "rf", "rw", "rc"];
test("hard-broken end ellipses do not cut characters that fit the box", async () => {
  const app = await open("./HardBreakEllipsis.tsx", { colorScheme: "light", reducedMotion: true });
  await app.wait(500);
  const root = app.layout("id:root")!;
  const boxes = IDS.map((id) => ({ id, c: app.layout("id:c_" + id)!, r: app.layout("id:r_" + id)! }));
  const png = await app.screenshot();
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength), w = view.getUint32(16), pixel = png[25] === 6 ? 4 : 3;
  const scale = w / root.width, maxY = Math.ceil(Math.max(...boxes.map((b) => (b.r.y + b.r.height) * scale)));
  const idat: Uint8Array[] = [];
  for (let at = 8; at < png.length; at += 12 + view.getUint32(at)) {
    if (String.fromCharCode(...png.subarray(at + 4, at + 8)) === "IDAT") idat.push(png.subarray(at + 8, at + 8 + view.getUint32(at)));
  }
  const joined = new Uint8Array(idat.reduce((s, p) => s + p.length, 0));
  idat.reduce((at, p) => (joined.set(p, at), at + p.length), 0);
  const raw = new Uint8Array(inflateSync(joined)), stride = w * pixel, lines: Uint8Array[] = [];
  let above = new Uint8Array(stride);
  for (let y = 0; y <= maxY; y++) {
    const f = raw[y * (stride + 1)], line = raw.slice(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let i = 0; i < stride && f !== 0; i++) {
      const a = i >= pixel ? line[i - pixel] : 0, b = above[i], c = i >= pixel ? above[i - pixel] : 0, p = a + b - c;
      const q = Math.abs(p - a) <= Math.abs(p - b) ? (Math.abs(p - a) <= Math.abs(p - c) ? a : c) : Math.abs(p - b) <= Math.abs(p - c) ? b : c;
      line[i] += f === 1 ? a : f === 2 ? b : f === 3 ? (a + b) >> 1 : q;
    }
    lines.push(line); above = line;
  }
  const failures: string[] = [], diffs: Record<string, number> = {};
  for (const { id, c, r } of boxes) {
    const x0 = Math.round(c.x * scale), y0 = Math.round(c.y * scale), x1 = Math.round(r.x * scale), y1 = Math.round(r.y * scale);
    const cw = Math.round(186 * scale), ch = Math.round(c.height * scale);
    let diff = 0, ink = 0;
    for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
      const i = (x0 + x) * pixel, j = (x1 + x) * pixel, lc = lines[y0 + y], lr = lines[y1 + y];
      if (Math.abs(lc[i] - lr[j]) + Math.abs(lc[i + 1] - lr[j + 1]) + Math.abs(lc[i + 2] - lr[j + 2]) > 30) diff++;
      if (lc[i] < 235 || lc[i + 1] < 235 || lc[i + 2] < 235) ink++;
    }
    diffs[id] = diff;
    if (x0 === x1 || ink < 40 || diff > 2) failures.push(`${id}(diff=${diff},ink=${ink})`);
  }
  console.log("ELLIPSIS_DIFFS " + JSON.stringify(diffs));
  expect(failures.join(" | ")).toBe("");
}, 120_000);
