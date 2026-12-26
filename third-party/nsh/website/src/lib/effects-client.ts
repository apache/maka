// The Effects pages in the browser: which tile plays, and the
// still that covers a detail page's demo while it loads.

import type { Opens, Shape } from './effects';

const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
const touch = matchMedia('(hover: none)');

/** What loops wait for: `rehearse` in `effects-pages.ts`, which would make one that is seen stand still. */
let ready: Promise<unknown> = Promise.resolve();
export const loopsAfter = (step: Promise<unknown>) => void (ready = step);

/** Shows a tile's loop over its still. The file loads the first time it plays. */
function play(tile: HTMLElement) {
  const video = tile.querySelector('video');
  if (!video || tile.dataset.active !== undefined || reducedMotion.matches) return;
  if (saveData()) return;
  tile.dataset.active = '';
  if (!video.src) {
    video.src = video.dataset.src!;
    // Shown from its first frame on, which is the still: nothing jumps.
    video.addEventListener('playing', () => {
      if (tile.dataset.active !== undefined && !video.paused) video.dataset.playing = '';
    });
  }
  // Refused in a power-saving mode, or stopped before it started: the still stays.
  void ready.then(() => tile.dataset.active !== undefined && video.play().catch(() => {}));
}

/** Puts a tile's still back over its loop. */
export function stop(tile: HTMLElement) {
  const video = tile.querySelector('video');
  if (!video || tile.dataset.active === undefined) return;
  delete tile.dataset.active;
  delete video.dataset.playing;
  video.pause();
  if (video.readyState > 0) video.currentTime = 0;
}

export const saveData = () => (navigator as { connection?: { saveData?: boolean } }).connection?.saveData === true;
const asked = new Set<string>();

/** Loads `address` into the browser's cache, once, for the page that will ask for it. */
async function early(file: string) {
  const address = await inBuild(file);
  if (asked.has(address)) return;
  asked.add(address);
  try {
    const answer = await fetch(address, { priority: 'low' } as RequestInit);
    // Read to its end, or the cache does not keep it.
    await answer.body?.pipeTo(new WritableStream());
  } catch {
    asked.delete(address);
  }
}

let build: Promise<string> | undefined;

/** Lets the next `inBuild` ask again: the site may have been deployed since this page was opened. */
export const askAgain = () => void (build = undefined);

/**
 * A file of the Effects' player (`PLAYER`) in the build the site has now. The
 * name of that build is asked for past every cache: a page the browser kept
 * from before a deployment then still finds a whole player, and never files of
 * two. Any other address is as it was, and so is this one when nobody answers:
 * the player's page there asks again.
 */
export async function inBuild(address: string): Promise<string> {
  const [, folder, file] = /^(.*\/effects\/play\/)(.*)$/.exec(address) ?? [];
  if (!folder) return address;
  build ??= fetch(`${folder}build.txt`, { cache: 'no-store' }).then((answer) => (answer.ok ? answer.text() : Promise.reject(new Error(`${answer.status}`))));
  try {
    return `${folder}${(await build).trim()}/${file}`;
  } catch {
    build = undefined;
    return address;
  }
}

/** Which of its `stills` an effect's page shows in a window of this size: the stage and the choice of `EffectDetail.astro`. */
export function shapeIn(width: number, height: number, stills: Opens['stills'], squareTo = 1.2): Shape {
  const wide = Math.min(width - (width <= 800 ? 32 : 48), 1280);
  const most = width <= 800 ? width - 36 : width < 900 ? Infinity : (width - 48) * 0.597;
  const high = Math.min(Math.max(256, height - 128), ...(width <= 640 ? [800, (wide * 720) / 358] : [Math.max(height - 236, 608), 768, most])) - 2;
  const ratio = (wide - 2) / high;
  if (stills.flat && ratio >= 2.1 && high <= 480) return 'flat';
  if (stills.short && ratio >= 8 / 15 && ratio <= 1) return 'short';
  if (stills.square && ratio >= 0.9 && ratio <= squareTo) return 'square';
  return stills.tall && ratio <= 1 ? 'tall' : 'wide';
}

/** Loads what a link's page opens with as the reader reaches for it (`opensWith`). */
export function openEarly(opens: Opens) {
  opens.files.forEach(early);
  loadStill(opens);
}

function loadStill({ stills, squareTo }: Opens) {
  const still = stills[shapeIn(innerWidth, innerHeight, stills, squareTo)];
  if (still) Object.assign(new Image(), { fetchPriority: 'low', src: still });
}

let watched = false;

/**
 * Every tile of `root` plays while it is pointed at or focused; on touch, the
 * one nearest the middle does, of those at least half on the screen, and only
 * once the page itself has loaded: a loop is as large as all of the stills.
 */
export function initTiles(root: ParentNode) {
  for (const tile of root.querySelectorAll<HTMLElement>('.effect-tile')) {
    const update = () => {
      if (touch.matches) return;
      if (tile.matches(':hover, :focus-visible')) play(tile);
      else stop(tile);
    };
    for (const event of ['pointerenter', 'pointerleave', 'focus', 'blur']) tile.addEventListener(event, update);
  }
  schedule();
  if (watched) return;
  watched = true;
  addEventListener('scroll', schedule, { passive: true });
  addEventListener('resize', schedule);
  touch.addEventListener('change', () => {
    shownTiles().forEach(stop);
    schedule();
  });
  reducedMotion.addEventListener('change', () => {
    if (reducedMotion.matches) shownTiles().forEach(stop);
    else schedule();
  });
  addEventListener('load', schedule);
}

const shownTiles = () => [...document.querySelectorAll<HTMLElement>('.effect-tile:not([inert] *)')];
let frame = 0;
/** Has the tile nearest the middle play, on touch. */
export const schedule = () => (frame ||= requestAnimationFrame(nearest));
function nearest() {
  frame = 0;
  if (!touch.matches || document.readyState !== 'complete') return;
  const middle = innerHeight / 2;
  const tiles = shownTiles();
  let best: HTMLElement | undefined;
  let least = Infinity;
  for (const tile of tiles) {
    const box = tile.getBoundingClientRect();
    const seen = Math.min(box.bottom, innerHeight) - Math.max(box.top, 0);
    if (box.height === 0 || seen < Math.min(box.height, innerHeight) / 2) continue;
    const distance = Math.hypot((box.top + box.bottom) / 2 - middle, (box.left + box.right) / 2 - innerWidth / 2);
    if (distance < least) [best, least] = [tile, distance];
  }
  for (const tile of tiles) if (tile !== best) stop(tile);
  if (best) play(best);
}

/** The runtime's files, as the wall names them. */
let player: string[] = [];
let arrived = false;
/** Whether an effect that is opened now starts at once: its runtime is in the browser's cache. */
export const runtimeHere = () => arrived;

/** Reads each file to its end, or the cache does not keep it, and says whether all came. */
const LOADER = `onmessage = async ({ data: { files, priority } }) => {
  const read = async (file) => {
    const answer = await fetch(file, { priority });
    const reader = answer.body.getReader();
    while (!(await reader.read()).done);
    return answer.ok;
  };
  const all = await Promise.all(files.map(read)).catch(() => [false]);
  postMessage(all.every(Boolean));
}`;

/**
 * Loads the runtime into the browser's cache, once. In a worker: on the page's
 * own thread the end of a file of 20 MB is in the way of a scroll.
 */
export async function loadPlayer(priority: 'low' | 'auto' = 'auto') {
  const files = await Promise.all(player.map(inBuild));
  const key = files.join();
  if (files.length === 0 || asked.has(key)) return;
  asked.add(key);
  const code = URL.createObjectURL(new Blob([LOADER], { type: 'text/javascript' }));
  const worker = new Worker(code);
  const over = (all: boolean) => {
    arrived = all;
    if (!all) asked.delete(key);
    worker.terminate();
    URL.revokeObjectURL(code);
  };
  worker.onmessage = ({ data }) => over(data as boolean);
  worker.onerror = () => over(false);
  worker.postMessage({ files: files.map((file) => new URL(file, location.href).href), priority });
}

/** From the first touch on the wall to the runtime: a scroll has begun by then. */
const AFTER_TOUCH = 300;

/**
 * Loads what an effect's page waits for: once the wall is there and the browser
 * idle, the picture each stage opens with, and with a mouse the runtime, the
 * most of it; on an effect's own page the runtime at once. By touch it waits
 * for the first one, a scroll too: who looks at the first screen of the wall
 * alone does not pay for it.
 */
export function loadRuntime(root: HTMLElement) {
  const { runtime } = root.dataset;
  if (!runtime) return;
  player = JSON.parse(runtime) as string[];
  if (saveData()) return;
  if (root.matches('.effect')) return void loadPlayer('low');
  const load = () => {
    for (const link of root.querySelectorAll<HTMLElement>('[data-opens]')) loadStill(JSON.parse(link.dataset.opens!) as Opens);
    if (!touch.matches) void loadPlayer('low');
  };
  const ahead = () => (globalThis.requestIdleCallback ?? setTimeout)(load);
  if (document.readyState === 'complete') ahead();
  else addEventListener('load', ahead);
  root.addEventListener('touchstart', () => void setTimeout(() => loadPlayer(), AFTER_TOUCH), { once: true, passive: true });
}

/**
 * Adds the rest of an effect's source to its first lines when the reader comes
 * to it. Returns the whole text, waiting for the rest if it is not there yet;
 * when that fails, the next call asks for it again.
 */
export function initSource(root: HTMLElement): () => Promise<string> {
  const code = root.querySelector('code')!;
  let rest: Promise<void> | undefined;
  // The Markdown page has it all: its link shows while the rest is not here.
  const link = root.querySelector<HTMLElement>('p');
  const load = () =>
    (rest ??= (async () => {
      if (!root.dataset.rest) return;
      try {
        const answer = await fetch(root.dataset.rest);
        if (!answer.ok) throw new Error(`${answer.status}`);
        code.insertAdjacentHTML('beforeend', ((await answer.json()) as { rest: string }).rest);
        if (link) link.hidden = true;
      } catch (error) {
        rest = undefined;
        if (link) link.hidden = false;
        throw error;
      }
    })());
  const seen = new IntersectionObserver(
    ([entry]) => {
      if (!entry.isIntersecting) return;
      seen.disconnect();
      load().catch(() => {});
    },
    { rootMargin: '200px' },
  );
  seen.observe(root);
  return async () => {
    await load();
    return code.textContent ?? '';
  };
}

/** A shader that does not draw, or a picture that does not come, holds the still no longer than this after the app's first views. */
const LONGEST_WAIT = 5000;
const SETTLE_FRAMES = 10;
/** A player that still says "Loading…" this long after its page came is shown saying so: half a minute is not much on a slow line. */
const LONGEST_LOAD = 180_000;
/** The line that a demo loads comes this long after its picture stands, a good second after the press: one that is ready by then shows none. */
const SIGN_AFTER = 950;

/** Says that a stage waits, seen and spoken, if it still does in a moment. */
export function waits(stage: HTMLElement) {
  const still = stage.querySelector<HTMLElement>('.effect__still');
  const sign = stage.querySelector<HTMLElement>('.effect__loading');
  if (!still || still.dataset.loading !== undefined) return;
  still.dataset.loading = '';
  setTimeout(() => {
    if (sign && still.dataset.loading !== undefined) sign.textContent = 'Loading the effect…';
  }, SIGN_AFTER);
}

/**
 * What draws some time after the app's views: shaders, once they are compiled.
 * A `Canvas` draws in the next frame, and one with nothing on it (a pad to
 * sign on) not at all.
 */
const SHADERS = 'canvas.nsh-shader, canvas.nsh-fx-out';
/**
 * Whether the runtime has drawn a shader's `canvas`: it gives it its size as it
 * first does. Its pixels do not tell, as an effect can be clear until it plays.
 */
const drawn = (canvas: HTMLCanvasElement) => canvas.hasAttribute('width');

/** A phone shows no scrollbar at rest, as a browser with a mouse does. */
const NO_SCROLLBARS = '.nsh-scroll { scrollbar-width: none !important; } .nsh-scroll::-webkit-scrollbar { display: none; }';

/** It is there, or the reader leaves it. */
export function waitsNoMore(stage: HTMLElement) {
  delete stage.querySelector<HTMLElement>('.effect__still')?.dataset.loading;
  const sign = stage.querySelector('.effect__loading');
  if (sign) sign.textContent = '';
}

/** Uncovers the demo once it has drawn its first frame, its shaders included, or has an error to show; `shown` is told then. */
export function initStage(stage: HTMLElement, shown = () => {}) {
  const frame = stage.querySelector('iframe');
  const still = stage.querySelector<HTMLElement>('.effect__still');
  if (!frame || !still) return;
  // Without WebGL 2 the demo would show its views on nothing: the still stays, and a line says why.
  const needs = stage.querySelector<HTMLElement>('.effect__needs');
  if (needs && !document.createElement('canvas').getContext('webgl2')) {
    needs.hidden = false;
    needs.textContent = needs.dataset.text!;
    frame.remove();
    shown();
    return;
  }
  waits(stage);
  const address = inBuild(frame.dataset.src!);
  // Starting it blocks the page for some frames, so nothing may be moving: `effects-pages.ts` calls this once the tile has grown.
  address.then((src) => (frame.src = src));
  let since = 0;
  let loading = 0;
  let page: Document | undefined;
  let asked = false;
  let bars = stage.dataset.stage !== 'phone';

  // The player is on the site's origin: its page says how far it is.
  const ready = (now: number) => {
    const doc = frame.contentDocument;
    if (!doc) return true; // The browser's own error page.
    const app = doc.getElementById('app');
    if (!app) return doc.URL !== 'about:blank' && doc.readyState === 'complete';
    if (!bars) {
      bars = true;
      doc.head.append(Object.assign(doc.createElement('style'), { textContent: NO_SCROLLBARS }));
    }
    const status = doc.getElementById('status');
    if (status && page !== doc) {
      page = doc;
      loading = now;
    }
    // The player's script runs nothing when `nsh.js` does not load: its page
    // would say "Loading…" for good.
    if (status && !asked && doc.readyState === 'complete' && status.textContent === 'Loading…') {
      asked = true;
      fetch(new URL('nsh.js', doc.URL))
        .then((answer) => answer.ok, () => false)
        .then((ok) => ok || (status.textContent = 'The demo did not load.'));
    }
    if (status && status.style.display !== 'none') return status.textContent !== 'Loading…' || now - loading > LONGEST_LOAD;
    // The app's first view (`nsh-v`) comes a while after the player's own root,
    // which is empty and white. It is hidden while the app's fonts load.
    const view = app.querySelector('.nsh-v');
    if (!view || doc.defaultView!.getComputedStyle(view).visibility === 'hidden') return false;
    since ||= now;
    if (now - since > LONGEST_WAIT) return true;
    const seen = (element: Element) => {
      const box = element.getBoundingClientRect();
      return box.width > 0 && box.height > 0 && box.bottom > 0 && box.top < doc.documentElement.clientHeight;
    };
    // `complete` is also true of a picture that failed, which shows nothing more.
    const pictures = [...app.querySelectorAll('img')].every((picture) => picture.complete || !seen(picture));
    return pictures && [...app.querySelectorAll<HTMLCanvasElement>(SHADERS)].every((canvas) => drawn(canvas) || !seen(canvas));
  };
  let frames = 0;
  const look = (now: number) => {
    // Then a few frames more: an effect over other shaders shows them later than its own first frame.
    if (frames > 0 || ready(now)) frames++;
    if (frames > SETTLE_FRAMES) {
      still.dataset.drawn = '';
      waitsNoMore(stage);
      shown();
    } else requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
}
