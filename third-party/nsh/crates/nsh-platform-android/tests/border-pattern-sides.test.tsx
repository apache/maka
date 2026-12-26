// Non-uniform or single-side dashed/dotted borders draw dashes/dots per side, not a solid ring.
import { inflateSync } from "zlib";
import { type App, expect, open, test } from "nsh/test";

type Scan = { runs: number; frac: number; total: number };

async function scanLines(app: App, reqs: { id: string; side: "top" | "bottom" | "left" | "right"; bw: number }[], givenPng?: Uint8Array) {
  const png = givenPng ?? (await app.screenshot());
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const w = view.getUint32(16), h = view.getUint32(20);
  const pixel = png[25] === 6 ? 4 : 3;
  const root = app.layout("id:root")!;
  const scale = w / root.width;

  const idat: Uint8Array[] = [];
  for (let at = 8; at < png.length; at += 12 + view.getUint32(at)) {
    if (String.fromCharCode(...png.subarray(at + 4, at + 8)) !== "IDAT") continue;
    idat.push(png.subarray(at + 8, at + 8 + view.getUint32(at)));
  }
  const joined = new Uint8Array(idat.reduce((s, p) => s + p.length, 0));
  idat.reduce((at, p) => (joined.set(p, at), at + p.length), 0);
  const raw = new Uint8Array(inflateSync(joined));
  const stride = w * pixel;

  // Collect requested pixel lines into horizontal/vertical sample arrays once.
  const lines = reqs.map((r) => {
    const f = app.layout("id:" + r.id)!;
    let coord = 0, a0 = 0, a1 = 0;
    if (r.side === "bottom") {
      coord = Math.round((f.y + f.height - r.bw / 2) * scale);
      a0 = Math.round((f.x + 4) * scale); a1 = Math.round((f.x + f.width - 4) * scale);
    } else if (r.side === "top") {
      coord = Math.round((f.y + r.bw / 2) * scale);
      a0 = Math.round((f.x + 4) * scale); a1 = Math.round((f.x + f.width - 4) * scale);
    } else if (r.side === "right") {
      coord = Math.round((f.x + f.width - r.bw / 2) * scale);
      a0 = Math.round((f.y + 5) * scale); a1 = Math.round((f.y + f.height - 5) * scale);
    } else {
      coord = Math.round((f.x + r.bw / 2) * scale);
      a0 = Math.round((f.y + 5) * scale); a1 = Math.round((f.y + f.height - 5) * scale);
    }
    return { r, coord, a0, a1, samples: new Int32Array(Math.max(0, a1 - a0) * 3) };
  });

  let maxRow = 0;
  for (const l of lines) maxRow = Math.max(maxRow, l.r.side === "left" || l.r.side === "right" ? l.a1 : l.coord);
  maxRow = Math.min(h - 1, maxRow);
  let above = new Uint8Array(stride);
  const maxByte = w * pixel;
  for (let y = 0; y <= maxRow; y++) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    if (filter !== 0) {
      for (let i = 0; i < maxByte; i++) {
        const a = i >= pixel ? line[i - pixel] : 0;
        const b = above[i];
        const c = i >= pixel ? above[i - pixel] : 0;
        if (filter === 1) line[i] += a;
        else if (filter === 2) line[i] += b;
        else if (filter === 3) line[i] += (a + b) >> 1;
        else if (filter === 4) {
          const p = a + b - c;
          const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
          line[i] += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
        }
      }
    }
    for (const l of lines) {
      const rowMatch = (l.r.side === "top" || l.r.side === "bottom") && y === l.coord;
      const colRange = l.r.side === "left" || l.r.side === "right";
      if (rowMatch) {
        for (let x = l.a0; x < l.a1; x++) {
          const i = x * pixel;
          l.samples[(x - l.a0) * 3] = line[i]; l.samples[(x - l.a0) * 3 + 1] = line[i + 1]; l.samples[(x - l.a0) * 3 + 2] = line[i + 2];
        }
      } else if (colRange && y >= l.a0 && y < l.a1) {
        const i = l.coord * pixel;
        const o = (y - l.a0) * 3;
        l.samples[o] = line[i]; l.samples[o + 1] = line[i + 1]; l.samples[o + 2] = line[i + 2];
      }
    }
    above = line;
    if (y % 200 === 199) await app.wait(0);
  }

  const out: Record<string, Record<string, Scan>> = {};
  for (const l of lines) {
    const n = l.a1 - l.a0;
    let runs = 0, colored = 0, prev = false;
    for (let i = 0; i < n; i++) {
      const r = l.samples[i * 3], g = l.samples[i * 3 + 1], b = l.samples[i * 3 + 2];
      let ok = false;
      if (l.r.id === "b_topdot" || (l.r.id === "b_fourcol" && l.r.side === "top")) ok = r > 165 && g < 100 && b < 100;
      else if (l.r.id === "b_adj" || (l.r.id === "b_fourcol" && l.r.side === "bottom")) ok = b > 150 && r < 90 && g < 130;
      else if (l.r.id === "b_fourcol" && l.r.side === "right") ok = g > 120 && r < 100 && b < 130;
      else if (l.r.id === "b_fourcol" && l.r.side === "left") ok = r > 130 && b > 130 && g < 100;
      else ok = r < 110 && g < 110 && b < 110; // dark gray borders / translucent dark? translucent below handled separately
      if (l.r.id === "b_trans") {
        // Translucent 4-side dashed: each side has its own color over #cfe3ff fill; measure deviation from fill color.
        const dr = Math.abs(r - 207), dg = Math.abs(g - 227), db = Math.abs(b - 255);
        ok = dr + dg + db > 70;
      }
      if (ok) colored++;
      if (ok && !prev) runs++;
      prev = ok;
    }
    const key = l.r.id + ":" + l.r.side;
    if (!out[l.r.id]) out[l.r.id] = {};
    out[l.r.id][l.r.side] = { runs, frac: +(colored / Math.max(1, n)).toFixed(3), total: n };
  }
  return out;
}

async function edgeColumns(app: App, boxId: string, bandWidthPt: number) {
  const png = await app.screenshot();
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const w = view.getUint32(16), h = view.getUint32(20);
  const pixel = png[25] === 6 ? 4 : 3;
  const root = app.layout("id:root")!;
  const f = app.layout("id:" + boxId)!;
  const scale = w / root.width;
  const leftX = Math.round(f.x * scale);
  const rightX = Math.round((f.x + f.width) * scale) - 1;
  const topPx = Math.round(f.y * scale) + Math.round(4 * scale);
  const bandTop = Math.round((f.y + f.height - bandWidthPt) * scale);
  const bottomPx = Math.round((f.y + f.height) * scale) - 1;

  const idat: Uint8Array[] = [];
  for (let at = 8; at < png.length; at += 12 + view.getUint32(at)) {
    if (String.fromCharCode(...png.subarray(at + 4, at + 8)) !== "IDAT") continue;
    idat.push(png.subarray(at + 8, at + 8 + view.getUint32(at)));
  }
  const joined = new Uint8Array(idat.reduce((s, p) => s + p.length, 0));
  idat.reduce((at, p) => (joined.set(p, at), at + p.length), 0);
  const raw = new Uint8Array(inflateSync(joined));
  const stride = w * pixel;
  const byteEnd = Math.min(stride, rightX * pixel + pixel);
  let above = new Uint8Array(stride);
  let bandN = 0, leftBandDark = 0, rightBandDark = 0, aboveN = 0, leftAboveFill = 0, rightAboveFill = 0;
  for (let y = 0; y <= bottomPx; y++) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    if (filter !== 0) {
      for (let i = 0; i < byteEnd; i++) {
        const a = i >= pixel ? line[i - pixel] : 0;
        const b = above[i];
        const c = i >= pixel ? above[i - pixel] : 0;
        if (filter === 1) line[i] += a;
        else if (filter === 2) line[i] += b;
        else if (filter === 3) line[i] += (a + b) >> 1;
        else if (filter === 4) {
          const p = a + b - c;
          const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
          line[i] += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
        }
      }
    }
    const li = leftX * pixel, ri = rightX * pixel;
    if (y >= bandTop + 1 && y < bottomPx - 1) {
      bandN++;
      if (line[li] < 110 && line[li + 1] < 110 && line[li + 2] < 110) leftBandDark++;
      if (line[ri] < 110 && line[ri + 1] < 110 && line[ri + 2] < 110) rightBandDark++;
    } else if (y >= topPx && y < bandTop - Math.round(scale)) {
      aboveN++;
      if (Math.abs(line[li] - 207) + Math.abs(line[li + 1] - 227) + Math.abs(line[li + 2] - 255) < 30) leftAboveFill++;
      if (Math.abs(line[ri] - 207) + Math.abs(line[ri + 1] - 227) + Math.abs(line[ri + 2] - 255) < 30) rightAboveFill++;
    }
    above = line;
  }
  return {
    leftBandDark: +(leftBandDark / Math.max(1, bandN)).toFixed(3),
    rightBandDark: +(rightBandDark / Math.max(1, bandN)).toFixed(3),
    leftAboveFill: +(leftAboveFill / Math.max(1, aboveN)).toFixed(3),
    rightAboveFill: +(rightAboveFill / Math.max(1, aboveN)).toFixed(3),
  };
}

test("non-uniform and single-side pattern borders draw per-side dashes and dots", async () => {
  const app = await open("./BorderPatternSides.tsx", { colorScheme: "light", reducedMotion: true });
  await app.wait(600);
  const reqs = [
    { id: "b_bot", side: "bottom", bw: 3 },
    { id: "b_topdot", side: "top", bw: 4 },
    { id: "b_adj", side: "top", bw: 3 },
    { id: "b_adj", side: "right", bw: 4 },
    { id: "b_fourcol", side: "top", bw: 3 },
    { id: "b_fourcol", side: "bottom", bw: 3 },
    { id: "b_fourcol", side: "left", bw: 3 },
    { id: "b_fourcol", side: "right", bw: 3 },
    { id: "b_trans", side: "top", bw: 4 },
    { id: "b_trans", side: "bottom", bw: 4 },
    { id: "b_round", side: "bottom", bw: 4 },
    { id: "b_round", side: "left", bw: 2 },
    { id: "b_unif", side: "bottom", bw: 3 },
    { id: "b_solid", side: "bottom", bw: 5 },
  ] as any;
  const m1 = await scanLines(app, reqs);
  console.log("BORDER_SCAN1 " + JSON.stringify(m1));

  const failures: string[] = [];
  const expectDash = (label: string, s: Scan, minRuns: number) => {
    if (s.runs < minRuns || s.frac > 0.85 || s.frac < 0.1) failures.push(`${label}: runs=${s.runs} frac=${s.frac} expected dashed runs>=${minRuns}, 0.1<=frac<=0.85`);
  };
  expectDash("bottom-only dashed", m1.b_bot.bottom, 3);
  expectDash("top-only dotted", m1.b_topdot.top, 8);
  expectDash("adjacent top dashed", m1.b_adj.top, 3);
  expectDash("adjacent right dashed", m1.b_adj.right, 3);
  expectDash("4-color top dashed", m1.b_fourcol.top, 3);
  expectDash("4-color bottom dashed", m1.b_fourcol.bottom, 3);
  expectDash("4-color left dashed", m1.b_fourcol.left, 3);
  expectDash("4-color right dashed", m1.b_fourcol.right, 3);
  expectDash("translucent top dashed", m1.b_trans.top, 3);
  expectDash("translucent bottom dashed", m1.b_trans.bottom, 3);
  expectDash("rounded bottom dashed", m1.b_round.bottom, 3);
  expectDash("rounded left dashed", m1.b_round.left, 2);
  expectDash("uniform dashed control", m1.b_unif.bottom, 3);
  if (m1.b_solid.bottom.frac < 0.92 || m1.b_solid.bottom.runs !== 1) failures.push("solid non-uniform bottom changed: " + JSON.stringify(m1.b_solid.bottom));

  const cols = await edgeColumns(app, "b_bot", 3);
  console.log("EDGE_COLS " + JSON.stringify(cols));
  if (cols.leftBandDark < 0.85 || cols.rightBandDark < 0.85 || cols.leftAboveFill < 0.85 || cols.rightAboveFill < 0.85) {
    failures.push("single-side square bottom edge columns not clean vertical (diagonal cut?): " + JSON.stringify(cols));
  }

  // Runtime style/width animation target state change.
  await app.press("id:toggle");
  await app.wait(700);
  const m2 = await scanLines(app, [{ id: "b_bot", side: "bottom", bw: 6 }] as any);
  console.log("BORDER_SCAN2 " + JSON.stringify(m2));
  expectDash("after runtime width/style change (6pt dotted)", m2.b_bot.bottom, 4);

  expect(failures.join(" | ")).toBe("");
}, 120_000);

test("non-uniform dashed bottom border keeps its dashes during border-width animation", async () => {
  const app = await open("./BorderPatternAnim.tsx", { colorScheme: "light", reducedMotion: false });
  await app.wait(500);
  const initPng = await app.screenshot();

  await app.press("id:start_anim");
  await app.wait(120);
  const shot1 = await app.screenshot();
  await app.wait(150);
  const shot2 = await app.screenshot();
  await app.wait(150);
  const shot3 = await app.screenshot();

  await app.wait(900);
  const settledPng = await app.screenshot();

  const initRow4 = await scanLines(app, [{ id: "anim_box", side: "bottom", bw: 8 }] as any, initPng);
  const settled4 = await scanLines(app, [{ id: "anim_box", side: "bottom", bw: 8 }] as any, settledPng);
  const mids = [];
  for (const s of [shot1, shot2, shot3]) {
    const m = await scanLines(app, [{ id: "anim_box", side: "bottom", bw: 2 }] as any, s);
    mids.push(m.anim_box.bottom);
  }
  console.log("ANIM_INIT_ROW4 " + JSON.stringify(initRow4.anim_box.bottom));
  console.log("ANIM_SETTLED_ROW4 " + JSON.stringify(settled4.anim_box.bottom));
  for (const m of mids) console.log("ANIM_MID_SAMPLE " + JSON.stringify(m));

  const failures: string[] = [];
  if (initRow4.anim_box.bottom.frac > 0.1) failures.push("initial 2pt border unexpectedly covers 4pt-above-bottom row: " + JSON.stringify(initRow4.anim_box.bottom));
  if (settled4.anim_box.bottom.frac < 0.3 || settled4.anim_box.bottom.frac > 0.85) failures.push("settled 8pt row4 not dashed: " + JSON.stringify(settled4.anim_box.bottom));
  for (let i = 0; i < mids.length; i++) {
    const m = mids[i];
    if (!(m.runs >= 3 && m.frac > 0.15 && m.frac < 0.85)) failures.push("mid sample " + i + " not dashed during transition: " + JSON.stringify(m));
  }
  expect(failures.join(" | ")).toBe("");
}, 60_000);
