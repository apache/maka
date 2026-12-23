// UIKit regression: run this directory with `nsh test --target ios`.
// The heroes of an `animation="shared"` page follow UIKit's own pops (the
// back swipe, the back button) frame by frame: the test reads where they
// are from the window's pictures, mid-swipe (the finger held down,
// `dragAndHold`) and after. The swipe needs system-delivered touches from
// the leading edge (`id:edge`).
import { inflateSync } from "zlib";
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

interface Box {
  count: number;
  left: number;
  top: number;
  right: number;
  bottom: number;
}

interface Picture {
  width: number;
  magenta: Box;
  cyan: Box;
  yellow: Box;
  /** Magenta and yellow at once, a cross-fade between them: rows with
   * many such pixels (the edges of text have a few). */
  blend: Box;
  /** Magenta half shown on white: rows with many such pixels (a magenta
   * edge has a few). */
  pink: Box;
  /** Cyan pixels inside the magenta box. */
  cyanInMagenta: number;
  /** Where the orange band of the hero page starts, -1 without one. */
  page: number;
}

// Display P3 pictures: magenta is about (234, 51, 247), cyan (117, 250,
// 254), yellow (255, 251, 84), the band's orange (241, 154, 56); yellow
// half shown over magenta half shown on white is about (250, 202, 167);
// magenta half shown on white about (245, 153, 251), and twice over it
// (three quarters) magenta again.
const isMagenta = (r: number, g: number, b: number) => r > 180 && g < 120 && b > 180;
const isCyan = (r: number, g: number, b: number) => r < 160 && g > 200 && b > 200;
const isOrange = (r: number, g: number, b: number) => r > 200 && g > 100 && g < 200 && b < 110;
const isYellow = (r: number, g: number, b: number) => r > 200 && g > 238 && b < 140;
const isBlend = (r: number, g: number, b: number) => r > 200 && r - g > 25 && g > 160 && g <= 238 && b > 100 && b < 200;
const isPink = (r: number, g: number, b: number) => r > 200 && g >= 120 && g < 190 && b > 200;

const empty = (): Box => ({ count: 0, left: Infinity, top: Infinity, right: -1, bottom: -1 });
const add = (box: Box, x: number, y: number) => {
  box.count++;
  box.left = Math.min(box.left, x);
  box.right = Math.max(box.right, x);
  box.top = Math.min(box.top, y);
  box.bottom = Math.max(box.bottom, y);
};
const width = (b: Box) => b.right - b.left + 1;
const height = (b: Box) => b.bottom - b.top + 1;

/** Reads the colors of the window's picture (8- or 16-bit RGB(A) PNG),
 * a few rows at a time: a whole screen at once is more than a JS call may
 * take. */
async function look(app: App, name?: string): Promise<Picture> {
  const png = await app.screenshot(name ? `${name}.png` : undefined);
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
  const pixel = channels * depth;
  const stride = w * pixel;
  let prev = new Uint8Array(stride);
  const magenta = empty();
  const cyan = empty();
  const yellow = empty();
  const blend = empty();
  const pink = empty();
  const cyanAt: [number, number][] = [];
  let page = -1;
  for (let row = 0; row < h; row++) {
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
    const blendAt: number[] = [];
    const pinkAt: number[] = [];
    let orange = -1;
    let oranges = 0;
    // A 16-bit sample's high byte comes first.
    for (let x = 0, i = 0; x < w; x++, i += pixel) {
      const r = line[i], g = line[i + depth], b = line[i + 2 * depth];
      if (isMagenta(r, g, b)) add(magenta, x, row);
      else if (isYellow(r, g, b)) add(yellow, x, row);
      else if (isBlend(r, g, b)) blendAt.push(x);
      else if (isPink(r, g, b)) pinkAt.push(x);
      else if (isCyan(r, g, b)) {
        add(cyan, x, row);
        cyanAt.push([x, row]);
      } else if (page < 0 && isOrange(r, g, b)) {
        if (orange < 0) orange = x;
        oranges++;
      }
    }
    // The band, a row of it: not the edge where two colors meet.
    if (oranges >= 60) page = orange;
    if (blendAt.length >= 60) for (const x of blendAt) add(blend, x, row);
    if (pinkAt.length >= 60) for (const x of pinkAt) add(pink, x, row);
  }
  const cyanInMagenta = cyanAt.filter(([x, y]) =>
    x >= magenta.left && x <= magenta.right && y >= magenta.top && y <= magenta.bottom).length;
  return { width: w, magenta, cyan, yellow, blend, pink, cyanInMagenta, page };
}

/** How far `box` went from `from` to `to`, by its width. */
const progress = (box: Box, from: Box, to: Box) => (width(from) - width(box)) / (width(from) - width(to));

/** Whether `a` and `b` are the same box, within `slack` pixels. */
function same(a: Box, b: Box, slack = 4) {
  return Math.abs(a.left - b.left) <= slack && Math.abs(a.top - b.top) <= slack
    && Math.abs(a.right - b.right) <= slack && Math.abs(a.bottom - b.bottom) <= slack;
}

/** The photo where it rests on the list, then on page `route` once it
 * opened. */
async function openHero(app: App, route: string) {
  await app.waitFor("text:Open photo");
  await app.wait(400);
  const source = (await look(app)).magenta;
  await app.press(`text:Open ${route}`);
  await app.waitFor("text:depth:2");
  await app.waitFor("text:log:start:false,end:false");
  await app.wait(600);
  const hero = (await look(app)).magenta;
  return { source, hero };
}

/** Whether `mid` is where a move from `from` to `to` is at `t`, by its
 * top left corner, within `slack` pixels. */
function along(mid: Box, from: Box, to: Box, t: number, slack = 15) {
  const at = (a: number, b: number) => a + (b - a) * t;
  return Math.abs(mid.left - at(from.left, to.left)) <= slack && Math.abs(mid.top - at(from.top, to.top)) <= slack;
}

/** The center of `b`'s bounding box. */
const center = (b: Box) => ({ x: (b.left + b.right) / 2, y: (b.top + b.bottom) / 2 });

/** How much of `b`'s bounding box it fills. */
const filled = (b: Box) => b.count / (width(b) * height(b));

const box = (b: Box) => `${b.left},${b.top} ${width(b)}x${height(b)} (${b.count})`;

test("an edge swipe moves the hero with the page, frame by frame, and it lands once", async () => {
  const app = await open("./Hero.tsx");
  const { source, hero } = await openHero(app, "photo");
  console.log(`source ${box(source)}, hero ${box(hero)}`);
  expect(width(hero)).toBeGreaterThan(width(source) * 3);
  await app.dragAndHold("id:edge", { x: 250, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-swipe-mid");
  } finally {
    await app.drop();
  }
  // One picture of the photo, between its two ends, as far along as the
  // page is: the source stays hidden although its style changed meanwhile.
  const done = progress(mid.magenta, hero, source);
  const page = mid.page / mid.width;
  console.log(`mid ${box(mid.magenta)}: hero at ${done.toFixed(3)}, page at ${page.toFixed(3)}`);
  expect(done).toBeGreaterThan(0.2);
  expect(done).toBeLessThan(0.95);
  expect(Math.abs(done - page)).toBeLessThan(0.06);
  expect(along(mid.magenta, hero, source, page)).toBe(true);
  expect(mid.magenta.count).toBeGreaterThan(0.85 * width(mid.magenta) * height(mid.magenta));
  // Its corners on the way from the hero's (square) to the source's (16
  // points): four corners of about 8.7 points (26 pixels) leave about
  // 4·(1 - π/4)·26² ≈ 590 pixels of the box out; square ones none.
  const cut = width(mid.magenta) * height(mid.magenta) - mid.magenta.count;
  console.log(`mid corners cut ${cut} px`);
  expect(cut).toBeGreaterThan(400);
  expect(cut).toBeLessThan(900);
  // Landed where the source is, and no move of the core's comes after
  // (it would last 3 s).
  await app.waitFor("text:depth:1");
  const landed = await look(app, "hero-swipe-landed");
  console.log(`landed ${box(landed.magenta)}`);
  expect(same(landed.magenta, source)).toBe(true);
  // The page hears its transition end, then goes.
  await app.waitFor("text:log:start:false,end:false,start:true,end:true");
  await app.waitFor("text:dismissed:1");
}, 120_000);

test("a swipe let go short of halfway brings the hero and its source back", async () => {
  const app = await open("./Hero.tsx");
  const { source, hero } = await openHero(app, "photo");
  await app.dragAndHold("id:edge", { x: 120, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-cancel-mid");
  } finally {
    await app.drop();
  }
  const along = progress(mid.magenta, hero, source);
  console.log(`mid ${box(mid.magenta)}: hero at ${along.toFixed(3)}, page at ${(mid.page / mid.width).toFixed(3)}`);
  expect(along).toBeGreaterThan(0.05);
  await app.waitFor("text:log:start:false,end:false,start:true,cancel:true");
  await app.wait(400);
  const back = await look(app, "hero-cancel-back");
  expect(same(back.magenta, hero)).toBe(true);
  expect(app.shows("text:depth:2")).toBe(true);
  expect(app.shows("text:dismissed:0")).toBe(true);
  // The source shows again: the app's own pop moves it back from the hero.
  await app.press("text:Pop");
  await app.waitFor("text:depth:1");
  await app.wait(3200);
  const after = await look(app, "hero-cancel-source");
  expect(same(after.magenta, source)).toBe(true);
}, 120_000);

test("the back button moves the hero too, and it lands once", async () => {
  const app = await open("./Hero.tsx");
  const { source } = await openHero(app, "photo");
  await app.back();
  await app.waitFor("text:depth:1");
  const landed = await look(app, "hero-back-landed");
  console.log(`landed ${box(landed.magenta)}`);
  expect(same(landed.magenta, source)).toBe(true);
  expect(app.shows("text:dismissed:1")).toBe(true);
}, 120_000);

test("a sharedBounds hero fades into its source along the swipe", async () => {
  const app = await open("./Hero.tsx");
  await app.waitFor("text:Open photo");
  await app.wait(400);
  const card = (await look(app)).yellow;
  const { hero } = await openHero(app, "bounds");
  await app.dragAndHold("id:edge", { x: 250, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-bounds-mid");
  } finally {
    await app.drop();
  }
  // The hero's content and the card's at once, in one moving frame.
  const along = progress(mid.blend, hero, card);
  console.log(`mid blend ${box(mid.blend)}: at ${along.toFixed(3)}, page at ${(mid.page / mid.width).toFixed(3)}`);
  expect(mid.blend.count).toBeGreaterThan(0.85 * width(mid.blend) * height(mid.blend));
  expect(Math.abs(along - mid.page / mid.width)).toBeLessThan(0.06);
  await app.waitFor("text:depth:1");
  const landed = await look(app, "hero-bounds-landed");
  expect(same(landed.yellow, card)).toBe(true);
}, 120_000);

test("heroes stack as their sources' sizes say, the bigger one on top", async () => {
  const app = await open("./Hero.tsx");
  const { source, hero } = await openHero(app, "pair");
  // The badge shows on its page, above the photo.
  expect((await look(app)).cyanInMagenta).toBeGreaterThan(1000);
  await app.dragAndHold("id:edge", { x: 150, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-pair-mid");
  } finally {
    await app.drop();
  }
  console.log(`mid photo ${box(mid.magenta)}, badge ${box(mid.cyan)}`);
  // The badge moves under the photo, and its source on the list hides.
  expect(progress(mid.magenta, hero, source)).toBeGreaterThan(0.1);
  expect(mid.cyan.count).toBeLessThan(50);
}, 120_000);

test("a hero in another whose source is not in the other's source moves on its own", async () => {
  const app = await open("./Hero.tsx");
  await app.waitFor("text:Open photo");
  await app.wait(400);
  const badge = (await look(app)).cyan;
  const { source, hero } = await openHero(app, "nested");
  const onPage = (await look(app)).cyan;
  await app.dragAndHold("id:edge", { x: 250, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-nested-mid");
  } finally {
    await app.drop();
  }
  // Not in the photo's picture, but above the photo, into its own source:
  // one badge, all of it showing, as large as it is at the photo's
  // progress (100 points on the page, 20 on the list) and as far along
  // its own line (in the photo, it would stay at the photo's center).
  const t = progress(mid.magenta, hero, source);
  const side = (width(badge) / 20) * (100 - 80 * t);
  const at = (a: number, b: number) => a + (b - a) * t;
  const x = center(mid.cyan).x, y = center(mid.cyan).y;
  const want = { x: at(center(onPage).x, center(badge).x), y: at(center(onPage).y, center(badge).y) };
  console.log(`mid photo ${box(mid.magenta)}, badge ${box(mid.cyan)}, ${Math.round(side)} wide at ${Math.round(want.x)},${Math.round(want.y)} at its progress, over the photo ${mid.cyanInMagenta}`);
  expect(Math.abs(width(mid.cyan) - side)).toBeLessThan(side * 0.15);
  expect(filled(mid.cyan)).toBeGreaterThan(0.85);
  expect(mid.cyan.count).toBeGreaterThan(side * side * 0.8);
  expect(Math.abs(x - want.x)).toBeLessThan(side * 0.1);
  expect(Math.abs(y - want.y)).toBeLessThan(side * 0.1);
  // Where it crosses the photo's edge, it shows over it.
  expect(mid.cyanInMagenta).toBeGreaterThan(0);
  await app.waitFor("text:depth:1");
  const landed = await look(app, "hero-nested-landed");
  console.log(`landed badge ${box(landed.cyan)}, source ${box(badge)}`);
  expect(same(landed.cyan, badge)).toBe(true);
}, 120_000);

test("a hero in another whose source is in the other's source moves in it", async () => {
  const app = await open("./Hero.tsx");
  await openHero(app, "inner");
  await app.dragAndHold("id:edge", { x: 150, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-inner-mid");
  } finally {
    await app.drop();
  }
  console.log(`mid photo ${box(mid.magenta)}, dot in it ${mid.cyanInMagenta}`);
  expect(mid.cyanInMagenta).toBeGreaterThan(1000);
}, 120_000);

test("a hero in another whose source does not show moves in it", async () => {
  const app = await open("./Hero.tsx");
  await openHero(app, "aside");
  await app.dragAndHold("id:edge", { x: 150, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-aside-mid");
  } finally {
    await app.drop();
  }
  // Left out of the photo's picture to move on its own, but its source
  // is out of the list's sight: back in the photo, where it was, at the
  // photo's scale (100 of its 440 points, in its center).
  console.log(`mid photo ${box(mid.magenta)}, view in it ${box(mid.cyan)} (${mid.cyanInMagenta} in the photo)`);
  expect(mid.cyanInMagenta).toBeGreaterThan(1000);
  const side = (width(mid.magenta) * 100) / 440;
  expect(Math.abs(width(mid.cyan) - side)).toBeLessThan(side * 0.1);
  expect(Math.abs(height(mid.cyan) - side)).toBeLessThan(side * 0.1);
  expect(Math.abs(center(mid.cyan).x - center(mid.magenta).x)).toBeLessThan(side * 0.05);
  expect(Math.abs(center(mid.cyan).y - center(mid.magenta).y)).toBeLessThan(side * 0.05);
}, 120_000);

test("a source scrolled out of sight takes no hero: it leaves with its page", async () => {
  const app = await open("./Hero.tsx");
  const { hero } = await openHero(app, "away");
  await app.press("text:Scroll list away");
  await app.dragAndHold("id:edge", { x: 150, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-away-mid");
  } finally {
    await app.drop();
  }
  console.log(`mid ${box(mid.magenta)}, page at ${mid.page}`);
  // The photo slides with its page, at its size: it starts where the page
  // does and runs off the screen's edge.
  expect(mid.page).toBeGreaterThan(0);
  expect(Math.abs(mid.magenta.left - mid.page)).toBeLessThan(6);
  expect(mid.magenta.right).toBe(mid.width - 1);
  expect(Math.abs(height(mid.magenta) - height(hero))).toBeLessThan(6);
}, 120_000);

for (const [how, x, end] of [["carried through", 250, "depth:1"], ["let go", 100, "depth:1"]] as const) {
  test(`a page the app takes out mid-swipe, ${how}: the hero still lands once on its source`, async () => {
    const app = await open("./Hero.tsx");
    const { source, hero } = await openHero(app, "drop");
    await app.dragAndHold("id:edge", { x, y: 0 });
    let mid: Picture;
    try {
      // The app's pop came meanwhile; the hero still follows the finger.
      await app.wait(300);
      mid = await look(app, `hero-drop-${x}-mid`);
    } finally {
      await app.drop();
    }
    const along = progress(mid.magenta, hero, source);
    console.log(`mid ${box(mid.magenta)}: at ${along.toFixed(3)}, page at ${(mid.page / mid.width).toFixed(3)}`);
    expect(mid.magenta.count).toBeGreaterThan(0.85 * width(mid.magenta) * height(mid.magenta));
    await app.waitFor(`text:${end}`);
    await app.wait(400);
    const landed = await look(app, `hero-drop-${x}-landed`);
    console.log(`landed ${box(landed.magenta)}`);
    expect(same(landed.magenta, source)).toBe(true);
    // The app took the page out itself: it hears no dismissal.
    expect(app.shows("text:dismissed:0")).toBe(true);
  }, 120_000);
}

test("a hero of another shape than its source fills its moving frame", async () => {
  const app = await open("./Hero.tsx");
  const { source, hero } = await openHero(app, "wide");
  await app.dragAndHold("id:edge", { x: 320, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-wide-mid");
  } finally {
    await app.drop();
  }
  const page = mid.page / mid.width;
  // The moving frame's height where its width is: its content, wider than
  // the frame on the way, scales to the frame's width, and the hero's
  // background fills the rest of it (no see-through bands above and
  // below; the corners leave a little out).
  const t = progress(mid.magenta, hero, source);
  const tall = height(hero) + (height(source) - height(hero)) * t;
  console.log(`mid ${box(mid.magenta)}: frame ${tall.toFixed(0)} tall, filled ${filled(mid.magenta).toFixed(3)}, at ${t.toFixed(3)}, page at ${page.toFixed(3)}`);
  expect(Math.abs(height(mid.magenta) - tall)).toBeLessThan(10);
  expect(filled(mid.magenta)).toBeGreaterThan(0.96);
  expect(Math.abs(t - page)).toBeLessThan(0.06);
  await app.waitFor("text:depth:1");
  expect(same((await look(app)).magenta, source)).toBe(true);
}, 120_000);

test("a hero of a half-clear background shows it as light where its content is as around it", async () => {
  const app = await open("./Hero.tsx");
  await app.waitFor("text:Open photo");
  await app.wait(400);
  const source = (await look(app)).magenta;
  await app.press("text:Open tint");
  await app.waitFor("text:depth:2");
  await app.wait(600);
  const hero = (await look(app)).pink;
  await app.dragAndHold("id:edge", { x: 320, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-tint-mid");
  } finally {
    await app.drop();
  }
  // One light frame, as tall as it is at this width (the content scaled
  // into the middle of it): the background twice over, where the content
  // is, would show as magenta there. The list's card and text show
  // through it in places.
  const t = progress(mid.pink, hero, source);
  const tall = height(hero) + (height(source) - height(hero)) * t;
  console.log(`mid ${box(mid.pink)}: frame ${tall.toFixed(0)} tall, filled ${filled(mid.pink).toFixed(3)}, magenta ${box(mid.magenta)}, at ${t.toFixed(3)}`);
  expect(t).toBeGreaterThan(0.2);
  expect(Math.abs(height(mid.pink) - tall)).toBeLessThan(10);
  expect(filled(mid.pink)).toBeGreaterThan(0.75);
  expect(mid.magenta.count).toBeLessThan(0.02 * width(mid.pink) * height(mid.pink));
  await app.waitFor("text:depth:1");
  expect(same((await look(app)).magenta, source)).toBe(true);
}, 120_000);

test("a hero moves into its source when only one of the two pages shows a header", async () => {
  const app = await open("./Hero.tsx");
  const { source, hero } = await openHero(app, "bare");
  await app.dragAndHold("id:edge", { x: 250, y: 0 });
  let mid: Picture;
  try {
    mid = await look(app, "hero-bare-mid");
  } finally {
    await app.drop();
  }
  const page = mid.page / mid.width;
  console.log(`mid ${box(mid.magenta)}: hero ${box(hero)}, source ${box(source)}, page at ${page.toFixed(3)}`);
  // On the way to where the source is once the list's header is back.
  expect(along(mid.magenta, hero, source, page)).toBe(true);
  await app.waitFor("text:depth:1");
  expect(same((await look(app)).magenta, source)).toBe(true);
}, 120_000);

test("a pop of several pages at once moves none of their heroes back afterwards", async () => {
  const app = await open("./Hero.tsx");
  const { source } = await openHero(app, "deep");
  await app.press("text:Open more");
  await app.waitFor("text:depth:3");
  await app.wait(600);
  // UIKit pops both pages over the list at once (the test agent's, as the
  // back button's menu does): the hero page in between does not show on
  // the way, and moves nothing.
  await app.press("text:Pop to list");
  await app.waitFor("text:depth:1");
  // No move of the core's brings that page's photo back into the list's
  // (8 s on this page: longer than the steps since the pop waited).
  const landed = await look(app, "hero-several-landed");
  console.log(`landed ${box(landed.magenta)}, source ${box(source)}`);
  expect(same(landed.magenta, source)).toBe(true);
  await app.waitFor("text:dismissed:2");
}, 120_000);
