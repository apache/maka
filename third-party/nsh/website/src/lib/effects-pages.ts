// The way between the Effects wall and the effects' pages. It is one document:
// at the press a stage is laid out where the next page has it and the tile's
// picture grows into it, whatever the network does; the page itself is fetched
// meanwhile and put round the stage. So the picture that has arrived is the one
// that stays, and the way back starts as fast. The addresses are real: each is a
// page of its own when it is loaded, opened in a tab or without scripts.
import { addCopyButton } from './code-copy';
import { askAgain, inBuild, initSource, initStage, initTiles, loadPlayer, loadRuntime, loopsAfter, openEarly, runtimeHere, saveData, schedule, shapeIn, stop, waits, waitsNoMore } from './effects-client';
import type { Opens } from './effects';

/** How long the picture moves, and how long everything else fades, in milliseconds. */
const MOVE = 340;
const FADE = 180;
/** The tile's picture has gone over into the stage's own by then, or begins to on the way back. */
const CROSS = 110;
/** What a page's head says about it. */
const ABOUT = 'link[rel="canonical"], link[hreflang], meta[name="description"], meta[property^="og:"]';

/** A page as it was fetched. */
interface Page {
  title: string;
  lang: string;
  head: Element[];
  /** The links of the bar and the footer: the bar's lead to this page in other versions. */
  links: (string | null)[];
  scripts: string;
  view: HTMLElement;
}

/** What is shown: the wall or an effect's page. */
interface View {
  path: string;
  root: HTMLElement;
}

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** The way that is under way. `box` is where its picture is now. */
interface Move {
  path?: string;
  box?: () => Box;
  end: () => void;
}

const calm = matchMedia('(prefers-reduced-motion: reduce)');
const pathOf = (address: string) => new URL(address, location.href).pathname.replace(/(.)\/$/, '$1');
/** The effect a path is the page of; '' for the wall, null for any other page. */
export const effectAt = (path: string) => {
  const match = /(?:^|\/)effects(?:\/([a-z0-9-]+))?$/.exec(path);
  return match ? (match[1] ?? '') : null;
};
const stageOf = (view: View) => view.root.querySelector<HTMLElement>('.effect__stage');
/** What an effect's page has under the name: its source, and the tiles of others. */
const belowIn = ({ root }: Pick<View, 'root'>) => root.querySelectorAll<HTMLElement>('.effect__body, .effect__more');
const pictureOf = (tile: Element | null | undefined) => tile?.querySelector<HTMLElement>('.effect-tile__picture') ?? null;
const tileIn = (view: View, path: string) => {
  const id = effectAt(path);
  return id ? pictureOf(view.root.querySelector(`.effect-tile[data-effect="${id}"]`)) : null;
};
const inSight = (box: Box) => box.y + box.height > 0 && box.y < innerHeight;

/** The site's ease, quick off the mark: `cubic-bezier(0.2, 0, 0, 1)`. */
export function ease(t: number) {
  let [low, high] = [0, 1];
  let u = t;
  for (let i = 0; i < 24; i++) {
    u = (low + high) / 2;
    if (0.6 * (1 - u) ** 2 * u + u ** 3 < t) low = u;
    else high = u;
  }
  return 3 * (1 - u) * u ** 2 + u ** 3;
}

/**
 * The frames that show a stage laid out at `rest` as the box between `from` and
 * `to`, filled and not stretched. One even scale of the stage, and moves: a
 * browser that is told of more scales within each other draws the demo's text
 * and shapes anew for the largest they could come to. What is cut off is cut
 * by two boxes, the stage and the one in it (`clip`), each with its corners,
 * which are moved apart over what they show (`inner`). `over` fills the same
 * box with a picture of the size `tile`.
 */
export function flight(rest: Box, from: Box, to: Box, tile?: { width: number; height: number }, steps = 40) {
  const frames = { stage: [] as string[], clip: [] as string[], inner: [] as string[], over: [] as string[], scale: [] as number[] };
  for (let i = 0; i <= steps; i++) {
    const k = ease(i / steps);
    const at = (key: keyof Box) => from[key] + (to[key] - from[key]) * k;
    const scale = Math.max(at('width') / rest.width, at('height') / rest.height);
    const [width, height] = [at('width') / scale, at('height') / scale];
    // As much is cut off at both ends, and only of the width or of the height.
    const [x, y] = [(rest.width - width) / 2, (rest.height - height) / 2];
    frames.scale.push(scale);
    frames.stage.push(`translate(${at('x') - 2 * scale * x - rest.x}px, ${at('y') - 2 * scale * y - rest.y}px) scale(${scale})`);
    frames.clip.push(`translate(${2 * x}px, ${2 * y}px)`);
    frames.inner.push(`translate(${-x}px, ${-y}px)`);
    if (!tile) continue;
    const cover = Math.max(width / tile.width, height / tile.height);
    // The stage's border is outside of what lies in it.
    frames.over.push(`translate(${(width - cover * tile.width) / 2 - 1}px, ${(height - cover * tile.height) / 2 - 1}px) scale(${cover})`);
  }
  return frames;
}

const pages = new Map<string, Page | Promise<Page>>();
const opens = new Map<string, Opens>();
let main: HTMLElement;
let now: View;
/** The wall, once it has been open: kept as it was left. */
let wall: (View & { y: number }) | undefined;
let move: Move | undefined;
/** A tile's loop that plays on in the stage, over its still, while the runtime is on its way. */
let lingers: { stage: HTMLElement; over: HTMLElement; rest: string; end: (fades?: boolean) => void } | undefined;
/** Tells apart what was asked for last. */
let turn = 0;
/** While a wall is on its way, which stands for nothing until it is there: what has faded round the stage. */
let leaving: Animation[] | undefined;

const scripts = (doc: Document) => [...doc.querySelectorAll<HTMLScriptElement>('script[type="module"][src]')].map((script) => script.getAttribute('src')).sort().join();
const shellLinks = (doc: Document) => [...doc.querySelectorAll('.site-nav a, .site-nav ~ footer a')];
const viewIn = (doc: Document) => doc.querySelector<HTMLElement>('#main > .effects, #main > .effect');

function read(doc: Document): Page {
  return {
    title: doc.title,
    lang: doc.documentElement.lang,
    head: [...doc.head.querySelectorAll(ABOUT)],
    links: shellLinks(doc).map((link) => link.getAttribute('href')),
    scripts: scripts(doc),
    view: document.importNode(viewIn(doc)!, true),
  };
}

/** The page at `path`, fetched once. */
function pageAt(path: string): Page | Promise<Page> {
  const known = pages.get(path);
  if (known) return known;
  const asked = fetch(path).then(async (answer) => {
    if (!answer.ok) throw new Error(`${answer.status}`);
    const page = read(new DOMParser().parseFromString(await answer.text(), 'text/html'));
    pages.set(path, page);
    return page;
  });
  pages.set(path, asked);
  asked.catch(() => pages.delete(path));
  return asked;
}

/** Makes a view that has come to rest work: its tiles, its demo, its source. */
function start({ root }: View) {
  initTiles(root);
  loadRuntime(root);
  const stage = root.querySelector<HTMLElement>('.effect__stage');
  if (!stage) return;
  initStage(stage, () => lingers?.stage === stage && lingers.end(true));
  const source = root.querySelector<HTMLElement>('[data-code]')!;
  addCopyButton(source.querySelector('pre')!, initSource(source));
}

/** Learns what the links of a view open with, and loads it as the reader reaches for one. */
function know(root: ParentNode) {
  for (const link of root.querySelectorAll<HTMLAnchorElement>('a[data-opens]')) {
    const path = pathOf(link.href);
    const what = JSON.parse(link.dataset.opens!) as Opens;
    opens.set(path, what);
    const reach = () => {
      if (saveData()) return;
      openEarly(what);
      Promise.resolve(pageAt(path)).catch(() => {});
    };
    for (const event of ['pointerenter', 'touchstart', 'focus']) link.addEventListener(event, reach, { passive: true });
  }
}

/** The stage of an effect with its opening picture, where its page has it, and nothing round it yet. */
function layOut(path: string, { stage, stills, squareTo }: Opens): View {
  const root = document.createElement('div');
  root.className = 'effect';
  root.lang = 'en';
  // Below it is the ground alone until the page is there.
  root.style.minHeight = '120vh';
  root.innerHTML = '<div class="effect__bar"></div><div class="effect__stage"><div class="effect__clip"><div class="effect__device"><div class="effect__still"><img alt="" decoding="sync" fetchpriority="high" draggable="false"></div></div></div><p class="effect__loading" role="status"></p></div>';
  root.querySelector<HTMLElement>('.effect__stage')!.dataset.stage = stage;
  const picture = root.querySelector('img')!;
  // `wide` is the one that no rule hides; more than one: they fill the stage.
  if (Object.keys(stills).length > 1) picture.dataset.opening = 'wide';
  picture.src = stills[shapeIn(innerWidth, innerHeight, stills, squareTo)] ?? stills.wide ?? '';
  return { path, root };
}

/** Puts an effect's page round its stage: the bar and the name first, what is below once all stands. */
function fill({ root }: Pick<View, 'root'>, page: Page) {
  if (root.dataset.filled !== undefined) return;
  root.dataset.filled = '';
  const view = page.view.cloneNode(true) as HTMLElement;
  if (view.dataset.runtime) root.dataset.runtime = view.dataset.runtime;
  const stage = root.querySelector('.effect__stage')!;
  root.querySelector('.effect__bar')!.replaceWith(view.querySelector('.effect__bar')!);
  if (wall) root.querySelector<HTMLAnchorElement>('.effect__bar a')!.href = wall.path;
  const [frame, needs] = [view.querySelector('.effect__stage iframe'), view.querySelector('.effect__needs')];
  if (frame) stage.querySelector('.effect__device')!.prepend(frame);
  if (needs) stage.append(needs);
  view.querySelector('.effect__stage')!.remove();
  stage.after(...view.children);
  for (const below of belowIn({ root })) below.hidden = true;
  know(root);
}

/** What the browser, search and sharing are told about the page. */
function tell(page: Page) {
  document.title = page.title;
  document.head.querySelectorAll(ABOUT).forEach((old) => old.remove());
  document.head.append(...page.head.map((element) => document.importNode(element, true)));
  const links = shellLinks(document);
  // Not from the Chinese wall, which keeps its bar round an English page.
  if (page.links.length === links.length && page.head.length > 0 && !document.documentElement.lang.startsWith('zh')) {
    links.forEach((link, i) => page.links[i] !== null && link.setAttribute('href', page.links[i]!));
  }
}

const boxOf = (element: Element): Box => {
  const { x, y, width, height } = element.getBoundingClientRect();
  return { x, y, width, height };
};

/**
 * The tile's picture as it is seen now. `loop`, the one that plays, comes along
 * itself: a copy of its frame is drawn in a way of its own, which takes a
 * browser that does it for the first time a tenth of a second.
 */
function pictureNow(tile: HTMLElement, loop: HTMLVideoElement | null): HTMLElement {
  const layer = document.createElement('div');
  const { width, height } = boxOf(tile);
  layer.style.cssText = `position:absolute;inset:0 auto auto 0;width:${width}px;height:${height}px;pointer-events:none`;
  const add = (picture: HTMLElement) => {
    picture.style.cssText = 'position:absolute;inset:0;width:100%;height:100%;object-fit:cover';
    layer.append(picture);
  };
  const image = tile.querySelector('img');
  if (image) {
    const copy = image.cloneNode() as HTMLImageElement;
    copy.decoding = 'sync';
    copy.loading = 'eager';
    add(copy);
  }
  if (loop) add(loop);
  return layer;
}

/**
 * Whether a loop of the size `one` can stand for an effect in a stage of the
 * size `other`, which it fills: of one that is as clearly wide or high as the
 * stage a good half is enough, of any other little may be cut off.
 */
export const suits = (one: Pick<Box, 'width' | 'height'>, other: Pick<Box, 'width' | 'height'>) => {
  const [a, b] = [one.width / one.height, other.width / other.height];
  const alike = (a > 1.1 && b > 1.1) || (a < 0.9 && b < 0.9);
  return Math.min(a / b, b / a) > (alike ? 0.55 : 0.7);
};

/** What moves and fades on one way, and how it is all undone. `keeps` says whether the loop of a tile plays on in a stage of the size it goes to. */
function motion(keeps: (tile: Box, stage: Box) => boolean = () => false) {
  const running: Animation[] = [];
  const undo: (() => void)[] = [];
  const animate = (element: Element, frames: Keyframe[], options: KeyframeAnimationOptions) => {
    const animation = element.animate(frames, { fill: 'both', ...options });
    // The first picture after the press has moved already.
    animation.currentTime = 16;
    running.push(animation);
    return animation;
  };
  const fade = (element: Element, to: 0 | 1, duration = FADE, delay = 0) => {
    // What had faded while a wall was on its way does not come up again.
    const from = to ? 0 : getComputedStyle(element).opacity;
    return animate(element, [{ opacity: from }, { opacity: to }], { duration, delay, easing: 'ease-out' });
  };
  let coming: Promise<unknown> | undefined;
  let stood = false;
  /** Moves a stage between two boxes, over it the picture of `tile` on its way out (0) or in (1). */
  const fly = (stage: HTMLElement, a: Box, b: Box, tile?: HTMLElement, to: 0 | 1 = 0) => {
    const clip = stage.querySelector<HTMLElement>('.effect__clip')!;
    const inner = clip.firstElementChild as HTMLElement;
    const { background, borderTopLeftRadius } = getComputedStyle(stage);
    const frames = flight(boxOf(stage), a, b, tile && boxOf(tile));
    const parts: [HTMLElement, string[]][] = [[stage, frames.stage], [clip, frames.clip], [inner, frames.inner]];
    if (tile) {
      const loop = to ? null : tile.querySelector<HTMLVideoElement>('video[data-playing]');
      loop?.pause();
      const over = pictureNow(tile, loop);
      clip.append(over);
      const playsOn = loop && keeps(boxOf(tile), b);
      if (playsOn) loop.play().catch(() => {});
      parts.push([over, frames.over]);
      tile.style.visibility = 'hidden';
      const putBack = () => {
        if (loop) {
          loop.style.cssText = '';
          tile.append(loop);
          stop(tile.parentElement!);
        }
        over.remove();
      };
      undo.push(() => {
        tile.style.visibility = '';
        if (!playsOn || !stood) return putBack();
        const rest = frames.over.at(-1)!;
        over.style.transform = rest;
        lingers = {
          stage,
          over,
          rest,
          end: (fades) => {
            lingers = undefined;
            if (!fades) return putBack();
            const gone = over.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 200, fill: 'both' });
            gone.onfinish = putBack;
          },
        };
      });
      if (to) fade(over, 1, CROSS, MOVE - CROSS);
      else if (!playsOn) {
        // The stage's own picture may still be on its way: the tile's stands for it.
        const own = stage.querySelector('img');
        const gone = () => void (over.isConnected && fade(over, 0, CROSS));
        if (!own || own.complete) gone();
        else own.decode().then(gone, () => {});
        coming = own && !own.complete ? own.decode().then(() => new Promise((done) => setTimeout(done, CROSS))).catch(() => {}) : undefined;
      }
    }
    // A loop that still plays in this stage goes with its demo.
    if (lingers?.stage === stage) parts.push([lingers.over, frames.inner.map((inner) => `${inner} ${lingers!.rest}`)]);
    // Where the two boxes do not lie on each other, the stage has nothing of its own to show.
    clip.style.cssText = `overflow:hidden;background:${background}`;
    stage.style.background = 'none';
    // Its box is larger than what is seen of it, and lies over the bar.
    stage.style.pointerEvents = 'none';
    stage.style.borderColor = 'transparent';
    for (const [part, transforms] of parts) {
      part.style.transformOrigin = '0 0';
      animate(part, transforms.map((transform) => ({ transform })), { duration: MOVE });
    }
    const [r, s] = [parseFloat(borderTopLeftRadius) || 0, tile ? parseFloat(getComputedStyle(tile).borderTopLeftRadius) || 0 : 0];
    const corners = frames.scale.map((scale, i) => {
      const k = Math.abs(ease(i / (frames.scale.length - 1)) - (to ? 1 : 0));
      return (tile ? s + (r - s) * k : r) / scale;
    });
    animate(stage, corners.map((corner) => ({ borderRadius: `${corner}px` })), { duration: MOVE });
    animate(clip, corners.map((corner) => ({ borderRadius: `${Math.max(corner - 1, 0)}px` })), { duration: MOVE });
    undo.push(() => {
      clip.style.cssText = stage.style.pointerEvents = stage.style.background = stage.style.borderColor = stage.style.transformOrigin = inner.style.transformOrigin = '';
    });
    /** What is seen of it: what both boxes show. */
    return () => {
      const [one, two] = [boxOf(stage), boxOf(clip)];
      const [x, y] = [Math.max(one.x, two.x), Math.max(one.y, two.y)];
      return { x, y, width: Math.min(one.x + one.width, two.x + two.width) - x, height: Math.min(one.y + one.height, two.y + two.height) - y };
    };
  };
  /** The stage's own picture, while it is still on its way. */
  const late = () => coming;
  /** All has come to rest: what is undone now stays as it stands. */
  const stand = () => void (stood = true);
  return { running, undo, animate, fade, fly, late, stand };
}

/**
 * Shows `next` in place of the view that is there, whose picture grows out of
 * its tile or goes back into it. `y` is where `next` is scrolled to. Resolves
 * when all stands; false when another way was taken before.
 */
async function show(next: View, y: number, seek: boolean): Promise<boolean> {
  const last = now;
  const before = move;
  const mid = before?.box?.();
  const lastStage = stageOf(last);
  let from = lastStage && (before?.path === last.path && mid ? mid : boxOf(lastStage));
  const opened = tileIn(last, next.path);
  const start = opened && boxOf(opened);
  const top = boxOf(last.root).y;
  // A source of a thousand lines is work in every frame, seen or not.
  for (const below of belowIn(last)) if (!inSight(boxOf(below))) below.hidden = true;
  before?.end();
  now = next;
  if (lastStage) waitsNoMore(lastStage);

  // Both lie in the document while one goes: a reader who scrolls moves both.
  const { style } = last.root;
  main.append(next.root);
  style.cssText += ';position:absolute;left:0;right:0;top:0';
  scrollTo(0, y);
  let target = tileIn(next, last.path);
  if (seek && target && !inSight(boxOf(target))) target.scrollIntoView({ block: 'center' });
  style.top = `${top - boxOf(last.root).y}px`;

  const { running, undo, fade, fly, late, stand } = motion((tile, stage) => !runtimeHere() && suits(tile, stage));
  const layer = (view: View, z: number) => {
    view.root.style.zIndex = `${z}`;
    if (!view.root.style.position) view.root.style.position = 'relative';
    undo.push(() => ((view.root.style.zIndex = ''), (view.root.style.position = '')));
  };
  const nextStage = stageOf(next);
  const others = (view: View) => [...view.root.children].filter((child) => !child.matches('.effect__stage, style'));
  const way: Move = { end: () => {} };
  move = way;

  if (calm.matches) {
    fade(next.root, 1, 120);
    fade(last.root, 0, 120);
  } else if (nextStage && start && opened && inSight(start)) {
    // Out of its tile; from where it is, when it was on its way back.
    layer(next, 2);
    way.path = next.path;
    way.box = fly(nextStage, before?.path === next.path && mid ? mid : start, boxOf(nextStage), opened);
    fade(last.root, 0);
    others(next).forEach((child) => fade(child, 1));
  } else if (lastStage && from && target && inSight(from) && inSight(boxOf(target))) {
    style.zIndex = '2';
    way.path = last.path;
    way.box = fly(lastStage, from, boxOf(target), target, 1);
    others(last).forEach((child) => fade(child, 0));
    fade(next.root, 1);
  } else {
    layer(next, 2);
    // Another effect in the same place, even while that place is still growing.
    if (nextStage && lastStage && from && mid && before?.path === last.path) {
      way.path = next.path;
      const box = boxOf(nextStage);
      way.box = fly(nextStage, from, box);
      fly(lastStage, from, box);
    }
    fade(next.root, 1, FADE);
    fade(last.root, 0, FADE);
  }

  let over = false;
  way.end = () => {
    if (over) return;
    over = true;
    if (lingers && last.root.contains(lingers.stage)) lingers.end();
    undo.forEach((step) => step());
    running.forEach((animation) => animation.cancel());
    // Out of the page the browser stops them, and they would come back as they were.
    last.root.querySelectorAll<HTMLElement>('.effect-tile').forEach(stop);
    last.root.remove();
    style.cssText = '';
    if (move === way) move = undefined;
  };
  await Promise.all(running.map((animation) => animation.finished)).catch(() => {});
  if (over) return false;
  // In its place, the tile's picture stays until the stage's own has come; the line says that it loads.
  if (late() && nextStage) {
    waits(nextStage);
    await late();
    if (over) return false;
  }
  stand();
  way.end();
  return true;
}

/** The reader did something this long ago at the latest, or a rehearsal waits. */
const QUIET = 250;
/** Between two steps of a rehearsal, at least: what one draws for the first time is drawn before the next. */
const STEP = 60;
/** The browser gives out no more frames than this while one is still being drawn. */
const FRAMES = 4;
const atMost = (waits: Promise<unknown>, time: number) => Promise.race([waits, new Promise((done) => setTimeout(done, time))]);
let touched = 0;
let rehearsal: HTMLElement | undefined;

/** Resolves when the reader has been still for a moment. */
async function quiet() {
  for (let left = 1; left > 0; ) {
    left = touched + QUIET - performance.now();
    if (left > 0 || document.hidden) await new Promise((done) => setTimeout(done, Math.max(left, QUIET)));
  }
  await new Promise((done) => (globalThis.requestIdleCallback ?? setTimeout)(done));
}

/** A room over the page that is drawn and cannot be seen, for `parts`. */
function open(...parts: HTMLElement[]) {
  const room = document.createElement('div');
  room.className = 'effects-rehearsal';
  room.inert = true;
  room.setAttribute('aria-hidden', 'true');
  for (const part of parts) part.style.cssText = 'position:absolute;left:0;right:0;top:0';
  room.append(...parts);
  main.append(room);
  return (rehearsal = room);
}

/**
 * Shows `parts` of what moves in `room` as it is `at` so many milliseconds, for as long as it takes to be drawn; false
 * when the reader has gone on.
 */
async function draw(room: HTMLElement, parts: HTMLElement[], moving: Animation[], at: number) {
  if (rehearsal !== room) return false;
  for (const part of parts) {
    part.hidden = false;
    part.style.visibility = 'visible';
  }
  for (const animation of moving) animation.currentTime = at;
  const drawn = (async () => {
    for (let i = 0; i < FRAMES; i++) await new Promise(requestAnimationFrame);
  })();
  await Promise.all([atMost(drawn, 10 * STEP), new Promise((done) => setTimeout(done, STEP))]);
  return rehearsal === room;
}

/** On the way back a demo runs in the stage: this stands for it, and needs no player. */
const STANDIN = `<!doctype html><style>
body { margin: 0; background: #222; color: #fff; font: 600 15px system-ui; }
canvas, div { position: absolute; }
canvas { width: 100%; height: 100%; }
div { left: 40%; top: 40%; padding: 8px 14px; border: 1px solid #fff2; border-radius: 10px; background: #333e; box-shadow: 0 1px 0 #0005; }
</style><canvas></canvas><div style="transform: rotate(-2.6deg)">Aa</div><div style="top: 60%; opacity: .9">Aa</div>
<script>document.querySelector('canvas').getContext('2d').fillRect(9, 9, 99, 99)</script>`;

/** For a tile's loop, a grey one of its size and four frames: a film is drawn in ways of its own, and no loop has come yet. */
const FILM = 'data:video/mp4;base64,AAAAIGZ0eXBpc29tAAACAGlzb21pc28yYXZjMW1wNDEAAANXbW9vdgAAAGxtdmhkAAAAAAAAAAAAAAAAAAAD6AAAAZAAAQAAAQAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAqZ0cmFrAAAAXHRraGQAAAADAAAAAAAAAAAAAAABAAAAAAAAAZAAAAAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAA+gAAASsAAAAAAAkZWR0cwAAABxlbHN0AAAAAAAAAAEAAAGQAAAIAAABAAAAAAIebWRpYQAAACBtZGhkAAAAAAAAAAAAAAAAAAAoAAAAEABVxAAAAAAALWhkbHIAAAAAAAAAAHZpZGUAAAAAAAAAAAAAAABWaWRlb0hhbmRsZXIAAAAByW1pbmYAAAAUdm1oZAAAAAEAAAAAAAAAAAAAACRkaW5mAAAAHGRyZWYAAAAAAAAAAQAAAAx1cmwgAAAAAQAAAYlzdGJsAAAA2XN0c2QAAAAAAAAAAQAAAMlhdmMxAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAAA+gErABIAAAASAAAAAAAAAABDExhdmMgbGlieDI2NAAAAAAAAAAAAAAAAAAAAAAAAAAAGP//AAAAPGF2Y0MBZAAg/+EAH2dkACCs2UD8CX5bwFqAhoCgAAADACAAAAMCgeMGMsABAAZo6+Dksiz9+PgAAAAAE2NvbHJuY2x4AAEADQABAAAAABBwYXNwAAAAAQAAAAEAAAAUYnRydAAAAAAAAFUAAAAAAAAAABhzdHRzAAAAAAAAAAEAAAAEAAAEAAAAABRzdHNzAAAAAAAAAAEAAAABAAAAKGN0dHMAAAAAAAAAAwAAAAEAAAgAAAAAAQAAEAAAAAACAAAEAAAAABxzdHNjAAAAAAAAAAEAAAABAAAABAAAAAEAAAAkc3RzegAAAAAAAAAAAAAABAAAA7sAAAAtAAAALAAAACwAAAAUc3RjbwAAAAAAAAABAAADhwAAAD11ZHRhAAAANW1ldGEAAAAAAAAAIWhkbHIAAAAAAAAAAG1kaXJhcHBsAAAAAAAAAAAAAAAACGlsc3QAAAAIZnJlZQAABEhtZGF0AAACrwYF//+r3EXpvebZSLeWLNgg2SPu73gyNjQgLSBjb3JlIDE2NSByMzIyMiBiMzU2MDVhIC0gSC4yNjQvTVBFRy00IEFWQyBjb2RlYyAtIENvcHlsZWZ0IDIwMDMtMjAyNSAtIGh0dHA6Ly93d3cudmlkZW9sYW4ub3JnL3gyNjQuaHRtbCAtIG9wdGlvbnM6IGNhYmFjPTEgcmVmPTMgZGVibG9jaz0xOjA6MCBhbmFseXNlPTB4MzoweDExMyBtZT1oZXggc3VibWU9NyBwc3k9MSBwc3lfcmQ9MS4wMDowLjAwIG1peGVkX3JlZj0xIG1lX3JhbmdlPTE2IGNocm9tYV9tZT0xIHRyZWxsaXM9MSA4eDhkY3Q9MSBjcW09MCBkZWFkem9uZT0yMSwxMSBmYXN0X3Bza2lwPTEgY2hyb21hX3FwX29mZnNldD0tMiB0aHJlYWRzPTE4IGxvb2thaGVhZF90aHJlYWRzPTMgc2xpY2VkX3RocmVhZHM9MCBucj0wIGRlY2ltYXRlPTEgaW50ZXJsYWNlZD0wIGJsdXJheV9jb21wYXQ9MCBjb25zdHJhaW5lZF9pbnRyYT0wIGJmcmFtZXM9MyBiX3B5cmFtaWQ9MiBiX2FkYXB0PTEgYl9iaWFzPTAgZGlyZWN0PTEgd2VpZ2h0Yj0xIG9wZW5fZ29wPTAgd2VpZ2h0cD0yIGtleWludD0yNTAga2V5aW50X21pbj0xMCBzY2VuZWN1dD00MCBpbnRyYV9yZWZyZXNoPTAgcmNfbG9va2FoZWFkPTQwIHJjPWNyZiBtYnRyZWU9MSBjcmY9NDAuMCBxY29tcD0wLjYwIHFwbWluPTAgcXBtYXg9NjkgcXBzdGVwPTQgaXBfcmF0aW89MS40MCBhcT0xOjEuMDAAgAAAAQRliIQAP//+yk+BSQaNwqWRYB/SY6AYNEvNgAAAAwAAAwAAAwAIqcsh4sM0l/kAAAMAABCwAX8AQIAMYAO4AToAfwAzQBRAC0AF4ALwAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAAADAABswQAAAClBmiNsQ38AAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMBNwAAAChBnkF4hv8AAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAAAMAALKBAAAAKAGeYmpDfwAAAwAAAwAAAwAAAwAAAwAAAwAAAwAAAwAAAwAAAwAAsoA=';

/**
 * Goes once from the page that is open to an effect's. The first time a
 * browser draws something it compiles how, on the thread that draws
 * everything: 0.3 s in the middle of the first way, were it not for this. One
 * thing after another, each while the reader does nothing, so that none of
 * them is in the way of a scroll or a pointer.
 */
async function rehearse() {
  const link = now.root.querySelector<HTMLAnchorElement>('.effect-tile[data-opens]');
  if (!link || saveData() || calm.matches) return;
  const path = pathOf(link.href);
  const page = await pageAt(path);
  await quiet();
  if (turn) return;
  const next = layOut(path, opens.get(path)!);
  // Without it the tile's picture does not fade, and that is drawn in a way of its own.
  await atMost(next.root.querySelector('img')!.decode().catch(() => {}), 5000);
  await quiet();
  if (turn) return;
  fill(next, page);
  const old = now.root.cloneNode(true) as HTMLElement;
  const room = open(old, next.root);
  room.querySelectorAll('iframe, video, .effect__stage .effect__needs, .effect:first-child .effect__body').forEach((part) => part.remove());
  const stage = stageOf(next)!;
  const demo = document.createElement('iframe');
  demo.srcdoc = STANDIN;
  stage.querySelector('.effect__device')!.prepend(demo);
  const tile = pictureOf(old.querySelector('.effect-tile'))!;
  old.style.top = `${innerHeight / 3 - boxOf(tile).y}px`;
  const [small, large] = [boxOf(tile), boxOf(stage)];
  const others = [...next.root.children].filter((part) => part !== stage) as HTMLElement[];
  const all = [old, ...old.querySelectorAll<HTMLElement>('*')];
  const film = document.createElement('video');
  Object.assign(film, { muted: true, loop: true, playsInline: true, src: FILM });
  film.dataset.playing = '';
  tile.append(film);
  // Its first frame, or none: a browser may refuse to play it.
  await atMost(film.play().catch(() => {}), 500);
  // A tile that is pressed, whose loop has begun.
  const second = pictureOf(old.querySelectorAll('.effect-tile')[1]);
  if (second) {
    const plain = film.cloneNode() as HTMLVideoElement;
    plain.muted = true;
    second.append(plain);
    second.style.transform = 'scale(0.985)';
    plain.play().catch(() => {});
  }
  let on = rehearsal === room;
  for (const to of [0, 1] as const) {
    if (!on) break;
    const { running, undo, fade, fly } = motion();
    if (to) stage.querySelector('.effect__still')?.remove();
    if (to) fly(stage, large, small, tile, 1);
    else fly(stage, small, large, tile);
    // What is drawn together is compiled side by side: few steps, for the first loop to start soon.
    for (const parts of [[stage, ...stage.querySelectorAll<HTMLElement>('*')], others, all.filter((each) => each !== tile)]) {
      await quiet();
      const last = parts.includes(old);
      if (last) fade(old, to);
      else if (parts === others) for (const part of others) fade(part, to ? 0 : 1);
      if (!(on = on && (await draw(room, parts, running, to ? MOVE - CROSS / 2 : CROSS / 2)))) break;
      if (!last || to) continue;
      // The wall scrolled on, with the pictures of its first row cut off by the screen's edge.
      const { top } = old.style;
      old.style.top = `${parseFloat(top) - small.y - small.height / 2}px`;
      if (!(on = await draw(room, [old], running, CROSS / 2))) break;
      old.style.top = top;
    }
    undo.forEach((step) => step());
    running.forEach((animation) => animation.cancel());
    film.remove();
  }
  // A tile of another shape is cut off elsewhere, and its picture made smaller instead of larger. Then a loop that
  // plays on, as large as it is and made larger: the two are drawn differently.
  const shape = (each: HTMLElement) => each.dataset.tile;
  const other = [...old.querySelectorAll<HTMLElement>('.effect-tile')].find((each) => shape(each) !== shape(tile.parentElement!) && each.querySelector('img')?.complete);
  for (const plays of [0, 1, 8]) {
    if (!on) break;
    await quiet();
    if (!(on = rehearsal === room)) break;
    const { running, undo, fly } = motion(() => plays > 0);
    const picture = pictureOf(other) ?? tile;
    if (plays) picture.append(film);
    fly(stage, { ...boxOf(picture), y: small.y }, large, picture);
    for (const part of stage.querySelectorAll<HTMLElement>('*')) part.style.visibility = 'visible';
    if (plays > 1) film.style.scale = `${plays}`;
    if (!plays) {
      // A fading picture whose four edges are all cut off is drawn without smoothing them. On the ways that takes a fraction
      // of a pixel, so here is one for which it is certain.
      const cut = stage.querySelector('.effect__clip')!.lastElementChild!.cloneNode(true) as HTMLElement;
      cut.querySelector('video')?.remove();
      cut.style.cssText = 'position:absolute;inset:-10%;opacity:0.5;will-change:transform,opacity';
      stage.querySelector('.effect__clip')!.append(cut);
      undo.push(() => cut.remove());
    }
    // Taken along, it shows nothing until its next frame.
    if (plays && film.requestVideoFrameCallback) await atMost(new Promise((done) => film.requestVideoFrameCallback(done)), 4 * STEP);
    on = await draw(room, [stage], running, CROSS / 2);
    undo.forEach((step) => step());
    running.forEach((animation) => animation.cancel());
    film.remove();
  }
  // Previous and Next: a whole page fades, not its parts. Its buttons are below the screen on a phone.
  await quiet();
  if (on && rehearsal === room) {
    const { running, fade } = motion();
    for (const part of next.root.querySelectorAll<HTMLElement>('*')) part.style.visibility = 'visible';
    const { y, height } = boxOf(next.root.querySelector('.effect__about')!);
    next.root.style.top = `${Math.min(0, innerHeight - y - height)}px`;
    fade(next.root, 1);
    await draw(room, [next.root], running, FADE / 2);
  }
  room.remove();
  if (rehearsal === room) rehearsal = undefined;
}

const keyOf = () => (history.state as { effects?: string } | null)?.effects;
const placed = (key: string | undefined) => {
  try {
    return Number(sessionStorage.getItem(`effects-${key}`)) || 0;
  } catch {
    return 0;
  }
};
const place = (key: string | undefined) => {
  try {
    if (key) sessionStorage.setItem(`effects-${key}`, `${Math.round(scrollY)}`);
  } catch {}
};
let key: string | undefined;

/** Goes to the wall or an effect's page at `path`; `back` to one that was open, at the place it was left. */
async function go(path: string, back: boolean) {
  const mine = ++turn;
  // The address is of a wall that did not come: where this page was scrolled to is not its place.
  if (!leaving) place(key);
  leaving = undefined;
  rehearsal = void rehearsal?.remove();
  const id = effectAt(path);
  const what = opens.get(path);
  // Nothing is known of its stage: as any other link.
  if (id && !what) return back ? location.reload() : location.assign(path);
  if (wall === now || !effectAt(now.path)) wall = { ...now, y: scrollY };
  if (!back) history.pushState({ effects: (key = Math.random().toString(36).slice(2)) }, '', path);
  else key = keyOf();
  try {
    let page = pages.get(path);
    let next: View;
    if (id) {
      // On its way while the picture moves, for the demo to start right after.
      askAgain();
      void loadPlayer();
      next = layOut(path, what!);
      if (page && !(page instanceof Promise)) fill(next, page);
      // Its tiles below the stage, for the way back into one of them.
      if (back && next.root.dataset.filled !== undefined) reveal(next);
    } else if (wall?.path === path) next = wall;
    else {
      if (!page || page instanceof Promise) {
        leaving = [...now.root.children].filter((child) => !child.matches('.effect__stage, style')).map((child) => child.animate([{ opacity: 0 }], { duration: FADE, fill: 'both' }));
        page = await pageAt(path);
        if (mine !== turn) return;
        leaving = undefined;
      }
      // Its bar is in the other language: from a Chinese wall to an effect, loaded there, and back.
      if (page.lang !== document.documentElement.lang) {
        // The place to leave is the one of the page that is still shown, not of the wall whose address this is by now.
        key = undefined;
        return location.reload();
      }
      next = { path, root: page.view.cloneNode(true) as HTMLElement };
      know(next.root);
      initTiles(next.root);
      loadRuntime(next.root);
    }
    const from = now.path;
    const stands = show(next, back ? placed(key) : id ? 0 : (wall?.y ?? 0), !back);
    const known = await pageAt(path);
    if (id && mine === turn && next.root.dataset.filled === undefined) {
      fill(next, known);
      if (!calm.matches) for (const child of next.root.children) if (!child.matches('.effect__stage, style')) child.animate([{ opacity: 0 }, { opacity: 1 }], FADE);
    }
    if (!(await stands) || mine !== turn) return;
    // Not before: the browser draws a new title as well, on the thread that draws the page.
    tell(known);
    // The site was deployed since: this page's script does not know the new one.
    if (known.scripts !== scripts(document)) return location.replace(path);
    if (id) {
      reveal(next);
      start(next);
      next.root.querySelector<HTMLElement>('h1')?.focus({ preventScroll: true });
    } else {
      wall = { ...next, y: scrollY };
      schedule();
      tileIn(next, from)?.closest('a')?.focus({ preventScroll: true });
    }
  } catch {
    // It did not come: the browser says why, and tries again.
    if (mine === turn) location.replace(path);
  }
}

function reveal({ root }: View) {
  for (const below of belowIn({ root })) below.hidden = false;
  root.style.minHeight = '';
  root.querySelector('h1')?.setAttribute('tabindex', '-1');
}

/** Starts the page that was loaded, and takes over the links between the wall and the effects. */
export function initPages() {
  main = document.getElementById('main')!;
  const root = viewIn(document);
  if (!root) return;
  now = { path: pathOf(location.href), root };
  // As it came, before its scripts change it.
  pages.set(now.path, read(document));
  know(root);
  start(now);

  history.scrollRestoration = 'manual';
  key = keyOf();
  if (key) scrollTo(0, placed(key));
  else history.replaceState({ ...history.state, effects: (key = Math.random().toString(36).slice(2)) }, '');
  addEventListener('pagehide', () => void (leaving || place(key)));
  if (effectAt(now.path) && !saveData()) {
    // So that the way back to the wall is as short as the one from it.
    const back = root.querySelector<HTMLAnchorElement>('.effect__bar a')!;
    (globalThis.requestIdleCallback ?? setTimeout)(() => Promise.resolve(pageAt(pathOf(back.href))).catch(() => {}));
  }

  for (const event of ['pointermove', 'pointerdown', 'wheel', 'touchmove', 'scroll', 'keydown']) addEventListener(event, () => (touched = performance.now()), { passive: true, capture: true });
  const loaded = new Promise((done) => (document.readyState === 'complete' ? done(0) : addEventListener('load', done)));
  // No longer than that: one who scrolls all the time sees the loops as well.
  loopsAfter(loaded.then(() => atMost(rehearse().catch(() => {}), 3500)));

  // It has the size of the stage it came to.
  addEventListener('resize', () => lingers?.end(true));

  let tile = false;
  document.addEventListener('click', (event) => {
    const link = (event.target as Element).closest?.<HTMLAnchorElement>('.effects a[href], .effect a[href]');
    // The second press of a double click lands on what has come in between.
    if (event.detail > 1 && tile && move) return event.preventDefault();
    if (!link || event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    if (link.target || link.origin !== location.origin || link.hash) return;
    const path = pathOf(link.href);
    if (effectAt(path) === null) return;
    event.preventDefault();
    tile = link.matches('.effect-tile');
    // One that is on its way out is not pressed any more.
    // Nor is one whose page is on its way already: Back would find it twice.
    if (path !== pathOf(location.href) && now.root.contains(link)) void go(path, false);
  });
  addEventListener('popstate', () => {
    const path = pathOf(location.href);
    if (path === now.path) {
      // Back while the wall was on its way: it is not wanted any more.
      if (leaving) {
        turn++;
        leaving.forEach((animation) => animation.cancel());
        leaving = undefined;
        key = keyOf();
      }
      return;
    }
    if (effectAt(path) === null) location.reload();
    else void go(path, true);
  });
}
