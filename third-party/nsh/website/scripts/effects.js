// Puts the player of the Effects pages into a built site (`versions.js`, and
// `bun run build` for a site of one version).
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

/** What a player loads: its page, the runtime, the browser host, the runtime's data and the effects. */
const PART = /^(index\.html|nsh\.js|nsh(-playground)?\.wasm|nsh-[a-z]+\.bin|browser\/.+|demos\/fx-.+\.js)$/;

/**
 * The page at the player's lasting address, for links and bookmarks. It asks
 * past every cache which build the site has now, and goes there.
 */
const DOOR = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="robots" content="noindex">
<title>nsh player</title>
</head>
<body>
<script type="module">
  const answer = await fetch("build.txt", { cache: "no-store" });
  if (answer.ok) location.replace((await answer.text()).trim() + "/index.html" + location.search + location.hash);
</script>
</body>
</html>
`;

/**
 * Copies the player and the effects of `play` (`public/play`, by `cargo xtask
 * web`) to `effects/play/<build>/` of the site at `out`. The folder is named
 * after what is in it, and the player finds each of its files next to itself: files
 * of two builds never meet, whatever a browser still has of the last deployment.
 * `build.txt` names the folder; pages ask for it and never hold the name.
 *
 * @param {string} play
 * @param {string} out
 * @returns {string | null} The build; null without a player or effects.
 */
export function writeEffectsPlayer(play, out) {
  if (!existsSync(join(play, 'index.html'))) return null;
  const files = readdirSync(play, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => join(entry.parentPath, entry.name).slice(play.length).replaceAll('\\', '/').replace(/^\/+/, ''))
    .filter((file) => PART.test(file))
    .sort();
  if (!files.some((file) => file.startsWith('demos/'))) return null;
  const hash = createHash('sha256');
  for (const file of files) hash.update(`${file}\0`).update(readFileSync(join(play, file)));
  const build = hash.digest('hex').slice(0, 12);
  const at = join(out, 'effects', 'play');
  rmSync(at, { recursive: true, force: true });
  mkdirSync(at, { recursive: true });
  for (const file of files) cpSync(join(play, file), join(at, build, file));
  writeFileSync(join(at, 'index.html'), DOOR);
  writeFileSync(join(at, 'build.txt'), `${build}\n`);
  // The site's other player has no use for them.
  const demos = join(out, 'play', 'demos');
  if (existsSync(demos)) for (const file of readdirSync(demos)) if (file.startsWith('fx-')) rmSync(join(demos, file));
  return build;
}

if (import.meta.main) {
  const build = writeEffectsPlayer(join(import.meta.dir, '..', 'public', 'play'), process.env.SITE_OUT_DIR || join(import.meta.dir, '..', 'dist'));
  console.log(build ? `[effects] the player is effects/play/${build}` : '[effects] no player for the effects');
}
