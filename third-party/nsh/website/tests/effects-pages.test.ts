import { beforeAll, expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

let pages: typeof import('../src/lib/effects-pages');
beforeAll(async () => {
  globalThis.matchMedia ??= (() => ({ matches: false, addEventListener() {} })) as never;
  pages = await import('../src/lib/effects-pages');
});

test('only the wall and the pages of effects are opened within the page', () => {
  const of = (path: string) => pages.effectAt(path);
  expect(['/effects', '/versions/main/effects', '/zh-CN/effects'].map(of)).toEqual(['', '', '']);
  expect(['/effects/top-up', '/versions/main/effects/top-up'].map(of)).toEqual(['top-up', 'top-up']);
  expect(['/', '/docs', '/effects/top-up.md', '/effects/play/index.html', '/docs/side-effects', '/playground'].map(of)).toEqual([null, null, null, null, null, null]);
});

test('the picture is off at once and comes to rest without a stop', () => {
  expect([pages.ease(0), pages.ease(1)].map((k) => +k.toFixed(5))).toEqual([0, 1]);
  // The second frame of 340ms has gone a visible part of the way.
  expect(pages.ease(33 / 340)).toBeGreaterThan(0.03);
  let [last, slower] = [0, false];
  let step = 0;
  for (let i = 1; i <= 100; i++) {
    const [k, was] = [pages.ease(i / 100), step];
    step = k - last;
    expect(step).toBeGreaterThan(0);
    // Faster, then slower, once.
    if (step < was - 1e-6) slower = true;
    else if (slower) expect(step).toBeLessThan(was + 1e-6);
    last = k;
  }
});

test('the stage goes from the box of the tile to its own, evenly scaled, filled and cut to it', () => {
  const rest = { x: 80, y: 112, width: 1280, height: 664 };
  type Way = { x: number; y: number; scale: number };
  const read = (transform: string): Way => {
    const [x, y, scale = 1] = transform.match(/-?[\d.]+(?:e-?\d+)?/g)!.map(Number);
    return { x, y, scale };
  };
  /** `inner`, laid out at `left` and `top` of what `outer` moves, on the screen. */
  const within = (outer: Way, inner: Way, left = 0, top = left): Way => ({ x: outer.x + outer.scale * (left + inner.x), y: outer.y + outer.scale * (top + inner.y), scale: outer.scale * inner.scale });
  for (const tile of [{ x: 80, y: 410, width: 413, height: 494 }, { x: 513, y: -120, width: 847, height: 494 }, { x: 16, y: 700, width: 358, height: 210 }]) {
    const frames = pages.flight(rest, tile, rest, tile);
    frames.stage.forEach((_, i) => {
      const k = pages.ease(i / (frames.stage.length - 1));
      const want = [tile.x + (rest.x - tile.x) * k, tile.y + (rest.y - tile.y) * k, tile.width + (rest.width - tile.width) * k, tile.height + (rest.height - tile.height) * k];
      const stage = read(frames.stage[i]);
      // More than its own size and the browser draws the demo anew.
      expect(stage.scale).toBeLessThan(1 + 1e-9);
      expect(frames.clip[i] + frames.inner[i]).not.toContain('scale');
      // The clip lies within the stage's border.
      const clip = within(stage, read(frames.clip[i]), 1);
      const [w, h] = [rest.width * stage.scale, rest.height * stage.scale];
      const edge = stage.scale;
      const [left, top] = [Math.max(stage.x, clip.x - edge), Math.max(stage.y, clip.y - edge)];
      const seen = [rest.x + left, rest.y + top, Math.min(stage.x, clip.x - edge) + w - left, Math.min(stage.y, clip.y - edge) + h - top];
      seen.forEach((value, n) => expect(Math.abs(value - want[n])).toBeLessThan(1e-6));
      const covers = (part: Way, size: { width: number; height: number }) => {
        expect(rest.x + part.x).toBeLessThan(want[0] + 1e-6);
        expect(rest.y + part.y).toBeLessThan(want[1] + 1e-6);
        expect(rest.x + part.x + part.scale * size.width).toBeGreaterThan(want[0] + want[2] - 1e-6);
        expect(rest.y + part.y + part.scale * size.height).toBeGreaterThan(want[1] + want[3] - 1e-6);
      };
      covers(within(clip, read(frames.inner[i]), -1), rest);
      covers(within(clip, read(frames.over[i])), tile);
    });
    // At rest nothing is left of the way: the same pixels as without it.
    for (const part of [frames.stage, frames.clip, frames.inner]) expect(Object.values(read(part.at(-1)!)).map((v) => Math.abs(+v.toFixed(6)))).toEqual([0, 0, 1]);
  }
});

test('a loop plays on in a stage of about its shape', () => {
  const [tall, wide] = [{ width: 358, height: 427 }, { width: 358, height: 210 }];
  const stages = { phone: { width: 358, height: 716 }, tablet: { width: 788, height: 784 }, desktop: { width: 1280, height: 664 } };
  const plays = (tile: typeof tall) => Object.entries(stages).filter(([, stage]) => pages.suits(tile, stage)).map(([name]) => name);
  expect([plays(tall), plays(wide)]).toEqual([['phone', 'tablet'], ['desktop']]);
});

// The page that is open shows the others with its own scripts and styles.
const dist = join(import.meta.dir, '..', process.env.SITE_TEST_DIST ?? 'dist');
test.skipIf(!existsSync(join(dist, 'effects/index.html')))('every Effects page has the same scripts and styles', () => {
  const wall = readFileSync(join(dist, 'effects/index.html'), 'utf8');
  const ids = [...wall.matchAll(/data-effect="([a-z0-9-]+)"/g)].map((match) => match[1]);
  const files = (page: string) =>
    [...readFileSync(join(dist, page, 'index.html'), 'utf8').matchAll(/<script type="module"[^>]* src="([^"]+)"|<link rel="stylesheet" href="([^"]+)"/g)].map((match) => match[1] ?? match[2]).sort();
  expect(files('effects').some((file) => file.includes('EffectsPages'))).toBe(true);
  for (const page of ['zh-CN/effects', ...ids.map((id) => `effects/${id}`)]) expect([page, files(page)]).toEqual([page, files('effects')]);
});
