// Builds the site with every version of the documentation, as GPUI Kit's
// does: the latest release at /, `main` (this checkout) at /versions/main and
// each earlier release at /versions/<tag>, all into website/dist. A patch that
// a newer one of its minor replaced is not built: its pages redirect to that
// one's (`superseded.js`), so its links keep working. The version menu lists
// main and each minor from v0.5 (`LISTED`).
//
// Every version is built with this checkout's site (layouts, components,
// styles, the version menu); only what a release documents comes from its
// tag: the pages (`docs`, `elements`, `modules`, `zh-CN`) and the demos, which
// run on that release's own WebAssembly runtime (its `cargo xtask web`, in a
// worktree of the tag), so a page and its live demo always match.
//
// A release's built pages are kept in `.versions/` (CI caches it) under the
// tag and a digest of this checkout's site, and its player under the tag
// alone: a release is built once, and again only when the site changes. The
// latest's is also kept under the catalog's commit and a digest of the release
// notes, since only it has App Stories and the notes, which change apart from
// releases. The Effects pages are the latest's and main's, and both run on main's
// player with the effects built for it, which the site has once (`effects.js`).
//
//   bun scripts/play.js && bun scripts/versions.js     (`bun run build:versions`)
//
// `NSH_SITE_VERSIONS=main,v0.3.0` limits the releases built (all listed still).
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { fetchAllReleases, releasesDigest } from '../src/lib/releases.js';
import { writeEffectsPlayer } from './effects.js';
import { builtFiles, pagesOf, supersededBy, writeRedirects } from './superseded.js';

const website = fileURLToPath(new URL('..', import.meta.url));
const root = resolve(website, '..');
const dist = join(website, 'dist');
const cache = process.env.NSH_SITE_VERSION_CACHE ?? join(website, '.versions');
const showcases = process.env.SHOWCASES_DIR ?? resolve(root, '..', 'nsh-showcases');
const effects = process.env.EFFECTS_DIR ?? resolve(root, '..', 'nsh-effects');

/** What a release takes from its tag; everything else is this checkout's. */
const CONTENT = ['docs', 'elements', 'modules', 'zh-CN', 'demos'];
/**
 * App Stories and the release notes are the latest's alone: both change apart
 * from a version's content, so other versions link to the root's.
 */
const LATEST_ONLY = ['apps', 'zh-CN/apps', 'releases', 'zh-CN/releases'];
/** The first release whose site this one can build. */
const FIRST = [0, 2, 0];
/** The first minor release the version menu lists. */
const LISTED = [0, 5];

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { stdio: 'inherit', ...options });
  if (result.status !== 0) {
    console.error(`[versions] failed: ${command} ${args.join(' ')}`);
    process.exit(1);
  }
}

function git(...args) {
  return spawnSync('git', ['-C', root, ...args], { encoding: 'utf8' }).stdout.trim();
}

// Stable releases from FIRST on, newest first.
spawnSync('git', ['-C', root, 'fetch', '--quiet', '--tags', 'origin'], { stdio: 'inherit' });
const tags = git('tag', '--list', 'v*', '--sort=-version:refname')
  .split('\n')
  .filter((tag) => {
    const match = /^v(\d+)\.(\d+)\.(\d+)$/.exec(tag);
    if (!match) return false;
    const version = match.slice(1).map(Number);
    for (let i = 0; i < 3; i++) if (version[i] !== FIRST[i]) return version[i] > FIRST[i];
    return true;
  });
// The newest patch of each minor is built; the ones it replaced redirect to it.
const superseded = supersededBy(tags);
const releases = tags.filter((tag) => !superseded.has(tag));
const latest = releases[0] ?? 'main';
const listed = releases.filter((tag) => {
  const [major, minor] = tag.slice(1).split('.').map(Number);
  return major > LISTED[0] || (major === LISTED[0] && minor >= LISTED[1]);
});
const versions = ['main', ...listed].map((id) => ({ id, label: id }));
// A replaced patch stands for the one it redirects to.
const only = process.env.NSH_SITE_VERSIONS?.split(',').filter(Boolean).map((id) => superseded.get(id) ?? id);

// The site's own files (all but the content and what is built) and the
// version menu: a change to them, or a new release, rebuilds every release's
// pages (never its player).
const siteDigest = (() => {
  const files = git('ls-files', '--', 'website', 'examples/nsh-gallery-ui')
    .split('\n')
    .filter((file) => file && !CONTENT.some((dir) => file.startsWith(`website/${dir}/`)))
    .sort();
  const hash = createHash('sha256').update(JSON.stringify({ latest, versions }));
  for (const file of files) {
    const path = join(root, file);
    if (existsSync(path)) hash.update(file).update(readFileSync(path));
  }
  return hash.digest('hex').slice(0, 16);
})();

// The catalogs' commits: a merged app or effect has to reach the root's pages.
const commit = (dir) => spawnSync('git', ['-C', dir, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).stdout?.trim() ?? '';
const catalog = `${commit(showcases)}-${commit(effects)}`;
if (!commit(showcases) && process.env.NSH_REQUIRE_SHOWCASES) {
  console.error(`[versions] no App Stories catalog commit at ${showcases}`);
  process.exit(1);
}
// Without the effects the site is published without their pages (`effects.ts`).
if (!commit(effects)) console.warn(`[versions] no effects at ${effects}`);

/** Main's player and the effects built for it (`cargo xtask web`). */
const mainPlayer = join(website, 'public', 'play');
// Which effects it has: the pages leave out one that does not build.
const built = createHash('sha256')
  .update(existsSync(join(mainPlayer, 'demos')) ? readdirSync(join(mainPlayer, 'demos')).filter((file) => file.startsWith('fx-')).sort().join() : '')
  .digest('hex')
  .slice(0, 8);

// The release notes: an edited note has to reach the root's page too.
const notes = releasesDigest((await fetchAllReleases()).filter((item) => !item.draft));

// Machine translations are the root's alone (`src/lib/locales.ts`).
const translations = (() => {
  const dir = join(website, 'translations');
  const hash = createHash('sha256');
  if (existsSync(dir)) {
    const files = readdirSync(dir, { recursive: true, withFileTypes: true }).filter((file) => file.isFile());
    for (const path of files.map((file) => join(file.parentPath, file.name)).sort()) {
      hash.update(path.slice(dir.length)).update(readFileSync(path));
    }
  }
  return hash.digest('hex').slice(0, 16);
})();

// On the file system of `dist` (Astro moves its output there, which fails
// across file systems) and outside `website/`, which each version copies.
mkdirSync(join(root, '.nsh'), { recursive: true });
const work = mkdtempSync(join(root, '.nsh', 'site-versions-'));
process.on('exit', () => {
  rmSync(work, { recursive: true, force: true });
  spawnSync('git', ['-C', root, 'worktree', 'prune']);
});

/**
 * A copy of this checkout's site to build one version in, at
 * `<work>/<id>/website`: the repository's other directories are linked next
 * to it, so paths that leave `website/` (the gallery's shared UI) resolve.
 */
function siteCopy(id) {
  const dir = join(work, id);
  mkdirSync(dir, { recursive: true });
  for (const entry of readdirSync(root)) {
    if (entry !== 'website' && entry !== '.git' && entry !== '.nsh') symlinkSync(join(root, entry), join(dir, entry));
  }
  const copy = join(dir, 'website');
  cpSync(website, copy, {
    recursive: true,
    filter: (source) => {
      const rel = source.slice(website.length).replace(/^\/+/, '');
      return !['node_modules', 'dist', '.astro', '.versions', 'public/play'].some(
        (skip) => rel === skip || rel.startsWith(`${skip}/`),
      );
    },
  });
  symlinkSync(join(website, 'node_modules'), join(copy, 'node_modules'));
  return copy;
}

/** Replaces a copy's content with the tag's. */
function takeContent(copy, tag) {
  const present = CONTENT.filter((dir) => git('cat-file', '-t', `${tag}:website/${dir}`) === 'tree');
  for (const dir of CONTENT) rmSync(join(copy, dir), { recursive: true, force: true });
  const paths = present.map((dir) => `website/${dir}`).join(' ');
  run('sh', ['-c', `git -C "${root}" archive ${tag} ${paths} | tar -x --strip-components=1 -C "${copy}"`]);
  // The demos' tsconfig extends the generated `.nsh/tsconfig.json`, which
  // no tag holds; Vite reads it to transform the demos' sources.
  const types = join(website, 'demos', '.nsh');
  if (existsSync(types)) cpSync(types, join(copy, 'demos', '.nsh'), { recursive: true });
}

/**
 * Puts a player into a copy's `public/play`, without the `.br` and `.gz`
 * copies `nsh package --target web` writes beside the gallery's files: GitHub
 * Pages compresses responses itself and never serves them, and they are a
 * third of a player's share of the deployment, which has a size limit. Nor the
 * effects, which have a player of their own.
 */
function takePlayer(copy, play) {
  cpSync(play, join(copy, 'public', 'play'), { recursive: true, filter: (source) => !/\.(br|gz)$|\/demos\/fx-[^/]+\.js$/.test(source) });
}

/**
 * The toolchain's own Cargo, which huacnlee/cargo stands in front of on the
 * PATH: a release's xtask (v0.4.0 and earlier) builds the playground with
 * `--target-dir` and reads the file from there, which huacnlee/cargo ignores.
 */
function toolchainCargo(cwd) {
  const which = spawnSync('rustup', ['which', 'cargo'], { cwd, encoding: 'utf8' });
  return which.status === 0 ? which.stdout.trim() : 'cargo';
}

/**
 * The tag's player and demos: the cached one, else the one published with the
 * release (`nsh-web-play.tar.gz`), else built here by the tag's own
 * `cargo xtask web`.
 */
function releasePlayer(tag) {
  const dir = join(cache, tag, 'play');
  if (existsSync(join(dir, 'index.html'))) return dir;
  if (publishedPlayer(tag, dir)) return dir;
  const checkout = join(work, `checkout-${tag}`);
  run('git', ['-C', root, 'worktree', 'add', '--detach', checkout, tag]);
  console.log(`[versions] building the player of ${tag}`);
  // In the tag's own target directory, where its xtask reads what it built;
  // the xtask builds with the Cargo that runs it (`CARGO`).
  run(toolchainCargo(checkout), ['xtask', 'web'], { cwd: checkout });
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(join(cache, tag), { recursive: true });
  cpSync(join(checkout, 'website', 'public', 'play'), dir, { recursive: true });
  // The tag's target directory is gigabytes: building every release's player
  // in one run fills the runner's disk unless each goes once copied.
  run('git', ['-C', root, 'worktree', 'remove', '--force', checkout]);
  return dir;
}

/**
 * The player published with the release, unpacked into `dir`; false when the
 * release has none (or it can't be downloaded), so the tag's is built.
 */
function publishedPlayer(tag, dir) {
  const download = join(work, `play-${tag}`);
  rmSync(download, { recursive: true, force: true });
  mkdirSync(download, { recursive: true });
  const repo = process.env.GITHUB_REPOSITORY ?? 'longbridge/nsh';
  const got = spawnSync('gh', ['release', 'download', tag, '-R', repo, '-p', 'nsh-web-play.tar.gz', '-D', download], {
    stdio: 'inherit',
  });
  const archive = join(download, 'nsh-web-play.tar.gz');
  if (got.status !== 0 || !existsSync(archive)) return false;
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const unpacked = spawnSync('tar', ['-xzf', archive, '-C', dir], { stdio: 'inherit' });
  rmSync(download, { recursive: true, force: true });
  if (unpacked.status !== 0 || !existsSync(join(dir, 'index.html'))) {
    rmSync(dir, { recursive: true, force: true });
    return false;
  }
  console.log(`[versions] using the player published with ${tag}`);
  return true;
}

/** Whether the root, which is built first, has the Effects pages: the other versions' menus lead to them. */
const rootHasEffects = () => existsSync(join(dist, 'effects', 'index.html')) || existsSync(join(dist, 'effects.html'));

function build(version, copy, out) {
  const base = version === latest ? '/' : `/versions/${version}/`;
  console.log(`[versions] building ${version} at ${base}`);
  run('bunx', ['--bun', 'astro', 'build'], {
    cwd: copy,
    env: {
      ...process.env,
      PUBLIC_SITE_BASE: base,
      PUBLIC_SITE_VERSION: version,
      PUBLIC_SITE_LATEST_VERSION: latest,
      PUBLIC_SITE_VERSIONS: JSON.stringify(versions),
      PUBLIC_SITE_ROOT_EFFECTS: rootHasEffects() ? '1' : '',
      SITE_OUT_DIR: out,
      SHOWCASES_DIR: showcases,
      EFFECTS_DIR: effects,
      EFFECTS_PLAYER_DIR: mainPlayer,
      // Each version builds in a copy of the site: they share one cache.
      NSH_SHOWCASES_WEBP_CACHE: join(cache, 'webp'),
    },
  });
  if (version !== latest) {
    for (const dir of LATEST_ONLY) rmSync(join(out, dir), { recursive: true, force: true });
  }
  run('bunx', ['pagefind', '--site', out]);
}

rmSync(dist, { recursive: true, force: true });
// The root first: its search index must not take in the versions below it.
const order = [...new Set([latest, 'main', ...releases])];
for (const version of order) {
  if (only && !only.includes(version)) continue;
  const out = version === latest ? dist : join(dist, 'versions', version);
  const cached = join(cache, version, version === latest ? `${siteDigest}-${catalog}-${built}-${notes}-${translations}` : `${siteDigest}${rootHasEffects() ? '-effects' : ''}`);
  if (version !== 'main' && existsSync(join(cached, 'index.html'))) {
    console.log(`[versions] reusing ${version}`);
    cpSync(cached, out, { recursive: true });
    continue;
  }
  const copy = siteCopy(version);
  if (version !== latest) rmSync(join(copy, 'translations'), { recursive: true, force: true });
  if (version === 'main') {
    if (existsSync(mainPlayer)) takePlayer(copy, mainPlayer);
  } else {
    takeContent(copy, version);
    takePlayer(copy, releasePlayer(version));
    // An earlier release's Brand page shows the root's files (`Brand.astro`).
    // Main keeps its own: the repository's README links to them.
    if (version !== latest) rmSync(join(copy, 'public', 'brand'), { recursive: true, force: true });
  }
  // The root's build owns `dist`: keep what Astro would clear of the others.
  build(version, copy, version === latest ? out : join(work, `out-${version}`));
  if (version !== latest) cpSync(join(work, `out-${version}`), out, { recursive: true });
  // Each version's copy and output are done with once in `dist`.
  rmSync(join(work, version), { recursive: true, force: true });
  rmSync(join(work, `out-${version}`), { recursive: true, force: true });
  if (version !== 'main') {
    // Builds of an earlier site go; the player (keyed by the tag alone) stays.
    mkdirSync(join(cache, version), { recursive: true });
    for (const entry of readdirSync(join(cache, version))) {
      if (entry !== 'play') rmSync(join(cache, version, entry), { recursive: true, force: true });
    }
    cpSync(out, cached, { recursive: true });
  }
}

// After the caching: a release's pages are kept, the player is always this checkout's.
const pages = [dist, join(dist, 'versions', 'main')].find((out) => existsSync(join(out, 'effects.md')));
if (pages) {
  const player = writeEffectsPlayer(mainPlayer, pages);
  console.log(`[versions] the player of the effects: ${player ?? 'none'}`);
}

// The replaced patches, once what they lead to is built. Their pages are the
// newest patch's (the site's own are the same in both) and any only their tag has.
const translated = join(website, 'translations');
const rootOnly = ['versions', ...LATEST_ONLY, 'effects', 'effects.md', 'zh-CN/effects', ...(existsSync(translated) ? readdirSync(translated) : [])];
for (const [tag, newest] of superseded) {
  if (only && !only.includes(newest)) continue;
  const target = newest === latest ? dist : join(dist, 'versions', newest);
  console.log(`[versions] redirecting ${tag} to ${newest}`);
  const sources = git('ls-tree', '-r', '--name-only', tag, '--', ...CONTENT.map((dir) => `website/${dir}`))
    .split('\n')
    .filter((file) => file.endsWith('.md'))
    .map((file) => file.slice('website/'.length));
  writeRedirects({
    out: join(dist, 'versions', tag),
    pages: [...pagesOf(target, newest === latest ? rootOnly : []), ...sources.flatMap(builtFiles)],
    target,
    base: newest === latest ? '/' : `/versions/${newest}/`,
  });
  // Its pages built before it was replaced go from the cache; the player stays,
  // as the publisher would only download it again.
  if (existsSync(join(cache, tag))) {
    for (const entry of readdirSync(join(cache, tag))) {
      if (entry !== 'play') rmSync(join(cache, tag, entry), { recursive: true, force: true });
    }
  }
}
