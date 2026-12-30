# Native Shell website

The documentation site for nsh, published at <https://nsh.dev>
(`src/lib/site.ts`). Astro (static output), Tailwind 4, Pagefind search,
Shiki highlighting (the site's themes, `src/light.theme.json` / `src/dark.theme.json`, are Allsum's code
palette, the one `TextView`'s built-in highlighting colors code with); [Bun](https://bun.com) runs everything.

```sh
bun run dev        # http://localhost:4321, live reload (search needs a build)
bun run build      # dist/: astro build, then the Pagefind index
bun run preview    # serve dist/
bun run test       # content rules + a link check of dist/ (build first)
python3 tests/effects-browser.py   # the ways between the Effects pages of dist/, in a browser (needs Playwright)
```

`dev` first kills a dev server of this checkout that is still running (it
would hold the port). `dev` and `build` install the dependencies if needed and build the
WebAssembly player with the demos (`cargo xtask web`, incremental: a second
start takes seconds), and the gallery (`examples/gallery`), published with
`nsh package --target web` into `public/play/gallery/` for the Gallery page
(`/gallery`); its URLs are relative, so it works under any base path. Without Rust (and its `wasm32-unknown-unknown` target)
they print a warning and the pages show demo sources without the live preview.
While `dev` runs, demos are bundled from `demos/*.tsx` on each request and
`nsh.js` is served from `crates/nsh-platform-web/web`, so edits to either show
on reload; changes to the Rust runtime need a restart.

Set `PUBLIC_SITE_BASE=/sub/path/` to build for a sub-path.

## Other languages

This repository holds English and Chinese only, and a change updates only those.
Every other language is machine translated in
[native-shell/nsh-website-translates](https://github.com/native-shell/nsh-website-translates),
which also lists the languages and runs the translation. The published root clones
it to `translations/` (git-ignored); older versions, pull requests and local builds
do without. The home page is translated too: its words are `src/home/en.json`
(Chinese beside it in `zh-CN.json`), and each language's `home.json` there holds
them in the same keys, so `/<code>` is the home page in that language. Keep
numbers, commands and code out of these files (they stay in `Home.astro`), and
give a new string to both English and Chinese. Each translated page says it is a
machine translation and links to the English; a page with no translation shows
the English, not indexed.
A language the registry marks `"dir": "rtl"` (Arabic) is laid out mirrored:
the site's styles use logical properties (`margin-inline-start`,
`inset-inline-end`, `text-align: start`), so keep to them; code, demos and
keys stay left to right.

Translation pull requests are not accepted: a fix goes to the English page.

## Writing documentation

Content is Markdown in three sections, each in English and Chinese; other
languages are machine translated ("Other languages" below):

| Directory | URL | Nav label |
| --- | --- | --- |
| `docs/*.md` | `/docs/<file>` | Guide · 指南 |
| `elements/*.md` | `/elements/<file>` | Elements · 元素 |
| `modules/*.md` | `/modules/<file>` | API |
| `zh-CN/<section>/*.md` | `/zh-CN/<section>/<file>` | |

`index.md` is the section's own page (`/docs`). The file name is the URL;
the Chinese page has the same file name as the English one.

When changing a documentation page, update its English and Chinese
counterparts together. Keep their `order`, `group` and `demo` frontmatter in sync, and
link to pages in the same language.

Name the product **Native Shell** in formal places (page titles, the home page,
a page's first mention, the README's opening, meta descriptions) and **NSH**
everywhere else in prose, as GPUI is written: "NSH apps", "NSH's components",
"NSH 应用". Lowercase `nsh` is for code only, in backticks: the CLI (`nsh run`),
`nsh.json`, the modules (`nsh`, `nsh/base`), crates and packages. A short,
uppercase name is one the community can build on (`nsh-*` crates, NSH plugins).

Write in positive terms: say what nsh, a platform or a feature is and does,
in both languages.

- **Describe a thing by what it is.** "The macOS backend renders with AppKit
  views", not "this is not Mac Catalyst"; readers make no comparison the page
  does not put in their heads.
- **Leave out what is missing, planned or unfinished.** No "not yet", "in
  development", "demos only", "there is no …", "without …" or "no Node.js";
  a page lists what works. When a reader needs a boundary to use a feature
  correctly, state it as the rule that holds ("`AppView` loads bundles from
  the app's own files"), and keep the detailed reference (a "What differs on
  …" section, standards compliance notes) factual.
- **Name things after what nsh is.** nsh is native UI: the standard globals
  are "global APIs", not "web APIs"; the web platform renders HTML in a page
  (say "the web", "HTML", "the browser", never the technology underneath it).

Frontmatter (checked by `src/content.config.ts`):

```yaml
---
title: Getting started          # required; the page heading and sidebar label
description: "Create an app: …" # required; meta description, llms.txt
order: 2                        # optional; sidebar position, ascending
group: start                    # optional; the sidebar group (GROUPS in src/lib/sections.ts)
demo: guide-getting-started     # optional; a demo from demos/<name>.tsx
---
```

- **Quote values that contain `: `** (a colon and a space), or YAML fails to
  parse the file and the build stops. `bun run test` names such files.
- **Sidebar order**: `index` first, then by `group` (the order of `GROUPS` in
  `src/lib/docs-taxonomy.ts`), then by integer `order` (missing = 999), then
  alphabetically by title. Chinese pages sort by their English counterpart,
  so both locales list pages in the same order; the Chinese labels are the
  Chinese titles. A Chinese page keeps the same `order`, `group` and `demo`
  as its English page (`tests/content.test.ts`).
- **Groups**: a section's pages are listed under group headings (`group:`, a
  key of `GROUPS` in `src/lib/docs-taxonomy.ts`; both the Docs sidebar and
  `/llms.txt` share this taxonomy). Give each page in `docs/` an explicit
  group and unique integer `order` (steps of 10 within its group).
- **Elements** list the primitives (`group: primitives`), then the base
  components (`group: base`), as the gallery's Elements does. A primitive
  takes an `order` (steps of 10, from the simplest); a base component takes
  none and lists by name. `tests/elements.test.ts` holds the gallery's
  Elements (`examples/gallery/App.tsx`) to the same order.
- **The heading comes from `title`.** A leading `# Title` in the body is
  removed, so pages may keep one for GitHub. The first paragraph is shown as
  the page's standfirst.
- **Link to files, relatively**: `[List](../elements/list.md)`,
  `[signals](./reactivity.md#signals)`. They become site URLs, and a Chinese
  page's links stay in Chinese. A link leaving `website/`
  (`../../docs/dev/architecture.md`) points at the file on GitHub.
- **Callouts** are GitHub alerts: `> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`,
  `> [!WARNING]`, `> [!CAUTION]`.
- **Code blocks** highlight `tsx ts js json sh bash swift java kotlin rust
  toml diff xml html yaml css`.
- **Code tabs**: consecutive fences whose info string holds the word `tabs`
  become one block with a tab per fence, named after its language (`rust`
  → Rust, `tsx` → TSX, others capitalized). The first tab is selected;
  choosing another switches every group on the page and is remembered. Any
  other text between the fences (a blank line is fine) ends the group.
  Put the TSX tab before the Rust tab, so TSX is what a reader sees:

  ````md
  ```tsx tabs
  <View><Text>Hello</Text></View>
  ```

  ```rust tabs
  view().child(text("Hello"))
  ```
  ````

  A tab that is not a language names itself with `tab="…"`, as the ways
  to install on the Installation page (`sh tabs tab="Homebrew"`). Named
  tabs take their label's width and are not remembered.

  The `.md` endpoints and `llms-full.txt` print the fences as plain
  consecutive blocks, a named one under its name in bold
  (`src/lib/remark-code-tabs.js`).

Each page is also served as clean Markdown at its URL plus `.md` (HTML wrappers
stripped, `<details>` unwrapped so single-page fetches stay self-contained);
`/llms.txt` lists every page grouped by the same sidebar taxonomy and
`/llms-full.txt` holds all English pages in reading order with compact
`data-llms-summary` folding.

## Deployment

`.github/workflows/website.yml` builds the site on every push to `main` that
touches the website or the crates, and publishes `dist/` to GitHub Pages at
<https://nsh.dev> (`public/CNAME`; `SITE_URL` in `src/lib/site.ts`).
CI sets `NSH_REQUIRE_PLAY=1`, so a failed player build fails the deployment
instead of publishing pages without their live demos. Pull requests build and
test without deploying.

The published site holds every version of the documentation, as GPUI Kit's
does: the latest release at `/`, `main` at `/versions/main` and each earlier
release (from v0.2.0) at `/versions/<tag>`, with a menu in the header that
opens the same page in another version, for `main` and each minor release from
v0.5. Only the newest patch of a minor release is built. The patches it
replaced redirect to it (`scripts/superseded.js`): each of their pages opens
the same page there, or the nearest one above it when it is gone, and keeps the
query and the hash. GitHub Pages can't redirect a `.md` or `llms.txt` address,
so that says where the text is now; their images, scripts and players' files
return 404. `bun run build:versions`
(`scripts/versions.js`) builds them all into `dist/`. Every version uses this
checkout's site (layouts, components, styles); a release takes from its tag
only its pages (`docs`, `elements`, `modules`, `zh-CN`) and its demos, which
run on the player its own `cargo xtask web` builds, so a page and its demo
always match. A release's player is published with it (`nsh-web-play.tar.gz`
on the release, built by native-shell/publisher) and the deployment unpacks it
into `.versions/<tag>/play`, so a release's WebAssembly is built only once.
Without it, the script builds the player with the tag's own xtask, on the
toolchain's own Cargo (`rustup which cargo`): those up to v0.4.0 read the
playground from the `--target-dir` they pass, which huacnlee/cargo ignores. Releases' builds are kept in `.versions/` (cached in CI) and
rebuilt only when the site's own files change or, for the latest, the commit
of the App Stories or the effects. Versions other than the latest are not indexed (their canonical link is
the latest's page) and link to the latest's App Stories, and to its Effects when the
root has them. The Release workflow's completion deploys the site, so
a new release moves to the root. `NSH_SITE_VERSIONS=main,v0.3.0` limits a
local run to those versions.

GitHub Pages takes a deployment of up to 1 GB, compressed, and each minor
release adds about 42 MB (a patch takes the place of the one before it). So the script leaves out what the site never serves or already has:
the `.br` and `.gz` copies in a player (Pages compresses responses itself), and
an earlier release's own `public/brand` (its Brand page shows the root's files).

## App Stories

`/apps` (`src/components/Apps.astro`, `src/pages/apps/`) presents apps built
with Native Shell from the reviewed catalog in
[`longbridge/nsh-showcases`](https://github.com/longbridge/nsh-showcases):
one folder per app with its manifest, screenshots and an optional README,
which becomes the app's page at `/apps/<id>`. `src/lib/showcases.ts` reads the
catalog and runs the catalog's own `validate.ts` and `readme.ts`; the site
serves each app's screenshots and media from its own build
(`src/pages/apps/[id]/[file].ts`). A build serves the PNG screenshots as
lossless WebP (`src/lib/showcase-webp.ts`), about half the size with the same
pixels and color profile, at `/apps/<id>/preview0.webp`; a PNG that WebP can't
show exactly or that is smaller stays a PNG. The converted files are kept in
`.versions/webp`. `bun run dev` serves the PNGs. Search, sorting and pages are
`src/lib/showcase-browser.ts`.

For a local preview, clone the catalog next to this repository and install
its locked dependencies:

```sh
git clone https://github.com/longbridge/nsh-showcases ../nsh-showcases
bun install --frozen-lockfile --cwd ../nsh-showcases
```

`SHOWCASES_DIR` points at a checkout elsewhere. Without one the site builds
with an empty App Stories page; `NSH_REQUIRE_SHOWCASES=1` (the deployment's)
requires the catalog. CI checks it out into `.showcases` and requires it,
and the catalog's workflow dispatches
`website.yml` after each merge and its weekly star refresh, with its
`DOCS_DISPATCH_TOKEN` secret.

## Effects

`/effects` (`src/components/EffectsWall.astro`, `EffectDetail.astro`) shows motion
and visual effects from the catalog in
[`longbridge/nsh-effects`](https://github.com/longbridge/nsh-effects): one folder per
effect with its source (`App.tsx`), what its page says (`effect.json`) and its media,
the wall's order (`order.json`) and the photographs the effects share. What an effect
has to have is described and checked there; its README tells how to add one.
`src/lib/effects.ts` reads the catalog. For a local preview, clone it next to this
repository, or set `EFFECTS_DIR`:

```sh
git clone https://github.com/longbridge/nsh-effects ../nsh-effects
```

`cargo xtask web` builds each `effects/<id>/App.tsx` for the player as the demo
`fx-<id>`. An effect that does not build is named in the log and left out of the pages.
Without the catalog, or with one whose `order.json` or `photos/photos.json` cannot be read,
the site has no Effects pages and no link to them, and the log says why. The catalog never
stops a deployment: when it cannot be fetched or read, `website.yml` takes the last good
copy, which it keeps in CI's cache by commit, and gives up fetching after two minutes at the most. An
effect whose links are not `https://` addresses is left out as well. A push to the catalog's `main` starts a
deployment. To try a checkout's effects, or to record them there:

```sh
bun run dev                                             # the pages, each effect built when it is opened
EFFECTS_DIR=/path/to/nsh-effects bun run play           # the player and every effect, into public/play
python3 /path/to/nsh-effects/scripts/record.py <id> --play public/play
```

The pages are the latest release's and main's; other versions link to the latest's. Both
run on main's player with the effects built for it, also in the Playground: an effect may
need what no release has yet. The site has that player once (`scripts/effects.js`), in
`/effects/play/<build>/`, a folder named after what is in it, so that a browser never puts
files of two deployments together. Pages and links name `/effects/play/` alone; the build
is asked for past every cache as an effect is opened (`inBuild`), and by the page at that
address, so a page kept from before a deployment still finds a whole player. The dev server
runs the effects on `/play/`. The site's root also serves the files for both, from its own build
(`src/pages/effects/[id]/[file].ts`): `/effects/<id>/still.webp`, `loop.mp4`,
`stage.webp` and `stage-<shape>.webp` for a tall, square, short or flat stage, and the photographs at `/effects/photos/<name>.webp`. The effects' sources
hold those addresses in full: a shader cannot read a picture from another origin. An
effect's page names the photographers it finds by them.

The pages' text is English: the wall is also at `/zh-CN/effects`, under the Chinese
header and with its line in Chinese, and its tiles lead to the English pages. From the wall
to an effect, between effects and back is a change within the document
(`src/lib/effects-pages.ts`): at the press a stage is laid out from what the tile's
`data-opens` says and the picture moves into it, while the page is fetched; its parts are
then put round the stage and the demo starts. The wall stays in memory as it was left.
What a browser draws for the first time it compiles first, on the thread that draws
everything. So the wall goes the way to an effect and back once unseen while the reader does
nothing (`rehearse`), then a page fades as with Previous and Next, all with stand-ins for the
demo and for a loop and without the player; the loops start after it. And the stage moves
by one even scale (`flight`), which draws nothing in the demo anew.
Each address is a page of its own when it is loaded, in a new tab or without JavaScript,
and all of them have the same scripts and styles (`EffectsPages.astro`). A page that does
not come, or that is of a newer deployment, is loaded as any other. A page holds the first lines of its
source and takes the rest (`source.json`) when the reader comes to it. It covers the
running effect with its still until that has drawn and the pictures in sight have come, five
seconds at the most (`initStage`; pictures drawn inside a `Canvas` are not waited for); in a browser without
WebGL 2 the still stays, with a line that says so. On touch, the wall's loops load once the
page has, for the tile in view, and not when the visitor saves data; the player loads after
the first touch on the wall there, a scroll too, and with a mouse as soon as the wall is idle; in a
worker (`loadPlayer`), so that it is never in the way of a scroll. The Playground's list
leaves the effects out; `#demo=fx-<id>` opens one, from `/effects/<id>/source.txt`, on the effects' player.
`src/lib/mosaic.ts` places the tiles when the page is built.

## Playground

`/playground` (`src/components/Playground.astro`, `src/lib/playground-client.ts`)
edits and runs one-module apps in the browser: CodeMirror, and the player in
playground mode (`play/index.html?playground`, which loads
`nsh-playground.wasm`, the runtime with the TSX compiler). Demo panels link to
it with `#demo=<name>`; Share links carry the code itself (`#code=`, deflated,
base64url).

## Demos

`demos/<name>.tsx` are small runnable nsh apps (try one with
`nsh run website/demos/<name>.tsx`). A page with `demo: <name>` shows the demo
after its first paragraph, and a section with a demo of its own shows it where
its `<!-- demo: <name> -->` line is (on the English and the Chinese page alike): a frame with the app running in an iframe of
`play/index.html?idiom=…#<name>`, beside its source (wide pages, Mobile) or
behind a Preview / Source switch (narrow ones), and two icon buttons: edit in
the playground, open in a new tab. The home
page runs `demos/home-chat.tsx` in two frames of its own, at the desktop and the
phone idioms.

The panel switches the demo between two layouts (`LAYOUTS` in
`src/lib/demo.js`, `demo-client.ts`), and the app runs again with the idiom
of the one chosen (the player's `?idiom=`). The visitor's choice applies to
every demo and is remembered:

| Layout | Frame | Idiom | What the app has |
| --- | --- | --- | --- |
| Mobile | up to 390×844 points, the default | `phone` | touches; menus as sheets, held fingers |
| Desktop | the column's width (up to 1024) × up to 900 points | `desktop` | a pointer; hover, right clicks, popups, keyboard |

Panels show the app at its real size, never scaled, with Preview and Source as
tabs: the frame is as wide as the column allows up to the layout's width, and
once the app settles its height ends just below what it draws (a scroll
view that fills the frame grows it by what is out of view)
(`contentHeight` in `demo-client.ts`), so short demos leave no empty screen.

The rules every demo follows, now and for the ones to come:

- **Every element page has one.** Each page of `elements/` (its index aside)
  names a demo, `el-<page>` unless one already shows the element
  (`tests/content.test.ts` checks it).
- **It is laid out for both layouts.** On a phone it is one column with flex,
  44-point targets. In a window at least 700 points wide (`wide()` from
  `demos/palette.ts`) it is a desktop layout ([Design Guides](docs/design-guides.md),
  "Layout patterns"): the subject on a stage that takes the room, beside an
  inspector column of about 300 points with its state, its event log and
  the options that tune it (`Split`, or `Stage` and `Inspector`, with
  `Panel`, `Log` and `Segmented`; buttons and text fields are never styled by hand: spread `button(kind)` and
  `field()` and give the label `buttonText(kind)`, so every demo shares one size, radius, hover, pressed, focus and
  disabled treatment). With a pointer (`desktop`, from
  `platform.desktop`) it has desktop density (`size`: controls
  of 28 and 32 points, rows of 32 and 40): buttons as wide as their labels,
  never as wide as the stage, comparable numbers in tabular figures at the
  end, one content inset for the whole demo. Where the element behaves
  differently by device (menus, tooltips, context menus, hover), the demo
  shows both behaviors and says on screen what to do in the device's words
  (`desktop ? "Click a row, or Tab to it and press Space" : "Tap a row"`).
  The phone layout keeps working as the desktop one changes.
- **It shows the element, not the gallery.** A short screen of what the page
  explains: the element's main props and events, its state printed on screen,
  colours and reusable components from `demos/palette.ts`, backed by `examples/nsh-gallery-ui` (light and dark).
- **It is checked in both.** `nsh test website/demos/<name>.tsx` runs it as a
  phone; `nsh test website/demos/<name>.tsx --target web` (a browser) or
  `--target linux` (a window) as a desktop. Look at both before adding it.

The player in `public/play/` is the WebAssembly build of the nsh runtime
(`crates/nsh-platform-web`, rendering to the DOM) with every demo bundled by
`nsh build` as an ES module, which the browser's JavaScript engine runs; it is
generated, not checked in:

```sh
bun run play       # = cargo xtask web: nsh.wasm, nsh.js, browser/, index.html, demos/*.js (dev and build run it)
```

Run it again after changing the runtime. Gallery and website demos share the internal
`examples/nsh-gallery-ui` components, palette, `finishes.json` and `theme.json`.
The site also generates CSS variables from these files (`src/lib/gallery-ui-css.js`), so page surfaces and native
demos follow the same visual foundation. `demos/palette.ts` is their documentation
adapter; `demos/nsh.json` references that shared theme. Embedded demos follow the page's appearance (`?theme=`,
then a message on each change).

The playground compiles one file in the browser. `src/lib/inline-gallery-ui.ts` includes the adapter's shared
modules in separate scopes and applies the same theme before the first render, so a demo's imports and theme
work in the playground as they do in a normal NSH build. The
player is built separately from the site. Whether it exists is decided
at build time: without `public/play/index.html`, pages show the demo's source
only and the home page's host app shows a placeholder. Adding or removing the
player, or editing a demo, invalidates Astro's content cache automatically
(`demoState()` in `src/lib/demo.js`).

## Layout of the code

| Path | Role |
| --- | --- |
| `src/content.config.ts` | The six collections (three sections × two locales) and the schema |
| `src/lib/sections.ts` | Section labels, page lists in sidebar order, routes |
| `src/lib/remark-*.js`, `rehype-heading-anchors.js` | Title removal, callouts, code tabs, `.md` links, demo insertion, heading anchors |
| `src/lib/code-tabs-client.ts` | Switches code tabs, page-wide, and remembers the choice |
| `src/lib/demo.js` | Demo sources, the demo frame and the demo panel markup |
| `src/lib/showcases.ts`, `showcase-browser.ts` | App Stories: the catalog, its READMEs and media; search, sorting and pages |
| `src/lib/effects.ts`, `mosaic.ts`, `effects-client.ts`, `effects-markdown.ts` | Effects: the catalog, the wall's layout, playing, the Markdown |
| `src/lib/markdown-endpoint.ts`, `llms.ts` | `<page>.md`, `llms.txt`, `llms-full.txt` |
| `src/pages/[section]/[...slug].astro` | Content pages (and `zh-CN/`); `[section].md.ts` / `[...slug].md.ts` the Markdown |
| `src/components/Home.astro` | The home page in both languages |
| `src/styles/global.css` | Tokens and everything shared; see `DESIGN.md` |
| `tests/` | `content.test.ts` (frontmatter, translations, demos), `code-tabs.test.ts` (code tabs), `links.test.ts` (built site) |
