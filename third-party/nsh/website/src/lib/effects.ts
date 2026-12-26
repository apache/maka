// The Effects pages' data: the catalog of `longbridge/nsh-effects`, checked out
// next to this repository (`../nsh-effects`) or at `EFFECTS_DIR`. Each effect is
// a folder with its source, what its page says and its media; `order.json` is
// the wall's order and that of "Previous" and "Next". The catalog checks its own
// rules, and `cargo xtask web` builds its sources for the player as `fx-<id>`.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { effectsRoot } from './demo.js';
import { BASE, url } from './site';
import { currentVersion, isLatestVersion } from './versions';

/** How a page shows the running demo: filling the stage, or in a phone's frame. */
export type StageKind = 'wide' | 'phone';

/** One work an effect goes back to. */
export interface Source {
  title: string;
  creator: string;
  url: string;
}

/**
 * Whose work an effect goes back to: `inspired` when its idea comes from one,
 * `own` when it follows no one's. `also` are further works, credited the same way.
 */
export type Credit = ({ kind: 'inspired'; also?: Source[] } & Source) | { kind: 'own' };

/** The credit's words, before its sources if it has any. */
export const CREDITED = { inspired: 'Inspired by', own: 'Our own idea.' };

export const sourcesOf = (credit: Credit): Source[] => (credit.kind === 'own' ? [] : [credit, ...(credit.also ?? [])]);

/** A photograph an effect shows. */
export interface Photo {
  photographer: string;
  /** Where the photographer published it. */
  page: string;
  licence: string;
  /** The published set it is one of, which is then named in its place. */
  set?: { name: string; page: string };
}

export type Platform = 'iOS' | 'Android' | 'macOS' | 'Windows' | 'Linux' | 'Web';

/** The shapes of a stage an effect can have a picture of its opening for. */
export type Shape = 'wide' | 'tall' | 'square' | 'short' | 'flat';

/** The addresses `opensWith` gives, and the stills by the stage's shape. */
export interface Opens {
  stage: StageKind;
  files: string[];
  stills: Partial<Record<Shape, string>>;
  squareTo?: number;
}

export interface Effect {
  /** The page's address: `/effects/<id>`. */
  id: string;
  name: string;
  /** The name the player runs it under. */
  demo: string;
  /** `phone` for an effect in the style of a phone app, `wide` for one of a website or desktop app. */
  stage: StageKind;
  /** Up to how many times as wide as high a stage shows its square opening, when that is more than 1.2. */
  squareTo?: number;
  /** What it does, in one line. */
  description: string;
  /** Where it is useful, in one line. */
  goodFor: string;
  /** How it is made: `Drag`, `Shader`, … */
  techniques: string[];
  /** Shown under the name; the demo's first lines say the same. */
  credit: Credit;
  /** Platforms the effect has been run and looked at on. */
  platforms: Platform[];
  /** The first version it runs on, when it needs a newer one than its neighbors. */
  since?: string;
  /** Its files the site serves (`mediaHref`); a tile without them shows the name alone. */
  media: { poster?: string; loop?: string; stage?: string } & Partial<Record<Exclude<Shape, 'wide'>, string>>;
  /** Whose photographs its source shows. */
  photos: Photo[];
  /** It draws with shaders, which the web player does with WebGL 2. */
  shaders: boolean;
}

const json = (...path: string[]) => JSON.parse(readFileSync(join(...path), 'utf8'));

/** The photographs whose addresses `source` holds, a thumbnail's being its picture's. */
function photosIn(source: string, photos: Record<string, { of: Photo[] }>): Photo[] {
  const names = [...source.matchAll(/\/effects\/photos\/([\w-]+)\.webp/g)].map(([, name]) => name.replace(/-small$/, ''));
  const all = names.flatMap((name) => photos[name]?.of ?? []);
  return [...new Map(all.map((photo) => [photo.page, photo])).values()];
}

const text = (value: unknown) => typeof value === 'string' && value !== '';
/** Leads out of the site, and to nothing that runs. */
const link = (value: unknown) => typeof value === 'string' && /^https:\/\/[^\s/]/.test(value);
const texts = (value: unknown) => Array.isArray(value) && value.length > 0 && value.every(text);
/** What the pages read of an `effect.json`: without one of these they could not be built. */
const NEEDED: Record<string, (value: any) => boolean> = {
  name: text,
  description: text,
  goodFor: text,
  techniques: texts,
  platforms: texts,
  stage: (value) => value === 'wide' || value === 'phone',
  squareTo: (value) => value === undefined || (typeof value === 'number' && value > 1.2 && value <= 2),
  since: (value) => value === undefined || (typeof value === 'string' && /^\d+\.\d+\.\d+$/.test(value)),
  credit: (value) => value?.kind === 'own' || (value?.kind === 'inspired' && [value, ...(value.also ?? [])].every((source) => text(source?.title) && text(source.creator) && link(source.url))),
};

/** Folders under `/effects/` that are no effect's: the player and the photographs. */
const TAKEN = ['play', 'photos'];

/**
 * Reads the catalog at `root` in its order. An effect that cannot be read, or whose `effect.json` lacks what its page
 * needs, is named in the log and left out; without a readable order or list of photographs there are none. The catalog
 * is a repository of its own: nothing in it stops the site's build.
 */
export function loadEffects(root: string): Effect[] {
  let photos: Record<string, { of: Photo[] }>;
  let order: string[];
  try {
    photos = json(root, 'photos/photos.json');
    const ids: unknown = json(root, 'order.json');
    if (!photos || typeof photos !== 'object') throw new Error('photos.json is not an object');
    if (!Array.isArray(ids)) throw new Error('order.json is not a list');
    order = [...new Set(ids)].filter((id) => typeof id === 'string' && /^[a-z0-9-]+$/.test(id));
  } catch (error) {
    console.warn(`[effects] no Effects pages: the catalog at ${root} cannot be read: ${(error as Error).message}`);
    return [];
  }
  return order.flatMap((id) => {
    if (TAKEN.includes(id)) {
      console.warn(`[effects] left out ${id}: the site keeps other files at that address`);
      return [];
    }
    const dir = join(root, 'effects', id);
    const file = (name: string) => (existsSync(join(dir, name)) ? `effects/${id}/${name}` : undefined);
    try {
      const source = readFileSync(join(dir, 'App.tsx'), 'utf8');
      const media = { poster: file('still.webp'), loop: file('loop.mp4'), stage: file('stage.webp'), tall: file('stage-tall.webp'), square: file('stage-square.webp'), short: file('stage-short.webp'), flat: file('stage-flat.webp') };
      const about = json(dir, 'effect.json');
      const wrong = Object.keys(NEEDED).filter((field) => !NEEDED[field](about[field]));
      if (wrong.length > 0) throw new Error(`effect.json has no valid ${wrong.join(', ')}`);
      const shown = photosIn(source, photos);
      if (!shown.every((photo) => link(photo?.page) && (photo.set === undefined || (text(photo.set?.name) && link(photo.set.page))))) throw new Error('photos.json has no valid page for one of its photographs');
      return [{ ...about, id, demo: `fx-${id}`, media, photos: shown, shaders: /\bShader/.test(source) }];
    } catch (error) {
      console.warn(`[effects] left out ${id}: ${(error as Error).message}`);
      return [];
    }
  });
}

const read = () => {
  const root = effectsRoot();
  if (existsSync(join(root, 'order.json'))) return loadEffects(root);
  return [];
};
let catalog: Effect[] | undefined;

/**
 * Every effect of the catalog; none without a checkout. `astro dev` reads them
 * anew, so an edit shows on reload.
 */
export const allEffects = (): Effect[] => (import.meta.env?.DEV ? read() : (catalog ??= read()));

/** The folder the player of the Effects pages is taken from: main's, whichever version the pages are of (`scripts/versions.js`). */
const playerDir = () => process.env.EFFECTS_PLAYER_DIR ?? join(process.cwd(), 'public/play');
export const hasEffectsPlayer = () => existsSync(join(playerDir(), 'index.html'));

/** The effects their player has: one that did not build is not there. */
export function builtEffects(play = playerDir(), all = allEffects()): Effect[] {
  if (currentVersion !== 'main' && !isLatestVersion) return [];
  // `astro dev` builds a demo when it is asked for.
  const player = !import.meta.env?.DEV && existsSync(join(play, 'index.html'));
  return all.filter(({ demo }) => !player || existsSync(join(play, 'demos', `${demo}.js`)));
}

/** An effect's source; null for one the catalog does not have. */
export function effectSource(id: string): string | null {
  const file = join(effectsRoot(), 'effects', id, 'App.tsx');
  return existsSync(file) ? readFileSync(file, 'utf8').trimEnd() : null;
}

/**
 * The files the site serves below `/effects/`: each effect's media and the
 * photographs. Every effect's, also one the root's version is too old for:
 * main's pages read them there.
 */
export function mediaFiles(): { id: string; file: string; path: string }[] {
  const root = effectsRoot();
  const files = allEffects().flatMap(({ id, media }) => Object.values(media).filter(Boolean).map((path) => ({ id, file: path!.split('/').pop()!, path: join(root, path!) })));
  const photos = join(root, 'photos');
  if (files.length === 0 || !existsSync(photos)) return files;
  return [...files, ...readdirSync(photos).filter((file) => file.endsWith('.webp')).map((file) => ({ id: 'photos', file, path: join(photos, file) }))];
}

/** A media file's address. The site holds the files once, at its root, whatever the version's base. */
export const mediaHref = (path: string) => `/${path}`;

/**
 * Where the player of the Effects pages is: its lasting address, not the build's
 * (`scripts/effects.js`), which the page asks for when it is open (`inBuild`).
 * The site has it once, at its root when that has the pages.
 */
export const PLAYER = import.meta.env?.DEV ? `${BASE}play/` : `${import.meta.env?.PUBLIC_SITE_ROOT_EFFECTS ? '/' : BASE}effects/play/`;

/** The address of the player with the demo of `effect` as its page shows it, dark as the effects are. */
export const stagedPlayer = (effect: Effect) => `${PLAYER}index.html?${effect.stage === 'phone' ? 'idiom=phone&' : ''}theme=dark#${effect.demo}`;

/** The stills that cover the demo of `effect`, by the shape of the stage: its own openings, or the tile's picture for all. */
export function openings({ stage, media }: Effect): Partial<Record<Shape, string>> {
  const { poster, tall, square, short, flat } = media;
  const wide = media.stage ?? poster;
  const all = media.stage && tall && stage !== 'phone' ? { wide, tall, square, short, flat } : { wide };
  return Object.fromEntries(Object.entries(all).flatMap(([shape, path]) => (path ? [[shape, mediaHref(path)]] : [])));
}

/** What the page of `effect` opens with, for the page before it: its stage, and what to load as the reader reaches for its tile. */
export const opensWith = (effect: Effect): Opens => {
  return {
    stage: effect.stage,
    files: [stagedPlayer(effect).split('#')[0], `${PLAYER}demos/${effect.demo}.js`],
    stills: openings(effect),
    squareTo: effect.squareTo,
  };
};

/** The player's runtime, the same for every effect. */
export const RUNTIME = [`${PLAYER}nsh.js`, `${PLAYER}nsh.wasm`];

/** The published sets some of the pictures are from, each once. */
export const pictureSets = (photos: Photo[]) =>
  [...new Map(photos.flatMap(({ set, photographer, licence }) => (set ? [[set.page, { ...set, by: photographer, licence }] as const] : []))).values()];

/** Photographs by who took them, without the pictures of a set. */
export function photographers(photos: Photo[]): { name: string; pages: string[] }[] {
  const by = new Map<string, string[]>();
  for (const { photographer, page, set } of photos) if (!set) by.set(photographer, [...(by.get(photographer) ?? []), page]);
  return [...by].map(([name, pages]) => ({ name, pages }));
}

/** Up to `count` other effects: those that follow on the wall, from its start again after the last. */
export function moreEffects(effect: Effect, all: Effect[], count = 3): Effect[] {
  const at = all.findIndex((other) => other.id === effect.id);
  return [...all.slice(at + 1), ...all.slice(0, at)].slice(0, count);
}
