// Run with --target android on API 35 or later: text with letter spacing starts where text without it does.
// Before API 35 Android itself starts it half a spacing in.
import { inflateSync } from "zlib";
import { type App, expect, open, test } from "nsh/test";

async function scan(app: App, ids: string[], nonWhite = false) {
  const png = await app.screenshot();
  const v = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const w = v.getUint32(16), h = v.getUint32(20), px = png[25] === 6 ? 4 : 3;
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
    buf.set(line, y * stride); prev.set(line);
  }
  const s = w / app.layout("id:root")!.width;
  return ids.map((id) => {
    const f = app.layout("id:" + id)!;
    let minX = 1e9, maxX = -1, hlMin = 1e9, hlCnt = 0;
    for (let y = Math.max(0, Math.round(f.y * s)); y < Math.min(h, Math.round((f.y + f.height) * s)); y++) {
      for (let x = Math.max(0, Math.round((f.x - 10) * s)); x < Math.min(w, Math.round((f.x + f.width + 10) * s)); x++) {
        const i = (y * w + x) * px, r = buf[i], g = buf[i + 1], b = buf[i + 2];
        const hit = nonWhite ? r < 235 || g < 235 || b < 235 : r < 110 && g < 110 && b < 110;
        if (hit) { minX = Math.min(minX, x); maxX = Math.max(maxX, x); }
        if (b > 130 && b - r > 40) { hlMin = Math.min(hlMin, x); hlCnt++; }
      }
    }
    return { id, w: f.width, cx: (minX + maxX + 1) / 2 / s - (f.x + f.width / 2), l: (minX - f.x * s) / s, r: (maxX + 1 - f.x * s) / s, gap: f.width - (maxX + 1 - f.x * s) / s, hl: (hlMin - minX) / s, hlCnt };
  });
}

test("letterSpacing first glyph left edge matches unspaced text across neighbors and runtime toggle", async () => {
  const app = await open("./LetterSpacingEdges.tsx");
  await app.wait(400);
  const ids = ["p0", "p3", "k0", "k3", "part", "ell0", "ell3", "tog", "rtl0", "rtl3", "c0", "c3", "r0", "r3"];
  const by = Object.fromEntries((await scan(app, ids)).map((r) => [r.id, r]));
  for (const [a, b] of [["p3", "p0"], ["part", "p0"], ["ell3", "ell0"]]) expect(Math.abs(by[a].l - by[b].l)).toBeLessThan(0.8);
  expect(by.ell3.w).toBe(120);
  expect(by.ell3.r).toBeLessThan(121);
  expect(Math.abs(by.rtl3.gap - by.rtl0.gap)).toBeLessThan(0.8);
  expect(Math.abs(by.c3.cx - by.c0.cx)).toBeLessThan(0.8);
  expect(Math.abs(by.r3.gap - by.r0.gap)).toBeLessThan(0.8);
  await app.press("id:togBtn"); await app.wait(300);
  const t1 = (await scan(app, ["tog"]))[0];
  expect(Math.abs(t1.l - by.tog.l)).toBeLessThan(0.8);
  await app.press("id:togBtn"); await app.wait(300);
  const t2 = (await scan(app, ["tog"]))[0];
  expect(Math.abs(t2.l - by.tog.l)).toBeLessThan(0.8);
  const m = await scan(app, ["m0", "m3"], true);
  expect(Math.abs(m[1].l - m[0].l)).toBeLessThan(0.8);
  const k = await scan(app, ["k0", "k3"]);
  expect(Math.abs(k[1].l - k[0].l)).toBeLessThan(0.8);
}, 60_000);

test("selection highlight stays aligned with the first glyph at letterSpacing", async () => {
  const app = await open("./LetterSpacingEdges.tsx");
  await app.wait(300);
  await app.longPress("id:sel0"); await app.wait(500);
  const a = (await scan(app, ["sel0"]))[0];
  await app.longPress("id:sel3"); await app.wait(500);
  const b = (await scan(app, ["sel3"]))[0];
  expect(a.hlCnt).toBeGreaterThan(50);
  expect(b.hlCnt).toBeGreaterThan(50);
  expect(Math.abs(a.hl - b.hl)).toBeLessThan(1.0);
}, 60_000);
