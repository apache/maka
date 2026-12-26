# Website design

Rules for `website/`, so later changes stay coherent. The site follows the
shared example UI's design language (`examples/nsh-gallery-ui`) on one ink
blue-black ground (white in light), one citrus accent, tinted status colours — neutral and refined,
the look of the UI nsh draws.

## Principles

1. **Say what it is, immediately.** The headline is the name and the slogan,
   the banners' composition; the lead says it in plain words: write TSX, ship
   native clients that keep pace with Rust, on 8 platforms. The home page
   follows that order: the numbers beside Rust, TSX with 0 dependencies, the
   8 platforms and what each is built from, one chat app in three forms, Rust as
   an equal way in, retained views, delivery, the ways to ship, the
   foundations. Other frameworks are named only on the comparison page. The
   one exception is GPUI Kit (gpui-kit.com), Longbridge's desktop framework:
   a single linked note under the foundations points desktop-only apps to it.
   It stays a note there, never a band, card or hero link, while GPUI Kit's
   home page recommends NSH in a band under its hero.
2. **Show the real thing.** The picture says what NSH is, and the proof runs:
   the chat band shows `demos/home-chat.tsx` live on the web player at the
   desktop and the phone idioms, beside a terminal capture of the same
   app, and the numbers come from `docs/performance-report.md` and
   `docs/web.md`, which a change to them updates first. Documentation pages run
   their demos in a frame at phone width; the code shown is always the source
   of what runs. The product is written "Native Shell" in formal places and
   "NSH" in prose; `nsh` stays as it is in code, commands and URLs.
3. **Specifics over adjectives.** Every capability card names something a
   reader can check in the repository: a crate, an element, a module, a
   command (`Taffy`, `<List>`, `Animated`, `nsh publish`). Claims track
   `README.md` and `AGENTS.md`; update the copy when they change.
4. **Restraint carries the design.** Hierarchy comes from type scale, weight,
   hairlines and surface depth (card, inset, raised), not colour fills. The
   only gradients are the surfaces' own top-to-bottom light. Citrus marks one
   primary button, links and what is on; figures, table columns
   and code names stay in the text colours.

## Colour

The shared source is `examples/nsh-gallery-ui/theme.json`, with surfaces in `finishes.json`. The website
loads their generated CSS through `virtual:nsh-gallery-ui.css`; its text, accent and status variables alias
those values, and the controls (`ui.css`) keep their finishes. The page surfaces are the site's own: every
page, the home page included, sits on one ground (`--background`), and the cards, insets, raised fills,
borders, hairlines, the sidebar, code and popovers are stepped from it in the same hue. No page overrides
them. The NSH gallery and runnable demos consume the shared files as they are, so a demo frame's screen
(`--screen`) keeps the demos' own background.

Tokens live in `src/styles/global.css`: `:root` holds the dark theme,
`html.light` its light variant. A pre-paint script in `BaseLayout.astro`
sets `dark` or `light` on `<html>` from `localStorage.theme` ("light",
"dark", or absent for the system's), so nothing flashes; the nav's
System / Light / Dark segmented control (`ThemeSwitch.astro`) sets it.

The light variant keeps the design and its material: a white page
`#ffffff` and a white nav with a hairline, flat (no grain or light wash),
and neutral grays, never tinted: cards and popovers `#ffffff` with a 1px
border `#e2e2e6`, hairlines `#ececef`, input borders `#d8d8dd`; insets and
muted fills `#f2f2f4`; raised fills and code `#f7f7f8`, the sidebar
`#fafafa`. The home page's hero and closing sit on a cool `#f8f9fa`, its
tinted bands on `#f7f7f8`.
Text, muted and faint
are the gallery's. The accent token (`--citrus`) becomes `#4b7a1a`
so it reads as text and lines; the bright citrus stays the fill of accent
badges and buttons (`--finish-accent-bg`, a `#9bcb30` border, a flat fill of the light logo's green `#b4e04a`, text
`#1b2207`). Status colours for light: up `#138a5a`, danger `#d43a4a`,
info `#3d63d1`, warn `#b26a00`.
The values below are the dark theme's.

- **Surfaces**, an ink blue-black ground and its steps: page `#0e1016`
  (flat, every page), card `#161920`, popover `#181b22`, inset `#0b0d12`,
  raised `#1c1f27`, muted `#1a1d24`, sidebar `#0c0e13`, tinted bands
  `#12141b`, code `#0a0c10`; border `#282c35`, input border `#30343e`,
  hairline `#1f222a`; text `#eceef1`, muted `#9a9ea5`, faint `#6b6f76`.
- **Finishes** (`--finish-*`, the gallery's `finish`): cards take the
  site's flat card fill (`--finish-card-bg`), an inner top highlight and a soft shadow;
  insets (code, the demo stage, the search field, keys) are
  recessed; raised controls (secondary buttons) have a top highlight. A
  segmented control or tab strip is a track (`--segment-track`) with
  a thumb lighter than it in both themes (`finish-thumb`). Navigation stays quiet: the
  current nav and sidebar item is one soft tint (`--nav-active`), with no
  border, shadow or accent bar; scroll areas use thin overlay scrollbars.
  The primary button is the citrus fill with dark text, one to a surface;
  selection never is: a checked box, a switch, a slider's run and a chosen
  row are neutral, so green keeps to the brand, the main action, links and
  data. On dark a raised button has an edge clearly lighter than its fill,
  a fill a touch lighter at the top and a 1px drop without blur. Corners are small (`rounded-md`), never capsules.
- **One accent, citrus `#b4d975`** (text on it `#13160c`): the logo, links,
  the nsh module's tag in the hero, the
  accent of the diagrams. Never a large fill.
- Status colours: up / success `#45d49a`, danger `#ff6170`, info `#7ea8ff`,
  warn `#ffb547`, as small tinted badges or dots. Callouts take one
  palette colour each (note info, tip up green, important citrus, warning
  amber, caution danger): a soft tint over the page (`--callout-tint`, 11%
  dark, 7% light), the icon and label in the colour, the body
  in the text colour. No purple anywhere but code keywords.
- **Code colours are tokens** (`--code-*`): Shiki emits the allsum-light
  theme's hex values (`src/light.theme.json`) and `global.css` maps
  them onto the tokens, so fenced blocks, demo sources and the home page's
  code share one palette. Never hand-colour a snippet.
- Diagrams in `public/diagrams` come as a light and a dark file, each with
  `:root` tokens in its theme's palette; the page shows the one of its theme.
- **Code blocks** are one smooth ground (`--code-surface`, corners of 14px), without an edge, a header or a
  rule. The copy button lies over the corner in the block's own colour. Tabs lie on that ground, their
  words in line with the code, and a flat grey fill, as in the sidebar, slides to the chosen one. A demo's bar is the same.
  What stands in a corner of the block (the fill, the copy button) shares the corner's center: the block's
  radius less the gap. Code that goes on past an edge fades out in its last 3px, and the edge is clear at the end of
  the way. Inline code is a soft chip without an edge.
- **Tables lie on the page**, without a box or a filled head: quiet 13px labels over a hairline, hairlines
  between rows, the first column in line with the text. A reference table (four columns or more) keeps its
  first column in place while the others scroll.
- **Callouts** are a soft tint without an edge.
- **The columns beside an article** have no rules. In the sidebar the names stand on the nav's left edge and the
  current page's plain grey fill hangs out past it; group titles are quiet. "On this page" has a dark title with an icon, and marks the section
  being read with the same fill, which slides along as the page scrolls.
- **An article ends** with the previous and the next page on plain ground, then the links to its source as
  quiet text, without a rule or icons.
- **A touch of liquid glass**, on floating and layered surfaces only: the nav
  bar, the copy buttons and badges get a
  translucent fill (`--glass-fill`), a lit rim (`--glass-edge`: top light,
  bottom dark) and backdrop blur where content passes under them, with an
  opaque fallback. Cards and reading surfaces stay calm.
- **The nav bar is flat.** At the top of a page it has no ground; once scrolled
  it is frosted, with one hairline under it. Its pills are glass: a
  thin line, light along the rim and a little shade inside, the same recipe on
  light and dark. Neither the bar nor a pill casts a shadow.
- **The home page's pictures of apps** (`features.css`) are each an app of its own, with its own colours, type
  and controls, since an interface made with NSH looks the way its maker wants. They share proportions and
  finish, not a look, and hold the app's real content. No illustrated scenes: the chat's answer has a flat chart of
  the sunrise. Most of what floats is solid (`.f-raised`); glass is on the chat, the album's buttons and the market's tab bar.
  Green marks one or two things in a picture, not all of it. The components switch between three looks, to show
  that the look is the app's. The chart embedded in another app lies on that app's own plane, with a dashed
  line round it and no shadow. The menu is a phone's: it rises from the bottom, with a line between groups only.
- Diagrams are never upscaled (at most their 880px viewBox width, centred);
  in docs they scroll inside `.diagram-scroll` rather than shrink below
  640px.
- Radii: cards 16px, insets 12px, controls 10px.
- The nav and the footer show the rendered logo (`Logo.astro`), cut to its arch from
  `public/brand/nsh-logo-on-*.png` as `src/home/mark-*.webp`; in the nav it is 28px beside a 16px name.
- The logo as SVG (`public/logo.svg`) is the banners' mark:
  the shell as a lit citrus tube holding a bead, drawn in SVG layers that
  hold at favicon size. The favicon (`favicon.svg`) is the
  mark on a transparent background, its colours switching with
  `prefers-color-scheme` inside the SVG; `apple-touch-icon.png` and
  `icon-512.png` are `nsh-logo-on-light-opaque.png` made smaller. Link cards
  show them beside the site's name, so they are always the logo, never the app
  icon: the green tile (`public/brand/nsh-app-icon-*.png`) is for apps such as
  the gallery.
- The brand page (`/brand`, linked from the footer): the logo, solid logos,
  app icons, README banners, social previews and link preview, downloadable
  from `public/brand/`.
- The link preview (`public/og-image.png`, 1200×630, `og:image` and the
  large Twitter card on every page) is the mark as a lit citrus tube inside
  seven glass arches, rendered with NSH's own `<Shader>` on a soft grey-green
  wash, with the name, slogan and platforms in Figtree.

## The mark

The mark, where the design language starts. The files to use are in
`public/brand/`, shown on the brand page. Their source is in `design/`, which
the build does not publish: open `design/index.html` in a browser to see the
marks drawn by `design/mark.js`.

- **Shape.** The logo's own silhouette, unchanged: one unbroken glass arch
  over a bead. In the logo the arch is never cut, coloured in parts or
  filled with objects.
- **Light comes from the upper left**, everywhere. The left shoulder is the
  brightest place, and the colour deepens downward, alike in both legs: neither
  side may look heavier. Highlights sit only at the upper left, are gradients rather than flat white, and stop short of the
  outline, which stays clean and closed.
- **On light** (`design/nsh-mark-light.png`): the arch is solid, in a deep, rich
  green that stays clear on white without glaring, with a black glass bead. Its bright greens are
  a small step less bright than on dark (0.05 of OKLCH lightness, `calm` in `design/mark.js`), in the same hue. Pale green light falls through the arch onto the ground,
  short and close, so the mark stays centred; the bead's own shadow is a
  neutral grey. No dark or grey shadow around the arch.
- **On dark** (`design/nsh-mark-dark.png`): the arch is the same green at its
  full brightness, with no cast light; the bead is white glass that lets a
  little of the ground through.
- **The bead contrasts with the arch**, in the logo, in lightness, never in another hue and
  never in the arch's green. What it reflects is the arch, seen from the
  light's side and blurred, fading out to the right. Two things it must not
  become: an eye (a closed ring around a dark core) or a dent (a dark middle
  in the white bead, which should look raised).
- **Small sizes and one colour.** Below about 24px glass turns to noise, so
  `nsh-logo-on-light.svg` and `-on-dark.svg` draw the same glass in a few
  plain layers. `nsh-logo-solid-black.svg` and `-white.svg` are the shape in
  one flat ink.

Two glass materials (`design/glass-materials.png`), for surfaces and
illustrations, not for the logo. They are glass first: even all the way
through and in their own colour, without green in the arch or the bead.

- **Clear**: the body is transparent and shows only the ground behind it; a
  neutral wall and its lines of light carry the shape.
- **White**: white throughout, with a faint cool wall. Its bead is white too
  and mirrors a white arch.

Variants (`design/mark-variants.png`) say something the logo does not, with
the same glass, light and proportions. They never stand in for the logo:

- **Progress**: the brand's green light inside a stretch of clear glass. It is
  light, not paint: the glass keeps its wall, lines and highlights unbroken,
  and the light is strongest in the middle of the tube and thins out slowly
  toward the wall and along the arch.
- **Not an alert.** A stretch of red light in clear glass looks like blood in
  a tube. Alerts use the status colours in their own components.
- **Colours** (`design/mark-colours.png`): red, yellow, blue, sky and violet,
  beside the brand's green. The whole arch is one colour, clear and bright,
  never dark or muddy. The values are `COLOURS` in `design/mark.js`.
- **Rainbow**: for many-coloured moments. The colours follow the rainbow's
  order along the arch and blend into each other; there are no blocks, seams
  or dividers.
- In the colours and the rainbow the bead is plain white glass, on light and
  dark alike, with no colour reflected in it: the arch has colour enough.
- **Mascot**: the bead becomes two eyes, large black glass pupils with a
  bright highlight and a small second one. Enough white shows, as a crescent
  on one side, to read as eyes, and no more, or they stare. Both look the
  same way.

## The crystal tube

Where the mark's design comes from, and the source for new illustrations,
progress and decoration. The arch is a crystal tube. The glass arc that closes
the home page is the same tube as a spirit level, and the green is the liquid
inside it. Open `design/crystal-tube.html` in a browser to see the liquids
move; it is a study of the direction, not finished artwork.

- **What moves is liquid; what is at rest is glass.** New ideas start from how
  a liquid flows, settles, fills or finds its level. A change of shape is
  glass hardening: the colour calms down until one smooth, clear piece is
  left, never cut facets or a pattern.
- **One tube, many liquids.** Colour carries a character, not decoration:

  | Liquid | Behaves like | Suits |
  |---|---|---|
  | Green | a spirit level, coming back to balance | the brand, stability, alignment |
  | Honey | thick and slow, filling up | loading, downloads, what builds up |
  | Red | a thermometer, rising and falling | load, limits, reminders |
  | Blue | a laboratory line, running through the tube | transfer, sync, messages |
  | Several, in segments | parts of one arc, as in the memory arcs | shares, make-up, comparison |

- Liquids are clear and bright, lit from the upper left like the mark. Red is
  a fresh, light red in a narrow bore, never deep or spreading.
- One idea to a picture. The tube stays simple and round, without lines,
  scales or marks drawn across it. No vessels that look like laboratory ware,
  no animals, and no extra light cast under the logo.
- It is for the brand and for key moments. Everyday controls stay flat (see
  [Controls](#controls)), and alerts keep the status colours.

## Controls

Controls are simple. Buttons have one edge and one light; switches, checkboxes,
radios and toggles are flat; a selected row or a toggle that is on is plain
grey. Fields keep their border on hover, and pressing never shrinks a control.
The keyboard's focus is one thin line, never a halo. A segmented control has one
thumb that slides to the choice, its leading edge first, so it stretches like a drop.
The search panel is opaque: its field is the panel's first row, without a box or a
ring, and while it is empty a few places to start stand under it.
Layered glass is for the large calls to action only.

Every control is a component of `src/components/ui/`, after shadcn/ui:
`Button` (variants `default` — the citrus primary —, `secondary` — raised —,
`outline`, `ghost`, `destructive`, `link`; sizes `xs`, `sm`, `default`, `lg`
and the square `icon-*`), `ButtonGroup`, `Input` (with an `icon` slot, an
input group), `Label`, `Select` (a trigger like an input and a listbox popup,
driven by `src/lib/ui/select.ts`), `Badge`, `Toggle`, `ToggleGroup` /
`ToggleGroupItem` (variant `segmented` for switches between views, `outline`
with `spacing` for filter chips, `count` for a quiet number), `TabsList` /
`TabsTrigger`. As shadcn's components do, they mark their parts with
`data-slot` and their look with `data-variant` / `data-size`, and their state
is ARIA (`aria-pressed`, `aria-checked`, `aria-selected`, `aria-expanded`):
the look is one file, `src/styles/ui.css`, shadcn's class lists applied to
those selectors, with shadcn's tokens (`primary`, `secondary`, `accent`,
`muted`, `border`, `input`, `ring`, ...) mapped onto the gallery's theme and
the surfaces given its finishes (raised, hover, pressed, the citrus `light`,
field, track, menu). HTML written as a string (`src/lib/demo.js`,
`src/lib/remark-code-tabs.js`, buttons a script adds) uses the same
attributes. A page never styles a control itself: it places it (margins,
widths) and picks a variant; a new kind of control is a new component.

## Typography

The platform font (SF Pro, Segoe UI, Roboto; PingFang / Noto Sans SC for
Chinese); `ui-monospace` / SF Mono for code. Base 15px for chrome, 16px (`1rem`)
for article prose (`.doc-content`) and 14px (`0.875rem`) for fenced code blocks
without nested `em` shrinkage. The home page's headings are in Figtree
(`@fontsource-variable/figtree`), the banners' face, the site's one webfont.

- The home page's name: `clamp(3.4rem, 8.1vw, 7.25rem)`, weight 500, tracking
  −0.035em; the slogan is scaled to exactly the name's width, ink to ink.
  It is the text color and still: in the
  hero, green belongs to the logo and the primary button.
- A page's title (`.page-head h1`): `clamp(2.4rem, 4.6vw, 3.6rem)`, weight
  600, tracking −0.03em.
- Section heading: `clamp(2rem, 4vw, 3.25rem)`, weight 600.
- Labels are sentence case in the text face: sidebar groups, "On this page",
  footer columns, table heads. No uppercase, no wide tracking, no kicker over
  a title, except a docs page's group, which says where the page is. Mono is
  for code, commands and file names.
- A figure's unit is a step smaller and muted (`120 FPS`). Columns of numbers
  are tabular and end-aligned under their heads; an empty cell is `—`.
- Links and facts side by side are spaced apart, not joined with `·`.
- Negative and wide tracking are for Latin only: `html[lang^="zh"]` resets
  them.
- Chinese headings set their punctuation at half width (`halt`); page titles,
  display headings and short leads break only between words and after
  punctuation (`keep-all`), article section headings break normally;
  Chinese paragraphs avoid a one-character last line (`text-wrap-style:
  pretty`). These rules live in `global.css`, except the home page's section headings,
  which `Home.astro` adds to `keep-all`.
  Punctuation touching inline code is set by `src/lib/rehype-cjk-punctuation.js`.
- Chinese headings, titles and kickers never end with "。" (body sentences
  keep it); English headlines keep their full stop where the component's
  other headlines have one.

## Layout

- Page width 1280px, gutter 1.5rem (1rem under 640px). Nav, hero, bands and
  footer share the same left edge.
- Home bands are full-bleed sections separated only by a hairline
  (`border-top`), content in `.band__inner`. A band's title and lead stand in
  two columns (`.head--wide`), stacked on narrow screens.
- The footer groups its links in three columns (Learn, Project, Community)
  beside the logo, the licences on a row under a hairline.
- On a phone the home page's tables show every column without scrolling.
- Docs: sidebar (232px) · article (prose capped at 46rem) · "On this page"
  (208px). The TOC hides under 1180px; under 960px the sidebar becomes a
  sticky bar naming the section and page, opening a drop-down list; under
  860px the section links move behind the burger.
- Grid columns use `minmax(0, 1fr)`; check phone widths for horizontal
  overflow (the page's `scrollWidth` must equal the viewport).

## The hero

The home hero is the banners' composition drawn live: the name, the citrus
slogan, the lead and actions, then the 8 platforms in one evenly spaced row,
TUI and GPUI a size smaller after a thin slash (four by two on narrow screens). The ground is the site's `--background` in
dark and `#f8f9fa` in light (`--hero-ground`); a soft wash of it behind the copy
keeps the halftone clear of the text on wide screens.

`HeroArches.astro` draws the mark with a fragment shader (WebGL, one pass):
eight glass arches around a lit citrus tube holding a bead, over a halftone
field. The bead is the app, the tube the engine, each arch a platform, inner
to outer in the order of the platform names beside it. Hovering or focusing a
name lights its arch and names its stack; hovering an arch does the same. On
load one ripple runs outward through the arches. Light slides slowly over the
glass. It draws at 30 FPS, pauses off screen and in hidden tabs, draws still
frames with reduced motion, never takes pointer events itself, and without
WebGL the hero is its copy. On narrow screens the arch sits under the copy,
in the room `--arch-room` keeps.

## Demo frames

- Demos (`demos/*.tsx`), the home page's live frames and the playground follow the
  page's theme: the player starts with `?theme=` and gets a message on every
  change (`themeDemos` in `src/lib/demo-client.ts`), and demos read their
  colours from `demos/palette.ts`, an adapter of `examples/nsh-gallery-ui`, inside JSX. Its palette reads the
  shared theme's tokens, so it switches live. The playground includes the shared modules in isolated scopes and
  applies their `theme.json` before the first render. `demos/nsh.json` references that same file for normal builds.
- A demo is shown in a **frame** (`.phone`, `frameBar()` in
  `src/lib/demo.js`): a card with the card finish, a slim bar (an icon tile,
  the file name, a "Live" badge) and the app on an inset surface, no device
  chrome. The app renders at its real 390×844 points and the frame is
  scaled with `--phone-scale`, so the app's own layout never reflows.
- The demo panel's bar carries the file name and "Open in new tab"; the stage
  is a faint 24px blueprint grid. Wide panels show the frame and source side
  by side (a container query on `.demo`); narrow ones switch with a segmented
  control. View switching lives in the panel's bar, never inside the frame.
- Code shown as "a file you wrote" uses the macOS window frame
  (`.code-window`): traffic lights, centred title.

## Effects

`/effects` is a wall of pictures, and `/effects/<id>` one effect on a big
stage. Both follow the reader's theme as every page does; an effect keeps the
ground it was made on, inside its tile or its stage.

- The wall opens with the inner pages' head, a title and one line, then rows
  20px apart of a big tile, two thirds wide, and a tall one, by turns on the
  left and on the right (`src/lib/mosaic.ts`). A last one that is alone has the
  row to itself. Outer edges are flush and rows end together. Every picture is
  made in its tile's shape, so none is cut. A phone shows one below the other.
  There are few effects, chosen: no filter.
- A tile shows one thing, large and centred, with quiet space round it: no whole
  screens, lists or small text. It is a still, taken in the middle of the
  action. A short silent loop plays while it is pointed at or focused, and on
  touch in the tile nearest the middle; reduced motion and data saving keep the
  still. The player never runs in a tile. Its hairline lies over the picture,
  so one of the page's own tone keeps its shape.
- The name stands under the picture, with how it is made in grey at the right.
  Nothing is written over the picture.
- The stage's height follows the screen, not the demo, with the effect's name
  in view below it. An effect in the style of a website or desktop app
  (`stage: 'wide'`) fills it, unframed. One in the style of a phone app
  (`stage: 'phone'`) runs in a plain, drawn phone of 390 by 844 points,
  scaled to fit; on a phone's screen it fills the stage without the frame.
- Whose work an effect goes back to stands right under its name, linked:
  "Inspired by". The idea may be another's, the design is always ours. One
  without a source says "Our own idea." The photographers are named beside the source.
- Until the demo has drawn its first frame, shaders included, a still covers
  it, sharp and whole, then fades out in 200ms (at once with reduced motion).
  Where the player is still on its way, the tile's loop plays on over it in the
  stage until then, unless its shape is another than the stage's and words would be cut off. After about a second "Loading the effect…" stands at the
  stage's foot, small, with a dot that breathes, and is spoken once; on a fast
  line it never shows. No bar, no percentage.
  In the phone frame it is the demo's own first screen; elsewhere the tile's
  still, or, where the tile shows the demo at another size, one of its own
  openings, by the shape of the stage: wide, tall or between, and where the demo
  is laid out differently there, a low phone and one on its side. Nothing
  changes its size or place as the demo appears. Without JavaScript it stays.
- An effect opens out of its tile, at the press: the picture grows into the stage
  in 340ms, `cubic-bezier(.2, 0, 0, 1)`, whatever the network does, and has gone
  over into the stage's own after 110ms; everything else fades in 180ms. When the
  page is late the picture stands in its place, with the same line. Back is the
  same way, into the tile, at the place the reader left. The tiles below the
  source move the same way; Previous and Next cross over in place, in 180ms. The
  demo starts when nothing moves any more. A pressed tile gives a little. With
  reduced motion the pages only fade, in 120ms.

## Motion

Entrances: `rise` 620ms `cubic-bezier(.16, 1, .3, 1)`, staggered 70ms,
inside `prefers-reduced-motion: no-preference`. The live dot pulses slowly
(2.4s). Nothing conveys meaning through motion alone.

Changing the theme with the switch crosses the whole page over in one 200ms
fade (`src/lib/theme-change.ts`, a view transition); the controls' own
transitions rest meanwhile. With reduced motion, and when the system's own
theme changes, the theme just changes.

## Content

- English and Chinese pages are written together; same file names, same
  `order` and `demo` (`tests/content.test.ts`).
- Home copy is `src/home/en.json` and `src/home/zh-CN.json`, the same keys in
  both (`tests/home.test.ts`); numbers, commands and code stay in
  `src/components/Home.astro`, the same in every language. Section names and
  blurbs are in `src/lib/sections.ts`.
- The licence is Apache-2.0; no version number is shown anywhere.
