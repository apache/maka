// App Stories' screenshots as lossless WebP. The catalog holds PNGs, which
// are about twice the size for the same pixels, and GitHub Pages limits the
// size of the deployment. A converted file is kept under the PNG's digest, so
// the builds of one deployment (`scripts/versions.js`) encode it once.
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, readFile, readdir, rename, rm, stat, writeFile } from 'node:fs/promises';
import { availableParallelism } from 'node:os';
import { join } from 'node:path';

/** The most pixels a WebP image has on one side. */
const MAX_SIDE = 16383;

/**
 * Whether WebP shows this PNG exactly as it is: 8 bits per channel, not
 * animated, not too large, and with colors that are sRGB or described by an
 * ICC profile (WebP carries no `cICP` or `gAMA`).
 */
export function fitsWebp(png: Buffer): boolean {
  if (png.length < 33 || png.toString('latin1', 12, 16) !== 'IHDR') return false;
  if (png.readUInt32BE(16) > MAX_SIDE || png.readUInt32BE(20) > MAX_SIDE || png[24] > 8) return false;
  const chunks = new Set<string>();
  for (let at = 8; at + 8 <= png.length; at += 12 + png.readUInt32BE(at)) chunks.add(png.toString('latin1', at + 4, at + 8));
  if (chunks.has('acTL')) return false;
  return chunks.has('iCCP') || !(chunks.has('cICP') || (chunks.has('gAMA') && !chunks.has('sRGB')));
}

/**
 * Converts PNG files into `cache` and returns the WebP of each, without those
 * that stay PNG (`fitsWebp`, no smaller as WebP, or a file that can't be
 * decoded, which only its own page should suffer from). Files in the cache that
 * no PNG uses any more are removed.
 */
export async function convertToWebp(files: string[], cache: string): Promise<Map<string, string>> {
  await mkdir(cache, { recursive: true });
  const converted = new Map<string, string>();
  const used = new Set<string>();
  const queue = [...files];
  const worker = async () => {
    for (let file = queue.pop(); file; file = queue.pop()) {
      const png = await readFile(file);
      if (!fitsWebp(png)) continue;
      const name = `${createHash('sha256').update(png).digest('hex')}.webp`;
      const path = join(cache, name);
      used.add(name);
      let size = await stat(path).then((found) => found.size, () => -1);
      if (size < 0) {
        // The PNG's ICC profile goes into the WebP. An empty file records
        // that the PNG is the smaller one.
        const webp = await new Bun.Image(png).webp({ lossless: true }).bytes().catch((error) => {
          console.warn(`[showcases] ${file} stays a PNG: ${error.message}`);
        });
        if (!webp) continue;
        size = webp.length < png.length ? webp.length : 0;
        // Renamed into place, so an interrupted build leaves no partial file.
        const partial = `${path}.${randomUUID()}`;
        await writeFile(partial, size ? webp : '');
        await rename(partial, path);
      }
      if (size > 0) converted.set(file, path);
    }
  };
  await Promise.all(Array.from({ length: availableParallelism() }, worker));
  for (const name of await readdir(cache)) if (!used.has(name)) await rm(join(cache, name), { force: true });
  return converted;
}
