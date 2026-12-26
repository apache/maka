import { afterEach, beforeAll, expect, test } from 'bun:test';

// The detail page of an effect, on the few parts of the DOM its script reads.

const real = { fetch: globalThis.fetch, matchMedia: globalThis.matchMedia, IntersectionObserver: globalThis.IntersectionObserver, requestAnimationFrame: globalThis.requestAnimationFrame };
let client: typeof import('../src/lib/effects-client');
let comesInSight: () => void = () => {};
let frames: ((now: number) => void)[] = [];

beforeAll(async () => {
  globalThis.matchMedia = (() => ({ matches: false, addEventListener() {} })) as never;
  (import.meta as unknown as { env: Record<string, string | undefined> }).env.BASE_URL ??= '/';
  client = await import('../src/lib/effects-client');
});

afterEach(() => {
  Object.assign(globalThis, real);
  frames = [];
});

/** A source whose first line is in the page; `answers` are what the requests for the rest get, in order. */
function source(answers: (string | null)[]) {
  const code = { textContent: 'first\n', insertAdjacentHTML: (_: string, html: string) => void (code.textContent += html) };
  const link = { hidden: true };
  const asked = { times: 0 };
  globalThis.fetch = (async () => {
    asked.times++;
    const answer = answers.shift();
    if (answer == null) throw new TypeError('Failed to fetch');
    return Response.json({ rest: answer });
  }) as never;
  globalThis.IntersectionObserver = class {
    constructor(seen: (entries: { isIntersecting: boolean }[]) => void) {
      comesInSight = () => seen([{ isIntersecting: true }]);
    }
    observe() {}
    disconnect() {}
  } as never;
  const root = { dataset: { rest: '/effects/some/source.json' }, querySelector: (what: string) => (what === 'code' ? code : link) };
  return { whole: client.initSource(root as never), link, asked };
}

test('the rest of a source is asked for once', async () => {
  const { whole, link, asked } = source(['second\n']);
  comesInSight();
  expect(await whole()).toBe('first\nsecond\n');
  expect(await whole()).toBe('first\nsecond\n');
  expect(asked.times).toBe(1);
  expect(link.hidden).toBe(true);
});

test('a source whose rest did not come is asked for again', async () => {
  const { whole, link, asked } = source([null, null, 'second\n']);
  comesInSight();
  await Bun.sleep(0);
  expect(link.hidden).toBe(false);
  await expect(whole()).rejects.toThrow('Failed to fetch');
  expect(await whole()).toBe('first\nsecond\n');
  expect(asked.times).toBe(3);
  expect(link.hidden).toBe(true);
});

/** A shader's canvas. The runtime gives it its size as it first draws it, if only to leave it clear. */
function canvasAt(top: number) {
  const canvas = { sized: false, hasAttribute: (name: string) => name === 'width' && canvas.sized, getBoundingClientRect: () => ({ width: 100, height: 100, top, bottom: top + 100 }) };
  return canvas;
}

/** A picture of an app, which has not come yet. */
const pictureAt = (top: number) => ({ complete: false, getBoundingClientRect: () => ({ width: 100, height: 100, top, bottom: top + 100 }) });

/** A stage whose app shows the shaders of `canvases`, and one `Canvas` with nothing on it; `run` lets the page draw for some time and says whether the still is gone. */
function stage(canvases: ReturnType<typeof canvasAt>[], pictures: ReturnType<typeof pictureAt>[] = []) {
  globalThis.requestAnimationFrame = ((frame: (now: number) => void) => frames.push(frame)) as never;
  const app = { querySelector: () => ({}), querySelectorAll: (what: string) => (what === 'img' ? pictures : what === 'canvas' ? [canvasAt(0), ...canvases] : canvases) };
  const status = { textContent: '', style: { display: 'none' } };
  const page = {
    URL: 'http://localhost/play/index.html',
    readyState: 'complete',
    documentElement: { clientHeight: 800 },
    defaultView: { getComputedStyle: () => ({ visibility: 'visible' }) },
    getElementById: (id: string) => (id === 'app' ? app : status),
  };
  const still = { dataset: {} as Record<string, string> };
  client.initStage({ dataset: { stage: 'desktop' }, querySelector: (what: string) => (what === 'iframe' ? { contentDocument: page, dataset: { src: '/play/index.html#fx-some' } } : what === '.effect__still' ? still : null) } as never);
  let now = 0;
  return (ms: number) => {
    for (const end = now + ms; now < end; ) {
      now += 16;
      for (const frame of frames.splice(0)) frame(now);
    }
    return still.dataset.drawn !== undefined;
  };
}

test('the still goes once every shader in sight is drawn', () => {
  const [one, other, below] = [canvasAt(0), canvasAt(200), canvasAt(900)];
  const run = stage([one, other, below]);
  one.sized = true;
  expect(run(500)).toBe(false);
  // Its pixels are not looked at: an effect can be clear until it plays.
  other.sized = true;
  expect(run(300)).toBe(true);
});

test('a shader that is never drawn does not hold the still for good', () => {
  const run = stage([canvasAt(0)]);
  expect(run(4500)).toBe(false);
  expect(run(1000)).toBe(true);
});

test('the still waits for the pictures in sight, however late, but not for good', () => {
  const [shore, below] = [pictureAt(0), pictureAt(900)];
  const run = stage([], [shore, below]);
  expect(run(3000)).toBe(false);
  // One that failed is complete too: there is nothing more to wait for.
  shore.complete = true;
  expect(run(300)).toBe(true);
  expect(stage([], [pictureAt(0)])(5500)).toBe(true);
});

test('the page says that the demo loads, from its start on', async () => {
  globalThis.requestAnimationFrame = ((frame: (now: number) => void) => frames.push(frame)) as never;
  const frame = { dataset: { src: '/play/index.html#fx-some' }, contentDocument: { getElementById: () => null, URL: 'about:blank' } } as { src?: string };
  const still = { dataset: {} as Record<string, string> };
  client.initStage({ dataset: { stage: 'wide' }, querySelector: (what: string) => (what === 'iframe' ? frame : what === '.effect__still' ? still : null) } as never);
  expect(still.dataset.loading).toBe('');
  await Bun.sleep(0);
  expect(frame.src).toBe('/play/index.html#fx-some');
});

test('the still that is loaded ahead has the shape of the stage it will open on', () => {
  const windows = [[360, 640], [390, 664], [430, 932], [744, 1133], [820, 1180], [844, 390], [1024, 768], [1440, 780], [1440, 900], [1920, 1080]];
  const shapes = (...names: string[]) => windows.map(([width, height]) => client.shapeIn(width, height, Object.fromEntries(names.map((name) => [name, `/${name}.webp`]))));
  expect(shapes('wide')).toEqual(windows.map(() => 'wide'));
  expect(shapes('wide', 'tall')).toEqual(['tall', 'tall', 'tall', 'wide', 'wide', 'wide', 'wide', 'wide', 'wide', 'wide']);
  expect(shapes('wide', 'tall', 'square')).toEqual(['tall', 'tall', 'tall', 'square', 'square', 'wide', 'wide', 'wide', 'wide', 'wide']);
  // An effect can keep its square opening on wider stages.
  expect([[820, 1180], [1024, 768], [1440, 900]].map(([width, height]) => client.shapeIn(width, height, { wide: '/a', tall: '/b', square: '/c' }, 1.7))).toEqual(['square', 'square', 'wide']);
  expect(shapes('wide', 'tall', 'short', 'flat')).toEqual(['short', 'short', 'tall', 'wide', 'wide', 'flat', 'wide', 'wide', 'wide', 'wide']);
});

test('without WebGL 2 the still stays, with a line that says why', () => {
  const asked = globalThis.document;
  try {
    for (const webgl of [true, false]) {
      globalThis.document = { createElement: () => ({ getContext: () => (webgl ? {} : null) }) } as never;
      globalThis.requestAnimationFrame = ((frame: (now: number) => void) => frames.push(frame)) as never;
      frames = [];
      const frame = { dataset: {}, removed: false, remove: () => void (frame.removed = true) };
      const needs = { hidden: true, textContent: '', dataset: { text: 'It needs WebGL 2.' } };
      const parts: Record<string, unknown> = { iframe: frame, '.effect__still': { dataset: {} }, '.effect__needs': needs };
      client.initStage({ dataset: { stage: 'wide' }, querySelector: (what: string) => parts[what] } as never);
      expect([webgl, frame.removed, needs.hidden, needs.textContent, frames.length]).toEqual(webgl ? [true, false, true, '', 1] : [false, true, false, 'It needs WebGL 2.', 0]);
    }
  } finally {
    globalThis.document = asked;
  }
});

test("the player's files are asked for in the build the site has now, past every cache", async () => {
  const before = globalThis.fetch;
  const asked: unknown[][] = [];
  let answer = () => new Response('', { status: 404 });
  globalThis.fetch = (async (...args: unknown[]) => (asked.push(args), answer())) as never;
  try {
    // The site's other player, as the dev server has it, has no builds.
    expect(await client.inBuild('/play/index.html#fx-some')).toBe('/play/index.html#fx-some');
    expect(asked).toEqual([]);
    // Nobody answers: the lasting address asks again.
    expect(await client.inBuild('/effects/play/index.html#fx-some')).toBe('/effects/play/index.html#fx-some');
    answer = () => new Response('0a1b2c3d4e5f\n');
    expect(await client.inBuild('/effects/play/index.html?theme=dark#fx-some')).toBe('/effects/play/0a1b2c3d4e5f/index.html?theme=dark#fx-some');
    expect(await client.inBuild('/effects/play/nsh.wasm')).toBe('/effects/play/0a1b2c3d4e5f/nsh.wasm');
    // Once for what is opened: all it loads is of one build. A page that stays open asks again for the next.
    answer = () => new Response('ffffffffffff\n');
    expect(await client.inBuild('/effects/play/nsh.js')).toBe('/effects/play/0a1b2c3d4e5f/nsh.js');
    client.askAgain();
    expect(await client.inBuild('/effects/play/nsh.js')).toBe('/effects/play/ffffffffffff/nsh.js');
    expect(asked).toEqual([0, 1, 2].map(() => ['/effects/play/build.txt', { cache: 'no-store' }]));
  } finally {
    globalThis.fetch = before;
  }
});
