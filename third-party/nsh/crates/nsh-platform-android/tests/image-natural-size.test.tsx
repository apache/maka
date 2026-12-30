// `objectFit: "none"` and `scale-down` fit the source's size in points (declared size, SVG's own points,
// or source pixels over the file name's density), never decoded pixels over the screen scale.
import { inflateSync } from "zlib";
import { type App, expect, open, test } from "nsh/test";

async function measureInBox(app: App, boxId: string, rgb: [number, number, number]) {
  const png = await app.screenshot();
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const w = view.getUint32(16), h = view.getUint32(20);
  const pixel = png[25] === 6 ? 4 : 3;
  const root = app.layout("id:root")!;
  const box = app.layout("id:" + boxId)!;
  const scale = w / root.width;
  const bx0 = Math.max(0, Math.round(box.x * scale) + 3), bx1 = Math.min(w, Math.round((box.x + box.width) * scale) - 3);
  const by1 = Math.min(h, Math.round((box.y + box.height) * scale) - 3);
  const byteEnd = Math.min(w * pixel, Math.ceil((bx1 * pixel) / pixel) * pixel);
  const rowStart = Math.max(0, Math.round(box.y * scale) + 3);

  const idat: Uint8Array[] = [];
  for (let at = 8; at < png.length; at += 12 + view.getUint32(at)) {
    if (String.fromCharCode(...png.subarray(at + 4, at + 8)) !== "IDAT") continue;
    idat.push(png.subarray(at + 8, at + 8 + view.getUint32(at)));
  }
  const joined = new Uint8Array(idat.reduce((s, p) => s + p.length, 0));
  idat.reduce((at, p) => (joined.set(p, at), at + p.length), 0);
  const raw = new Uint8Array(inflateSync(joined));
  const stride = w * pixel;
  let above = new Uint8Array(stride);
  let minX = 1e9, minY = 1e9, maxX = -1, maxY = -1, count = 0;
  for (let y = 0; y <= by1; y++) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let i = 0; i < byteEnd; i++) {
      if (filter === 0) continue;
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
    if (y >= rowStart) {
      for (let px = bx0; px < bx1; px++) {
        const i = px * pixel;
        if (Math.abs(line[i] - rgb[0]) < 14 && Math.abs(line[i + 1] - rgb[1]) < 14 && Math.abs(line[i + 2] - rgb[2]) < 14) {
          if (px < minX) minX = px;
          if (px > maxX) maxX = px;
          if (y < minY) minY = y;
          if (y > maxY) maxY = y;
          count++;
        }
      }
    }
    above = line;
    if (y % 200 === 199) await app.wait(0);
  }
  if (count === 0) return { found: false, w: 0, h: 0, dx: 0, dy: 0, boxW: box.width, boxH: box.height };
  // Painted pixels span [minX, maxX+1] in screenshot px; image frame inside container is offset from box.
  const img = app.layout("id:" + boxId.replace("box_", "im_"))!;
  const ox = minX / scale - img.x, oy = minY / scale - img.y;
  return { found: true, w: (maxX + 1 - minX) / scale, h: (maxY + 1 - minY) / scale, dx: ox, dy: oy, boxW: img.width, boxH: img.height };
}

test("none and scale-down draw at source point sizes on Android", async () => {
  const app = await open("./ImageNaturalSize.tsx", { colorScheme: "light", reducedMotion: true });
  await app.wait(900);

  const failures: string[] = [];
  const check = (name: string, m: any, ew: number, eh: number, edx: number, edy: number) => {
    const row = { name, found: m.found, w: +m.w.toFixed(2), h: +m.h.toFixed(2), dx: +m.dx.toFixed(2), dy: +m.dy.toFixed(2), expW: ew, expH: eh, expDx: +edx.toFixed(2), expDy: +edy.toFixed(2) };
    console.log("FIT_MEASURE " + JSON.stringify(row));
    if (!m.found) { failures.push(name + " not found"); return; }
    if (Math.abs(m.w - ew) > 1.6 || Math.abs(m.h - eh) > 1.6 || Math.abs(m.dx - edx) > 1.6 || Math.abs(m.dy - edy) > 1.6) {
      failures.push(`${name}: got ${m.w.toFixed(2)}x${m.h.toFixed(2)} at (${m.dx.toFixed(2)},${m.dy.toFixed(2)}) expected ${ew.toFixed(2)}x${eh.toFixed(2)} at (${edx.toFixed(2)},${edy.toFixed(2)})`);
    }
  };

  // im_none_small is 188x82 inside its box: (60x40) centered -> dx 64, dy 21.
  check("none small 60x40", await measureInBox(app, "box_none_small", [15, 175, 205]), 60, 40, 64, 21);
  // 300x180 in 188x82 scale-down -> contain min(188/300, 82/180) -> 136.67 x 82.
  check("scale-down 300x180", await measureInBox(app, "box_sd_big", [230, 130, 20]), 300 * (82 / 180), 82, (188 - 300 * (82 / 180)) / 2, 0);
  check("scale-down small 60x40", await measureInBox(app, "box_sd_small", [30, 170, 80]), 60, 40, 64, 21);
  check("objectPosition 20px 25%", await measureInBox(app, "box_pos_px", [150, 60, 210]), 60, 40, 20, 0.25 * (82 - 40));
  check("objectPosition left top", await measureInBox(app, "box_pos_lt", [15, 175, 205]), 60, 40, 0, 0);
  check("tintColor none 60x40", await measureInBox(app, "box_tint", [200, 16, 64]), 60, 40, 64, 21);
  check("SVG none 40x20", await measureInBox(app, "box_svg", [10, 140, 120]), 40, 20, 40, 30);
  check("downsampled scale-down 1200x600 in 90x120", await measureInBox(app, "box_down", [30, 90, 200]), 90, 45, 0, 37.5);
  check("placeholder 40x30 own size", await measureInBox(app, "box_ph", [20, 190, 120]), 40, 30, 40, 28);

  // Asset with only 1x+2x variants: on 3x it picks @2x but natural size is still 80x50 points.
  check("bundled 1x+2x asset none", await measureInBox(app, "box_asset", [210, 110, 20]), 80, 50, 15, 20);

  check("downsampled @2x tall scale-down in 120x60", await measureInBox(app, "box_down2", [215, 40, 90]), 15, 60, 52.5, 0);

  check("downsampled 9000x40 none stripe 20px wide at src x50", await measureInBox(app, "box_down_none", [15, 175, 205]), 20, 40, 50, 0);

  await app.press("id:swap_asset");
  await app.wait(700);
  check("after runtime asset swap to 3x variant", await measureInBox(app, "box_asset", [20, 160, 170]), 80, 50, 15, 20);

  expect(failures.join(" | ")).toBe("");
}, 120_000);
