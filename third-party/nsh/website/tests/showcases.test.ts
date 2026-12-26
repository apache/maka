import { describe, expect, spyOn, test } from 'bun:test';
import { mkdtemp, mkdir, readFile, readdir, rm, symlink, utimes, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { paginateAll, paginateFeatured, selectShowcases, type BrowsedApp } from '../src/lib/showcase-browser';
import { fitsWebp } from '../src/lib/showcase-webp';
import { getShowcaseReadme, loadShowcases, readShowcaseMedia, servedName, useWebp } from '../src/lib/showcases';

// App Stories: reading the catalog of `nsh-showcases`, and browsing it.

const PNG = Buffer.from('89504e470d0a1a0a', 'hex');

async function catalog(apps: Record<string, object>, featured: string[], extra?: (root: string) => Promise<void>) {
  const root = await mkdtemp(join(tmpdir(), 'nsh-showcases-'));
  for (const [id, manifest] of Object.entries(apps)) {
    const dir = join(root, 'apps', id);
    await mkdir(dir, { recursive: true });
    await writeFile(join(dir, 'manifest.json'), JSON.stringify({ id, name: id, author: 'A', description: 'D', category: 'utility', platforms: ['macOS'], source: `https://github.com/a/${id}`, previews: ['preview0.png'], ...manifest }));
    await writeFile(join(dir, 'preview0.png'), PNG);
  }
  await writeFile(join(root, 'featured.json'), JSON.stringify(featured));
  await extra?.(root);
  return root;
}

describe('loadShowcases', () => {
  test('orders Featured apps first, then by ID, and lists media and READMEs', async () => {
    const root = await catalog({ alpha: {}, beta: {}, gamma: { website: 'https://gamma.dev', source: null } }, ['gamma'], async (root) => {
      await writeFile(join(root, 'apps', 'beta', 'README.md'), '# Beta');
      await writeFile(join(root, 'apps', 'beta', 'demo.mp4'), '');
    });
    try {
      const apps = await loadShowcases(root);
      expect(apps.map((app) => app.id)).toEqual(['gamma', 'alpha', 'beta']);
      expect(apps[0].featured).toBe(true);
      expect(apps[0].source).toBeNull();
      expect(apps[2].hasReadme).toBe(true);
      expect(apps[2].media).toEqual(['demo.mp4', 'preview0.png']);
    } finally {
      await rm(root, { recursive: true });
    }
  });

  test('rejects a Featured ID that is not in the catalog', async () => {
    const root = await catalog({ alpha: {} }, ['missing']);
    try {
      await expect(loadShowcases(root)).rejects.toThrow('featured.json');
    } finally {
      await rm(root, { recursive: true });
    }
  });

  test('rejects missing screenshots and media outside the app folder', async () => {
    const missing = await catalog({ alpha: { previews: ['preview1.png'] } }, []);
    const outside = await catalog({ alpha: {} }, [], async (root) => {
      await writeFile(join(root, 'secret.png'), PNG);
      await symlink(join(root, 'secret.png'), join(root, 'apps', 'alpha', 'leak.png'));
    });
    try {
      await expect(loadShowcases(missing)).rejects.toThrow('missing preview1.png');
      await expect(loadShowcases(outside)).rejects.toThrow('inside the app folder');
    } finally {
      await rm(missing, { recursive: true });
      await rm(outside, { recursive: true });
    }
  });
});

describe('screenshots as WebP', () => {
  /** A PNG of `size`×`size` with chunks added after its header (their CRC is not read). */
  async function png(size: number, ...chunks: [string, Buffer?][]) {
    const plain = Buffer.from(await new Bun.Image(Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64')).resize(size, size).png().bytes());
    const added = chunks.map(([type, data = Buffer.alloc(0)]) => {
      const chunk = Buffer.alloc(12 + data.length);
      chunk.writeUInt32BE(data.length, 0);
      chunk.write(type, 4, 'latin1');
      data.copy(chunk, 8);
      return chunk;
    });
    return Buffer.concat([plain.subarray(0, 33), ...added, plain.subarray(33)]);
  }

  test('keeps the PNGs WebP cannot show exactly', async () => {
    expect(fitsWebp(await png(4))).toBe(true);
    expect(fitsWebp(await png(4, ['gAMA'], ['sRGB']))).toBe(true);
    expect(fitsWebp(await png(4, ['cICP'], ['iCCP']))).toBe(true);
    expect(fitsWebp(await png(4, ['cICP']))).toBe(false);
    expect(fitsWebp(await png(4, ['gAMA']))).toBe(false);
    expect(fitsWebp(await png(4, ['cICP'], ['sRGB']))).toBe(false);
    expect(fitsWebp(await png(4, ['acTL']))).toBe(false);
    const wide = await png(4);
    wide.writeUInt32BE(16384, 16);
    expect(fitsWebp(wide)).toBe(false);
    const deep = await png(4);
    deep[24] = 16;
    expect(fitsWebp(deep)).toBe(false);
    expect(fitsWebp(PNG)).toBe(false);
  });

  test('keeps a PNG that cannot be decoded, and names it', async () => {
    const root = await catalog({ alpha: {} }, []);
    const warn = spyOn(console, 'warn').mockImplementation(() => {});
    try {
      const file = join(root, 'apps', 'alpha', 'preview0.png');
      await writeFile(file, (await png(64)).subarray(0, 60));
      const [app] = await loadShowcases(root);
      await useWebp(root, [app], join(root, 'cache'));
      expect(servedName(app, 'preview0.png')).toBe('preview0.png');
      expect(warn.mock.calls.flat().join()).toContain(file);
    } finally {
      warn.mockRestore();
      await rm(root, { recursive: true });
    }
  });

  test('serves a smaller WebP in place of the PNG, on the README too, and keeps it cached', async () => {
    // Padding makes the PNG the larger file; `cICP` alone keeps the other one.
    const large = await png(64, ['tEXt', Buffer.alloc(4096)]);
    const root = await catalog({ alpha: { previews: ['preview0.png', 'preview1.png'] } }, [], async (root) => {
      const dir = join(root, 'apps', 'alpha');
      await writeFile(join(dir, 'preview0.png'), large);
      await writeFile(join(dir, 'preview1.png'), await png(4, ['cICP']));
      await writeFile(join(dir, 'demo.mp4'), 'video');
      await writeFile(join(dir, 'README.md'), '');
      await mkdir(join(root, 'scripts'));
      await writeFile(join(root, 'scripts', 'readme.ts'), 'export const renderReadme = (_: string, __: object, base: string) => `<img src="${base}/preview0.png"><img src="${base}/preview1.png"><video poster="${base}/preview0.png" src="${base}/demo.mp4">`;');
    });
    const cache = join(root, 'cache');
    const before = process.env.SHOWCASES_DIR;
    process.env.SHOWCASES_DIR = root;
    try {
      const [app] = await loadShowcases(root);
      expect(servedName(app, 'preview0.png')).toBe('preview0.png');
      await mkdir(cache);
      await writeFile(join(cache, 'stale.webp'), '');
      await useWebp(root, [app], cache);
      expect(app.media.map((name) => servedName(app, name))).toEqual(['demo.mp4', 'preview0.webp', 'preview1.png']);
      const webp = await readShowcaseMedia(app, 'preview0.png');
      expect(webp.toString('latin1', 8, 16)).toBe('WEBPVP8L');
      expect(webp.length).toBeLessThan(large.length);
      expect(await getShowcaseReadme(app, '/apps/alpha')).toBe('<img src="/apps/alpha/preview0.webp"><img src="/apps/alpha/preview1.png"><video poster="/apps/alpha/preview0.webp" src="/apps/alpha/demo.mp4">');

      const files = await readdir(cache);
      expect(files).toHaveLength(1);
      const cached = join(cache, files[0]);
      await utimes(cached, 1000, 1000);
      const [again] = await loadShowcases(root);
      await useWebp(root, [again], cache);
      expect((await stat(cached)).mtimeMs).toBe(1_000_000);
      expect(await readShowcaseMedia(again, 'preview0.png')).toEqual(webp);

      // An empty file in the cache: the PNG was the smaller one.
      await writeFile(cached, '');
      const [smaller] = await loadShowcases(root);
      await useWebp(root, [smaller], cache);
      expect(servedName(smaller, 'preview0.png')).toBe('preview0.png');
      expect(await readShowcaseMedia(smaller, 'preview0.png')).toEqual(await readFile(join(root, 'apps', 'alpha', 'preview0.png')));
    } finally {
      if (before === undefined) delete process.env.SHOWCASES_DIR;
      else process.env.SHOWCASES_DIR = before;
      await rm(root, { recursive: true });
    }
  });
});

const app = (id: string, more: Partial<BrowsedApp> = {}): BrowsedApp => ({
  id, name: id, description: `${id} app`, category: 'utility', platforms: ['macOS'], featured: false, stars: null, publishedAt: null, ...more,
});

describe('selectShowcases', () => {
  const apps = [
    app('omasend', { featured: true, stars: 42, publishedAt: '2026-10-01T00:00:00Z', platforms: ['iOS', 'Android'] }),
    app('mado', { featured: true, category: 'work', publishedAt: '2026-10-20T00:00:00Z' }),
    app('sysmon', { stars: 14, publishedAt: '2026-09-01T00:00:00Z' }),
    app('disktree', { stars: 15, publishedAt: '2026-08-01T00:00:00Z' }),
  ];

  test('keeps the editorial Featured order and sorts the rest', () => {
    const newest = selectShowcases(apps);
    expect(newest.featured.map((a) => a.id)).toEqual(['omasend', 'mado']);
    expect(newest.all.map((a) => a.id)).toEqual(['mado', 'omasend', 'sysmon', 'disktree']);
    expect(selectShowcases(apps, { sort: 'stars' }).all.map((a) => a.id)).toEqual(['omasend', 'disktree', 'sysmon', 'mado']);
  });

  test('matches every search term and the category', () => {
    expect(selectShowcases(apps, { query: 'android OMA' }).all.map((a) => a.id)).toEqual(['omasend']);
    expect(selectShowcases(apps, { category: 'work' }).all.map((a) => a.id)).toEqual(['mado']);
    expect(selectShowcases(apps, { query: 'nothing' }).all).toEqual([]);
  });

  test('matches searches regardless of the browser language', () => {
    const toLocaleLowerCase = String.prototype.toLocaleLowerCase;
    String.prototype.toLocaleLowerCase = function (this: string) {
      return toLocaleLowerCase.call(this, 'tr');
    };
    try {
      const catalogApps = [
        app('kit', { name: 'UI Kit' }),
        app('mobile', { platforms: ['iOS'] }),
      ];
      expect(selectShowcases(catalogApps, { query: 'ui' }).all.map((a) => a.id)).toEqual(['kit']);
      expect(selectShowcases(catalogApps, { query: 'IOS' }).all.map((a) => a.id)).toEqual(['mobile']);
    } finally {
      String.prototype.toLocaleLowerCase = toLocaleLowerCase;
    }
  });

  test('pages six Featured apps and nine of all, clamping the page', () => {
    const many = Array.from({ length: 20 }, (_, i) => app(`a${i}`, { featured: i < 8 }));
    expect(paginateFeatured(many, 2)).toMatchObject({ page: 2, totalPages: 2, total: 8 });
    expect(paginateFeatured(many, 2).apps).toHaveLength(2);
    expect(paginateAll(many, 9)).toMatchObject({ page: 3, totalPages: 3, total: 20 });
    expect(paginateAll(many, 0).apps.map((a) => a.id)[0]).toBe('a0');
  });
});

describe('loadDirectory', () => {
  test('reads directory entries, most stars first, and tolerates a missing folder', async () => {
    const { loadDirectory } = await import('../src/lib/directory');
    const root = await mkdtemp(join(tmpdir(), 'nsh-directory-'));
    try {
      expect(await loadDirectory(root)).toEqual([]);
      for (const [id, stars] of [['forms', 3], ['auth', 9], ['icons', null]] as const) {
        await mkdir(join(root, 'directory', id), { recursive: true });
        await writeFile(join(root, 'directory', id, 'manifest.json'), JSON.stringify({ id, name: id, author: 'A', description: 'D', category: 'library', source: `https://github.com/a/${id}`, publishedAt: '2026-11-09T00:00:00Z', stars }));
      }
      await writeFile(join(root, 'directory', 'README.md'), '# Directory');
      const entries = await loadDirectory(root);
      expect(entries.map((e) => e.id)).toEqual(['auth', 'forms', 'icons']);
      expect(entries[2].stars).toBeNull();
      expect(entries[0].platforms).toEqual([]);
      await writeFile(join(root, 'directory-featured.json'), JSON.stringify(['icons', 'forms']));
      expect((await loadDirectory(root)).map((e) => e.id)).toEqual(['icons', 'forms', 'auth']);
    } finally {
      await rm(root, { recursive: true });
    }
  });
});
