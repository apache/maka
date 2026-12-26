import { afterEach, beforeEach, expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { writeEffectsPlayer } from '../scripts/effects.js';

let root: string;
const at = (...path: string[]) => join(root, ...path);
const put = (file: string, text = file) => {
  mkdirSync(join(at(file), '..'), { recursive: true });
  writeFileSync(at(file), text);
};
const under = (dir: string) => (readdirSync(dir, { recursive: true }) as string[]).filter((file) => /\.\w+$/.test(file)).sort();
const PARTS = ['browser/bootstrap.js', 'browser/runtime.js', 'demos/fx-one.js', 'index.html', 'nsh-playground.wasm', 'nsh-syntaxes.bin', 'nsh.js', 'nsh.wasm'];

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), 'effects-player-'));
  for (const file of [...PARTS, 'demos/counter.js', 'gallery/index.html']) put(`play/${file}`);
  for (const file of ['demos/counter.js', 'demos/fx-one.js']) put(`out/play/${file}`);
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

test("the effects' player is one folder with all it loads, named after what is in it", () => {
  const build = writeEffectsPlayer(at('play'), at('out'))!;
  expect(build).toMatch(/^[0-9a-f]{12}$/);
  expect(under(at('out/effects/play', build))).toEqual(PARTS);
  // The site's other player does not have the effects as well.
  expect(readdirSync(at('out/play/demos'))).toEqual(['counter.js']);
  // Any file that changes moves all of them: a file kept from the last deployment is never asked for beside one of this.
  const seen = new Set([build]);
  for (const file of PARTS) {
    put(`play/${file}`, 'changed');
    seen.add(writeEffectsPlayer(at('play'), at('out'))!);
    expect(readdirSync(at('out/effects/play')).length).toBe(3);
  }
  expect(seen.size).toBe(PARTS.length + 1);
});

test("the player's lasting address names no build, and asks for it past every cache", () => {
  const build = writeEffectsPlayer(at('play'), at('out'))!;
  const door = readFileSync(at('out/effects/play/index.html'), 'utf8');
  expect(door).not.toContain(build);
  expect(door).toContain('fetch("build.txt", { cache: "no-store" })');
  expect(readFileSync(at('out/effects/play/build.txt'), 'utf8').trim()).toBe(build);
});

test('without a player or without effects there is nothing to put there', () => {
  rmSync(at('play/demos/fx-one.js'));
  expect(writeEffectsPlayer(at('play'), at('out'))).toBeNull();
  expect(writeEffectsPlayer(at('gone'), at('out'))).toBeNull();
  expect(existsSync(at('out/effects'))).toBe(false);
});

// The built site: this checkout's alone, or with every version.
const website = join(import.meta.dir, '..');
const dist = join(website, process.env.SITE_TEST_DIST ?? 'dist');
const play = join(website, 'public/play');
const pages = ['', 'versions/main/'].filter((base) => existsSync(join(dist, base, 'effects.md')));

test.skipIf(pages.length === 0 || !existsSync(join(play, 'index.html')))("the built Effects pages run on this checkout's player, at the root and at main's", () => {
  const named = new Set<string>();
  for (const base of pages) {
    const ids = [...readFileSync(join(dist, base, 'effects/index.html'), 'utf8').matchAll(/data-effect="([a-z0-9-]+)"/g)].map((match) => match[1]);
    expect(ids.length).toBeGreaterThan(0);
    for (const id of ids) named.add(`demos/fx-${id}.js`);
    const wall = ['effects/index.html', ...(base ? [] : ['zh-CN/effects/index.html'])];
    for (const page of [...wall, ...ids.flatMap((id) => [`effects/${id}/index.html`, `effects/${id}.md`])]) {
      // Quotes are entities in an attribute. The source of an effect is not looked at.
      const text = readFileSync(join(dist, base, page), 'utf8').replaceAll('&quot;', '"').split(/data-code|## Source/)[0];
      const players = [...text.matchAll(/(?<=["\s])(?:https:\/\/nsh\.dev)?(\/[^\s"]*\bplay\/)/g)].map((match) => match[1]);
      expect([page, [...new Set(players)]]).toEqual([page, ['/effects/play/']]);
    }
    expect(readFileSync(join(dist, base, 'playground/index.html'), 'utf8')).toContain('data-effects-player="/effects/play/index.html?');
    expect(readdirSync(join(dist, base, 'play/demos')).filter((file) => file.startsWith('fx-'))).toEqual([]);
  }
  const folder = join(dist, 'effects/play');
  const build = readFileSync(join(folder, 'build.txt'), 'utf8').trim();
  // Byte for byte what `cargo xtask web` made here, not a release's.
  const files = under(join(folder, build));
  expect(files).toContain('browser/runtime.js');
  for (const demo of named) expect(files).toContain(demo);
  for (const file of files) expect([file, readFileSync(join(folder, build, file)).equals(readFileSync(join(play, file)))]).toEqual([file, true]);
});
