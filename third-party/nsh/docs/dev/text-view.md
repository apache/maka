# TextView

`TextView` (`nsh/base`, `crates/nsh-base/src/text_view/`) shows a document of Markdown, HTML or the app's own blocks
with the primitives: texts with spans, views, scroll views and images. It is the port of gpui-kit's `TextView`, made
for the replies of AI models in chat UIs: Markdown that streams in chunk by chunk, with code, tables, formulas and the
app's own syntax (mentions, charts, callouts). It owns behavior (parsing, links, disclosures, accessibility) and,
unlike the other `nsh/base` components, has a default reading typography (the one exception to "No styles in NSH"),
colored with the theme's tokens; the app restyles each part over it.

| File | What |
|---|---|
| `view.rs` | The component: `TextViewProps`, `TextViewEvent` (`LinkPress`), `TextViewMath`, `CodeHighlighter` (context); the blocks made with primitives (`Cx`) |
| `document.rs` | The document model (`Document`, `Block`, `Inline`, `CodeBlock`, `Table`, `Image`, `CustomNode`, ...): serde data, JSON in JS, its TypeScript declarations (`TextViewDocument`, `TextViewBlock`, ...) |
| `parts.rs` | The parts the app styles: one `parts!` list makes `TextViewClasses`, `TextViewStyles` (each a `PartStyle`, a `Style` declared `StyleProp<TextStyle>`, since most parts are texts) and `TextViewPart`; `TextViewParts` (context): typed `StyleRefinement` functions by part for Rust views |
| `extension.rs` | `MarkdownOptions`, `MarkdownExtension` (declared syntax), `MarkdownPlugin` / `MarkdownPlugins` (Rust), `Parser` |
| `markdown/` | Markdown into the model (markdown-rs's mdast); `incremental.rs`: a text that grew at its end read from where it can still change ("Streaming"); `container.rs`: `:::` containers, split out before parsing (markdown-rs has no such syntax); `streaming.rs`: streaming repair; `cjk.rs`: emphasis beside CJK text read as the CJK-friendly amendment to CommonMark reads it (`**涨幅：**5%` is bold), which markdown-rs does not; `autolink.rs`: bare URLs end where CJK text or a curly quote starts (`https://example.com。下一句` links only the URL); `offsets.rs`: what is inserted before parsing taken out of the tree again, so positions (and a plugin's `ParseContext::source`) are the text given; `latex.rs`: TeX's `\(…\)` and `\[…\]` read as formulas, escaped brackets that hold a reference number or CJK words (`\[1\]\[3\]`) kept as text |
| `html/` | HTML into the model (html5ever, as a reader mode reads a page); `ELEMENTS`: HTML's element names, outside which a tag in Markdown is text (`<US tech>`) |
| `tex_text.rs` | A formula's TeX as plain text, which a terminal shows when the app has no `renderMath` |
| `common.rs` | What both parsers share: `pattern` extensions on inline content, headings' anchors |
| `math.rs` | Formulas without a `renderMath`: RaTeX's parse and layout, drawn on a canvas with the KaTeX fonts (`fonts/katex.pack.zst`; embedded, or fetched on the web: "Formulas on the web"); feature `math`, which the platforms turn on |
| `formula.rs` | What the view calls: `math.rs` directly on native, and on the web once its side module and fonts arrived |

## How it works

- **Parsed in Rust, once per change.** One `computed` reads `markdown`, else `html`, else `document`, with `options`,
  `extensions` and the `MarkdownPlugins` of the context, into a document. JS only passes strings (or the `document`
  JSON); parsing never runs in QuickJS. The `Parser` is public, so Rust code reads documents without a view. Markdown
  that grew at its end is read from where it can still change ("Reading only what can change", below); the view
  holds its blocks shared (`Parsed`, `SharedBlock`: an `Rc` each), so the document's and the rows' comparisons are
  of pointers for the blocks kept.
  Markdown is read to a depth (32 levels of blocks and inline content): what lies deeper is its text, gathered without
  recursion, and markdown-rs's tree, as deep as the input nests, is dropped without it (`mdast_tree.rs`, which
  `RichEditor`'s Markdown format uses too), so a reply of thousands of nested quotes or lists cannot run the stack
  out. Containers (`:::`) nest to the same depth, and a line of a tag that is text, whose rest is parsed again, goes
  on from the depth it is at. Both read through `mdast_parse.rs`: markdown-rs ends a block left open in a list item (fenced code, math, an
  HTML comment) one line late and panics when a list of another kind starts there, so the text is split before that
  line and read in parts. Front matter that nothing closes, which makes markdown-rs lose or panic on the lists and
  quotes after it, is read as Markdown. A text it still panics on is shown as its source by `TextView` and an error of
  `RichEditor`'s `setContent` (on the web a panic ends the app). Streaming repair removes trailing marker runs (`a * * *`) in a loop for the same reason.
- **Blocks are rows of an `Each`, keyed by position and kind** (`BlockKey`, avoiding heap allocations for built-in blocks). A streamed reply grows at its
  end: the blocks before it parse to equal values and keep their nodes, the block being written keeps its row (same
  position, same kind) and only that row is made again. A block that changes kind mid-stream (a paragraph becoming a
  table once its delimiter row arrives) gets a new row. A row's item (`Row`) is its block (shared), its position,
  what comes before it (a heading's room above it) and whether it is the last (the caret's), so a row hears of a
  change through its own item alone and an update runs no memo per row. A row's root is a view only because an `Each`
  keeps rows by their root's key; it passes its position on (`Element::__pass_position`), as do the views `block` wraps
  a block in (the caret's line, a terminal's blank row), so a part's `first:` / `last:` read the block's place among
  the blocks, as they do inside a quote. Footnotes follow the blocks in one region of
  their own.
- **Built on `Text`** (`text.md`): every paragraph, heading, table cell and code block is one native text
  block, so wrapping, font scale, selection, span backgrounds (inline code), pressable
  spans (links) and inline attachments (images, inline custom nodes, the caret) are the text element's, with nothing of
  `TextView`'s own; the website page links to the Text page for them rather than describing them again.
- **Each block is made with primitives** (`Cx::block`): a paragraph or heading is one `text` whose children are spans
  (`Inline` → nested texts, inline images, slots), lists are rows of a marker text and a column, code blocks a column
  with floating actions and a horizontal `scroll`, tables one grid in a horizontal `scroll` (below), disclosures a
  pressable summary and an `If`. With `selectable`, every content text carries `userSelect: "text"` (`.select_text()`)
  and the root is a selectable view (`Element::selectable`), so one selection runs across the blocks, and inside a
  selectable view on into the texts around the view ("Selectable views" in `text.md`). Generated document chrome — list
  markers (`listMarker`, also `pointerEvents: "none"` on non-terminal targets so drags across the indent start on the
  item), task boxes (`taskMarker`), alert icons (`alertIcon`), disclosure triangles (`summaryMarker`), footnote numbers
  (`footnoteLabel`), code block and table action bars (`codeBlockHeader`, `renderTableActions`), and terminal borders /
  rules — carries `userSelect: "none"` (`Cx::chrome`, applied before part styles so apps can still override it), keeping
  selections, copies and `selectedText` aligned with `Document::plain_text()`.
- **Long, settled lists** (`Cx::deferred_list`): always on, no prop. A top-level list with at least 96 items in a
  view that is not streaming starts each run of 16 plain paragraph items as a single selectable text, laid out with
  the rows' indent and the gaps between them so showing the rows moves little. A one-cell list in the parent
  viewport's overscan asks for the original rows at the next frame (not in the render). Which runs a row has shown
  is kept by the row (`ShownRuns`, made in the row's scope), so a render of it again (a prop, a theme) keeps them.
  First and last items are always present as selection endpoints. Links, controls, attachments and nested blocks are
  made eagerly in their runs; a streaming caret, classes or part styles that can change what a selection copies use
  the ordinary list. Terminal and streaming views use the ordinary list too.
- **Tables** (`Cx::table`) lay out as gpui-kit's: columns fit their content when there is room, shrink (their cells
  wrapping) down to a floor per column when the view is narrower, and below the floors the table scrolls horizontally
  (`tableScroll`; `tableScrollbar` hides its indicator, as `codeBlockScrollbar` a code block's). The cells are one CSS grid, so columns line up across rows: each column is a `minmax(<floor>,
  auto)` track (the spare width is shared out as CSS shares it among `auto` tracks), and the grid is `w-full` with
  the floors' sum as its `min-width`, so past the floors it is wider than the scroll view. The grid is the part
  `tableGrid`: it draws the table's top and left lines, each cell its right and bottom ones, so no line is drawn
  twice and an app's frame goes on the grid. Taffy has no
  `display: contents` and text has no min-content (longest word) measure, so the floor is computed in the component
  (`column_floor`): about half the column's widest line, estimated from the cells' text (wide characters an em, the
  rest about half), clamped to 10–30 rem, or the whole line plus 2 rem for padding when that is narrower. A row is a
  view behind its cells (`row_start`, `col_span_full`, before them in the grid), so `tableRow` / `tableHead` draw
  backgrounds and borders; their text styles do not reach the cells, which are siblings (`tableCell` /
  `tableHeaderCell` take them).
- **The caret slot** (`streamingCaret`, `streaming_caret`, `Option<Slot>`) is placed inline at the end of the last text of the last block
  (descending into quotes, lists and custom nodes' content; after the code of a code block; a table's last cell), else
  on a line of its own after the last block (a rule, a render function's content, an image-only list item or table
  cell), so it follows the text as it streams. Incremental streaming tables and lists keep their row and item caches
  with a caret: the current tail cell or item owns it, a row that stops being the tail releases it, and a tail with no
  text at its end uses the same after-block fallback as the general renderer.
- **Static functions** (`#[module] impl TextView`, synchronous): `TextView.parse(markdown, options?, extensions?)`,
  `TextView.parseHtml(html, extensions?)` and `TextView.plainText(document)` (`Document::plain_text`: what copying a
  whole reply gives); in Rust the same associated functions. The document types stay under `nsh_base::text_view`
  (short names such as `Block` and `Image` would clash at the crate root); their TS names are `TextView*`.
- **Render functions** (`Option<Renderer<T>>` props, `docs/dev/components.md`) put the app's content in place of a part
  (`renderCodeBlock`, `renderMath`, `renderImage`, `renderCustom`) or beside it (`renderCodeBlockAction`, the icon of an
  app's action in `codeBlockActions`, `renderTableActions` above a table). Code block actions are `TextView`'s ghost
  buttons (24 pt, a background while hovered or pressed); `copy` is built in (the clipboard, then a check that springs
  in and fades back after 1.6 s); a press reports `onCodeBlockAction`. Each render has a key of the block's position (`code:3`,
  `math:2.0.1`, ...); content rendered for a key stays while the value is equal, so a streamed reply renders the app's
  code blocks again only while they are being written.
- **Formulas are typeset** when the app gives no `renderMath` (`math.rs`): parsed and laid out by RaTeX (KaTeX's
  parser and layout in Rust), drawn natively in the text's size and color; TeX it rejects shows as its source.
- **Links report presses**: `onLinkPress({ url })`; a heading's anchor is `#<slug>` (GitHub's slugs, `common.rs`), a
  footnote reference `#footnote-<label>`. By default nothing opens a URL: the app decides. `links="open"`
  (`TextViewLinks::Open`, opt-in) also opens a link with a scheme after reporting it (`nsh_core::element::open_url`,
  under the `openUrl` capability and the embedding app's URL handler), never an anchor (`#…`): `Cx::link_press`.
  Each link (and footnote reference) is a pressable span, so it is a stop of the keyboard focus where the platform
  walks links (`elements.md` "Keyboard focus": `TextLink::focus_stop`): Tab reaches it, Return presses it, and the
  press goes through `onLinkPress` and `links` as a pointer's does. Every link (a URL, a path, an `#anchor`) holds a
  hint overlay of `nsh-base`'s `link_hint` (outside a terminal): its title over its destination below the pointer
  resting on it, on the desktops (`elements.md` "A link's hint"). One overlay per link: a document with many links has
  as many (shown natively only while one is up). HTML `<a href title>` and Markdown links (inline, reference,
  autolinks) all become `Inline::Link`, where the hint is made; a link holds no link (GFM): a bare URL in a link's
  text (`[https://a.dev](https://b.dev)`) stays text of the outer link. An image in a link carries the same hint (the link's
  URL and title, `Cx::link`) as its tooltip, anchored to the image that takes the link's press (below it), or to the
  view around an app's `renderImage` element.
- **Custom images** outside links keep their alt text and `ImagePress` action as an image button unless the
  renderer supplies controls. The core checks the rendered subtree in `core/relations.rs` before sending view
  props, including when JS fills the renderer later. While controls are present the wrapper still handles pointer
  presses but has no role, label or focus stop of its own.

## Parts and their default styles

The defaults are a reading typography modeled on Allsum's documents (the constants and `Heading` at the end of
`view.rs`), its sizes in points: text 15 in 25.5 lines (1.7), blocks 11.25 apart (0.75 em); headings semibold, 27 /
20 / 17 / 15 with lines of 1.25 (level 1) or 1.35 and letter spacing of -0.02 em (level 1) or -0.012 em, with room
above them after a block (1.1 / 1.6 / 1.4 em, 0.6 em after a heading, none first: their top margin less the gap,
from `Before`, which the top level's rows keep as a memo); strong text semibold; links underlined 1 pt at 40 % of
their color, at the platform's automatic underline position (or an offset an ancestor sets, which links inherit;
the `Link` part's own wins); `<mark>` on a rounded yellow (a marker's,
`HIGHLIGHT`); text styles (`textStyle`) in the document's color, as given in both appearances, which the app's
`textStyle` part overrides (its own colors in dark appearance, say);
code, keys and TeX at 13 in the theme's `font-mono` (else the system's `monospace`) on a faint rounded
background (spans have no padding); lists indented 1.4 em, their markers (`•`, `◦`, `▪` by depth, or numbers) right-aligned against the content in
the indent (so `10.` reaches further left and the items stay in line), items 0.25 em apart, tasks a
15 pt box drawn as a view (filled with a `✓` when done, the item's text then muted and struck); quotes a 2 pt line at
their side (the text's color at 15 %, as rules), their text softer; alerts a tinted, bordered box (radius 8, padding 12 / 16) with a ring icon (`alertIcon`);
code blocks a bordered, rounded box (padding 14 / 16 on the code, inside its scroll view, 13 in 20.8 lines) with the app's actions floating over the
top right corner (no language label, no row kept for them); tables at 14 in lines of 1.55, cells padded 8 / 12 with 1 pt lines
(each cell its right and bottom ones, the grid the top and left ones), the header row on `muted` with
13 pt muted text; a rule 1 pt with 1.6 em above and below; images rounded 8; footnotes at 13, muted. Colors are
shadcn/ui's tokens of the theme (`nsh_base::theme()`: `foreground`, `muted-foreground`, `border`, `muted`, `primary`
for links and footnote references), read in bindings, so a theme or the appearance changes them natively; alerts
take GitHub's alert colors (note blue, tip green, important violet, warning amber, light and dark), a caution the
theme's `destructive`. Everything is the
app's to override: `classes` (Tailwind, applied after the part's own styles, so they win) and `styles` (inline, over
the classes), by part, and `class` / `style` on the root, whose text styles every part inherits (the root's defaults
are the text's size, line height and color). The root is also the part `root` (its `styles.root` is typed
`StyleProp<TextStyle>`, which the component's own `style`, a `ViewStyle`, is not). Line heights are points, not
multiples (typed styles have no multiple yet): an app that changes a part's size sets its line height too, as
Tailwind's `text-*` classes do. A node with several parts (`heading` then `heading2`; `blockquote`, `alert`, `alertNote`; `listMarker`,
`taskMarker`, `taskMarkerChecked`; `tableRow`, `tableHead`; `tableCell`, `tableHeaderCell`) gets their classes in that
order and their styles merged, later parts winning. The full list is `parts.rs`; a new part is one line of `parts!`.
Rust views also style parts with typed styles: `provide_context(TextViewParts::new().part(TextViewPart::Code, |s| ..))`
refines a part's `StyleRefinement` (theme colors stay adaptive) before the app's `classes` and `styles` apply.

## Annotated code

A document's `CodeBlock` can carry `id` (the app's, handed back with its actions in `onCodeBlockAction`), `content`
(the code as inline content: the app's annotations) and `wrap` (fit the code to the view instead of scrolling it
sideways; default false). `content` shows in place of the highlighted code only when its plain text is `code`, so
what shows, what is selected and what copying takes stay the same text; other content is ignored with a warning
(`view.rs` `annotated`). Annotations are ordinary inlines: emphasis, highlights, or custom nodes without
`renderCustom`, shown as their content in the `custom` part, so they wrap and select with the code.

## Syntax highlighting

Code blocks are highlighted by a `CodeHighlighter`: a function from a `CodeBlock` to `(Range<usize>, StyleRefinement)`
pairs, byte ranges in order; `TextView` turns them into spans of the code block's text, skipping ranges out of order,
overlapping or off a character boundary, and keeps its header, actions, scroll view and parts. Which one, first to
last: the app's `renderCodeBlock` (TS and Rust: the whole block is the app's), the app's `CodeHighlighter`
(`provide_context`, Rust: `tree-sitter`, a theme of its own, ...), the built-in one.

The built-in highlighter (`highlight.rs`, on the tokens, palette and syntaxes of `syntax.rs`, which the `Editor` shares; `nsh-base`'s feature `highlight`, on by default) is syntect 5 with pure-Rust
regexes on the web (`regex-fancy`; no C there) and Oniguruma's on the native runtimes (`regex-onig`: its regexes
compile about 20 times faster and match 3 to 4 times faster; syntect takes it when both are on), and two-face's syntaxes (bat's set: syntect's own
plus TypeScript / TSX, TOML, Dockerfile, ...). A block's language is found by extension or name, case-insensitive
(`ts`, `tsx`, `rs`, `py`, `sh`, `yml`, `md`, `Rust`, ...) plus the other names fences use (`jsx`, `shell`, `golang`,
`c++`, `csharp`, `jsonc`, ...), mostly highlight.js's; a whole info string that names none (`ts title="a.ts"`,
`rust,ignore`, as a `RichEditor` block's `language` can hold) is read by its first word. No language, `text` or one
syntect does not know leaves the block plain.

Colors: Allsum's reading palette (its `--hl-*` tokens, light and dark). TextMate scopes map to its kinds of token in code
(`token()`), not through syntect themes: one parse gives one range list whose colors are `AdaptiveColor`s, so both
appearances come from it and an appearance change re-highlights nothing; what maps to nothing keeps the code's own
color (the `codeBlockCode` part's).

| Token | Light / dark | Scopes |
|---|---|---|
| comment (italic) | `#6e7781` / `#7d7a72` | `comment` |
| keyword | `#8250df` / `#c4a7ff` | `keyword`, `storage`, operators that are words (`as`, `typeof`; symbols stay plain), declaring `storage.type` (`fn`, `let`, `class`), headings (`markup.heading`, `entity.name.section`) |
| string | `#116329` / `#9fd68a` | `string`, regular expressions, escapes, `markup.inserted` |
| number | `#953800` / `#f5b27a` | `constant` (numbers, literals such as `true` / `null`, other constants), `support.constant`, `variable.other.constant` |
| title | `#0550ae` / `#82b8ff` | `entity.name` (function and class names), `entity.other.inherited-class`, `support.function` / `.class`, `variable.function` |
| attr | `#7d4e00` / `#f0c674` | attribute names, parameters, `self` / `this` (`variable.language`), properties and members, object / mapping keys, YAML / TOML keys, shell variables |
| built | `#0a7285` / `#6fd3d8` | `support.function.builtin`, `support.macro` (`println!`), `support.type`, type `storage.type` (`f32`, `int`), `entity.name.tag` |
| deletion | `#cf222e` / `#f87171` | `markup.deleted` |

Markdown's `markup.bold` / `markup.italic` are bold / italic; everything else (punctuation, plain identifiers, operator
symbols) keeps the code's own color. The kinds and what they cover are Allsum's mapping of highlight.js's classes onto
its `--hl-*` tokens (allsum-io `web/src/tokens.css`, `web/src/docs/app.css`).

Some grammars give declarations and types one scope (Rust's `let`, `const` and `f32` are all `storage.type.rust`, `as`
is `keyword.operator.rust`): those settle by their text (`Token::settle`). The website's Shiki themes
(`website/src/light.theme.json` / `dark.theme.json`, `allsum-light` / `allsum-dark`) color the same scopes with the same
palette, so the site's code looks as an app's does. These colors are the one look NSH ships beyond `TextView`'s
typography and the `Editor`'s look, which colors its text with the same tokens (`crate::syntax`, `editor.md`); an app
with its own palette provides its own `CodeHighlighter`.

Cost (release, x86-64, 500 lines of real files, Oniguruma): a fresh block takes 7 ms in Rust, 32 ms in TSX
(TypeScript's grammar is the heaviest), 4 / 6 ms in Python, about 1.5x that for the first block of a language, which
compiles its regexes (with fancy-regex: 22 and 139 ms, 2-3x for the first block); loading the syntaxes takes about a
millisecond more. So the engine thread parses only what is cheap:

- The last 64 blocks are kept (one cache for the process, behind a mutex) with the parser's state at the start of their
  last line, their tokens handed out shared (`Arc`), not copied: a block shown again costs a few µs, and a block that
  grew (an AI reply streaming its code) is parsed only from its last line on (0.08-0.4 ms per line).
- Each syntax's speed (ns per byte) is measured as it parses; a fresh block, or what a block grew by, is parsed on the
  spot only when its expected cost is under 2 ms. A syntax not measured yet, or syntaxes not loaded yet, never are.
- Otherwise the code shows at once (plain, or with the colors of the part it starts with) and is highlighted on a
  blocking thread (`blocking`): the spans are a `dynamic` over a signal that the result sets, so only that text is
  made again, with the same characters (no layout moves). The syntaxes load on that thread too, with the first block
  that has a language. A block that goes away before its colors arrive leaves its tokens in the cache.
- WebAssembly has no threads: there the work is done after the frame that shows the block plain (`next_frame`), so
  the block appears at once but that later frame pays for the parsing.
- The web runtime gets the syntaxes from its page: `nsh-syntaxes.bin`, two-face's dump, next to `nsh.wasm` (the
  build that makes the module copies it from the two-face its workspace resolves, so it matches the module's syntect;
  `nsh package --target web` publishes it as `nsh-syntaxes.<digest>.bin` and names it in the page's `data`). The
  first block with a language asks for it (`syntax::load_async`, `nsh_core::runtime_data`), the page fetches it once
  and every block waiting is highlighted when it arrives. A page that cannot serve it keeps code plain (one warning).
- In a streaming view a top-level code block whose tokens the built-in highlighter has at once keeps its frame
  (actions, scroll view) while its code arrives (`Cx::streaming_code`), as a streaming table keeps its grid. Its code
  is still one text, whose spans are three runs made again on their own (`highlight::CodeParts`): its lines in whole
  256s, then in whole 16s, then the rest. A token streamed in makes again the spans of the last few lines only, the
  run before them every 16 lines and the first every 256 (a run made again is reconciled in place, so its spans that
  stay send nothing). A run is kept while it and every line before it read the same: its tokens are then the same.
  Runs are not an `Each` inside the text: an `Each` in a scroll view makes rows past its first 32 as they come near,
  and culling never reaches into a text. Its actions get the block as it is when pressed. Blocks the app highlights
  or renders, annotated blocks, terminals and blocks whose tokens are not ready yet are made whole on each change.
  `bench_streamed_code` (ignored: `cargo test --release -p nsh-base --lib bench_streamed_code -- --ignored
  --nocapture`) prints the spans made both ways.

`bench_highlight` (ignored: `cargo test --release -p nsh-base bench_highlight -- --ignored --nocapture`) prints these
numbers.

Size: the feature adds 1.2 MB to the web runtime (`--profile web`, 9.65 → 10.86 MB; brotli 2.31 → 3.17 MB) and
1.4 MB to a release `nsh-linux-host` (24.2 → 25.6 MB), mostly the syntaxes. `nsh-base`'s
default features have it; in this workspace the dependency is declared without them and the platforms
(`nsh-platform-*`, the GPUI backend's too) turn it on, so the CLI, the bundler, the engine and the headless test driver
build without syntect. Without the feature, code blocks the app does not highlight are plain.

## Extensions

- **Declared** (`MarkdownExtension`, a `JsObject`: TS apps and Rust alike) turn syntax into `CustomNode`s named by
  the extension, which the app shows with `renderCustom`. One of: `pattern` (a Rust `regex` matched in text outside
  code, links, keys, formulas and other custom nodes; the match is `text`, groups are attributes `"1"`, ... and by
  name; compiled once per thread, `common.rs`, cache bounded at 256 patterns, an invalid one warns once), `language`
  (fenced code of that language; the code is `text`, the rest of the info string `meta`), `tag` (HTML and MDX elements,
  any case; attributes, content parsed as blocks or inline content) or `container` (`:::name[label]{attrs}` …
  `:::`, as `remark-directive`).
- **Rust plugins** (`MarkdownPlugin`) read mdast nodes themselves: `configure` turns on markdown-rs constructs,
  `block` / `inline` read a node (the first plugin returning `Some` wins; `ParseContext` reads children as the parser
  does; `ParseContext::conversion_id` is the same in every callback of one conversion, a `Parser::markdown` call or a
  text a view reads, and new for each), `render` shows a custom node in Rust. A view provides them to every `TextView` below it with
  `provide_context(MarkdownPlugins::new().with(..))`. A plugin's `render` comes before `renderCustom`, which comes
  before the node's content.
- **`MarkdownOptions`**: `math`, `html`, `alerts`, `links`, `images` (default on), `frontmatter`, `mdx`, `streaming` (default off).
  With `mdx`, JSX elements are custom nodes named by their tag and `{expressions}` custom nodes `expression`; raw HTML
  is then text.

## Streaming

With `options.streaming`, `markdown/streaming.rs` repairs the last block of the text before parsing (the blocks before
it are complete; a text ending inside a fenced code or `$$` block needs nothing): emphasis, strong, strikethrough (`**`,
`*`, `__`, `_`, `~~`), inline code and formulas left open are closed in the reverse order they opened, a marker with
nothing after it yet is removed (so is half a formula closer, `\[1\` reads as `\[1\]`, which escaped brackets around a
reference number keep as text), and a closer typed in part (`**bold*`, `~~del~`, `` ``a`b` ``) is completed rather than
followed by a whole one; `[text`, `[text]` at the end and `[text](partial` show as their text, `![alt`, `![alt]` and
`![alt](partial` are removed (a footnote reference and an alert marker stay); an HTML tag being typed
(`<di`, `<a href="x`) is removed; a table's header followed by the start of its delimiter row is completed to a table
(and a lone `-` under it is no heading). A last line not yet ended whose meaning the next characters decide is held
back: a list marker alone, digits that may become one, an item's task box alone (`- [x]`), a heading's `#` markers alone
(an empty heading now), a line of `-` or `=` (an underline now, a rule, an item or text later), a fence's opening line
and the start of its closer; a lone `*` inside a word (`a*b`) is never closed. So a reply never flashes literal `**` or
`[` while the next chunk is on its way. The repair is a `Cow`: text with nothing open is parsed as it is.

### Reading only what can change

A reply streamed in N updates would be parsed N times at a growing length. Each `TextView` keeps what it read of
its `markdown` instead (`markdown/incremental.rs`, `Incremental`: the text, a boundary in it, the blocks before the
boundary and the anchors of their headings): when the next text starts with the last one and `options`, `extensions`
and the plugins are the same, only the text from the boundary on is repaired, rewritten (TeX), parsed and converted,
and the blocks before it are the ones made earlier. With or without `options.streaming`; the document is the one
`Parser::markdown` makes of the whole text, which stays the reference (the module's tests read every prefix of their
documents both ways, in steps of several sizes, and random documents).

Rust apps that edit the `Document` before showing it read their text with a `text_view::MarkdownStream`, which
keeps the same state: `MarkdownStream::new(parser)`, then `stream.update(source)` with the whole text on every change.
It returns an owned `Document`, copying the blocks the stream still holds.

The boundary moves to the start of a line when all of these hold:

- the line before it is blank, and the scans that read lines with a state of their own are there in the state they
  start a text in: the streaming repair's (outside fenced code and `$$`) and the TeX rewrite's (outside fenced
  code). Both report those lines (`repair_tail`, `rewrite_blanks`), so the tail is repaired and rewritten as the end
  of the whole text is;
- the line has ended, shows text and is as written (the repair changed nothing up to its end): what a line means is
  settled when it ends, not while its characters arrive (`#` is a heading, `#a` goes on with the paragraph above);
- in the tail's syntax tree a block of the top level starts on that line and every block before it ends before it,
  so a blank line inside a list, a quote, fenced code, a formula, an HTML block or indented code is no boundary;
- markdown-rs is back in its clean start-of-document state after the blocks before it and the blank line
  (`clean_boundaries`): markdown-rs carries state from line to line that a blank line does not always clear, and a
  block read after it is then not read as the first block of a text is: a list item, and a quote whose paragraph went
  on without its `>`, are closed only by the first line that does not go on with them, which is then read as a line
  that might have (it starts no table and underlines no heading, an HTML block ends at another line, what may interrupt
  its paragraph differs); a row of cells cut short by a quote (`| a |` then `>`) leaves the quote open across the code,
  headings and rules after it. A top-level paragraph always clears this state; a heading, closed fenced code block,
  table, thematic break, display math block or frontmatter block is also a clean boundary whenever no prior blockquote
  (or container holding one) in the tail has left container state dirty, so alternating headings, code blocks, lists and
  tables settle continuously and activate the tail checkpoints (`CodePrefix`, `ListPrefix`, `TablePrefix`);
- no HTML element is open across it: `<details>` on lines of its own takes the blocks up to its closing tag as its
  content when that arrives, so nothing after a tag still waiting for one is final.

The whole text is parsed, as before, when a later line can change any block or the parser reads the whole source:

| When | Until |
|---|---|
| A link or footnote definition is in the text (references before it resolve, footnotes are numbered by first reference) | The text is replaced (a definition in the block still being written may yet stop being one: then the boundary moves again). Meanwhile a change of it, more text at its end included, is read around the change (`Edit`, below) |
| Plugins that turn a construct on or off (`configure`), a declared `:::` container, `options.mdx` | They are gone |
| Front matter is open (`---` first with `options.frontmatter`, its closing line not arrived) | It closes: nothing is kept before |
| The repair holds back a line at the start of the tail (nothing of the tail is left to read) | That update only |
| The text does not start with the last one (replaced, edited, shorter), or `options` / `extensions` changed | That update: reading starts over from it |

Plugins read a text as one parse shows it to them: `ParseContext::source` is the whole text and positions are in
it, also for a node read from a tail. What a plugin made of a block may depend on any of the text, so with plugins no
block is kept from one text to the next: each text is read from its start, a long one in parts.

A text with definitions is still parsed once per update, never twice. A tree read from the text's start (the
first set, a replaced text, and every update while nothing is kept) is the whole text's, definitions included: it
is converted as it is, footnotes too. A definition that arrives in a tail drops what was kept and has the whole
text read from its start, in that update and the ones after it.

A text read whole for its definitions keeps where each of its top-level blocks came from (`Edit`), so a text that
replaces a part of it (an edit in a preview or an editor) or adds to its end (a reply streaming on after a definition)
is read around what changed: the top-level blocks from the last paragraph and blank line before the first change to the
first paragraph and blank line after the last one, parsed with the document's definitions after them, as a part a
container cut apart is read. The blocks before and after are kept (shared, compared by pointer) when nothing they
depend on changed: the region defines nothing, before or after the edit; its headings have the same texts, so the
anchors after it stay (a region at the end has none after it, so its headings may be new, unless a footnote has
headings: footnotes are slugged after every block); it refers to the same footnotes in the same order, so their numbers
stay. Its anchors and footnote numbers continue those before it. Any of that not holding, an HTML block or a definition
below the top level in the text, has the whole text read, as before. A 40 KB text whose one word changes reads a few
hundred bytes plus its definitions; what is left grows with the document is the edit's copy of its block list and the
scans that find the change (`performance.md` "`TextView` edits"). A change not read this way reads the whole text from
its start, which keeps the `Edit` for the next one.

So that the tail is not read first, only for its tree to be dropped, a tail with a line that looks like a
definition is not read at all (`may_define`): outside fenced code, where a block can start (after a blank line,
code, a heading or a rule, at an item's or an interrupting quote's start; a footnote's anywhere), a label and a
colon, and after a link's a destination with at most a title behind it. This is a guess that only saves time: the
tree alone says whether there is a definition, and a tail whose definition the guess missed is read, then the whole
text, with the same document. It is narrow on purpose. `]:` is all over code and prose (`if seen[key]:`,
`[12:00]: build started`, a list of sources under a paragraph's first line), and taking any `]:` for a definition
reads every such reply whole on each update.

A strict top-level GFM pipe table has a second boundary at its last complete row: its header and delimiter are
unindented and every later line starts with an explicit pipe, no other block follows it, and it has no `$` or
private preprocessing marker. Since every such line is necessarily a row of the same table, bounded groups of rows
are parsed with the same header and delimiter by the normal GFM parser and stitched; while the table grows, the
repaired source through the last complete row is compared and only the mutable suffix is read again. Escaped pipes,
inline code, links, missing and extra cells and alignment remain markdown-rs's decisions. Lazy rows, indentation,
a blank line or block after the table, nesting, definitions, plugins, `$` and any edit before the suffix use the
general path. Regular grids keep the mounted cells of preceding rows and their column width floors. Editing the
widest row can shrink the grid.

A strict top-level fenced code block has a checkpoint at its last complete line. Its opening line is still parsed
by markdown-rs once, so info and meta strings, character references, the `math` conversion and language
extensions remain its decisions; completed content lines are literal and need only their opening indentation
stripped. A closing fence and blank lines after it can enter the checkpoint, but any other block after the closer,
tab-expanded indentation, a byte-order mark or private preprocessing character, plugins and edits before the
suffix use the general path. Lists and fenced code outside this strict shape (nested in a container, for example)
still use the outer boundary after the last paragraph.

A long text given at once (a file opened, a reply shown whole) is read the same way, a part at a time
(`parse_long`), because one parse of a whole text grows faster than the text does. The document is the one a single
parse makes, and the module's tests hold the two to each other. A strict table's row fragments and a strict fenced
block's completed lines keep those long blocks near linear too; a text the boundary cannot cross (one long list or
a non-strict or plugin-read code block) is read about as fast as by one parse, and a text with definitions is read
whole.

## HTML

`html/` reads fragments and whole pages (their body) through html5ever, so unclosed and misplaced tags build the tree a
browser builds. It walks the tree in block or inline context (runs of inline content between blocks become
paragraphs), collapses whitespace as a browser does except in `<pre>`, skips what a reader does not show (`DROPPED`:
metadata, scripts, styles, form controls, embedded media; elements `hidden`, `aria-hidden="true"` or inline
`display: none`, such as KaTeX's HTML beside its MathML), and reads GitHub's own markup back (alerts, task list
checkboxes, `<math>` with a TeX annotation or LaTeXML `alttext`, `language-*` classes of code). Depth is bounded (256) and `colspan` too
(64): the input is untrusted. For the same reason a table's short row (Markdown's too) is filled up with 64 empty
cells at most: one that misses more stays short, and shows the rest as one empty cell (`placed_cells`). Copied as
Markdown, a short header is filled up: a header with fewer cells than the line under it is no table.

Text colors are read where rich text editors write them (Tiptap's `textStyle`, which `RichEditor` writes too): a
`<span>` whose style has a `color`, or a `<font>` with a `color` style or attribute (the style first, as a browser
ranks them), is a `TextStyle` holding its content, the color as written (`html/mod.rs` `text_color`). A value that is
no CSS color (`inherit`, `currentColor`) or that would hide the text (fully transparent) is not read, and the element
is its content, as a span without a color is. Colors elsewhere (a `<p style="color: …">`, a span around blocks) are
not read. In Markdown a colored `<span>` or `<font>` pairs as the formatting tags do, its content Markdown
(`formatting_element`). A selection copied as Markdown or HTML writes a text style back as `<span style="color: …">`,
only when its color is a CSS color (`selection.rs` `style_color`): a document of the app's may carry any string.

## In a terminal

On the terminal backend (`is_terminal()`) the document takes the forms of a terminal reader, in `text_view/view.rs`
next to the screen forms; the full list is `TextView`'s row in `docs/dev/components.md` "In a terminal". In short:
blocks are one blank row apart and nothing trails the last (`shown_before` skips the blocks that show nothing: a
rule); headings drop their `#` marks and take their level's color in bold,
with a `─` rule under h1 only (`terminal_heading`); a quote is `▎` in the accent before muted text; code blocks and
formulas are bands as wide as their longest line plus a Cell each side (`terminal_band`), a code block under its
language label (none with `codeBlockLanguageLabel` off, where the app names the language around the view); an alert is one band across the body text's width, its icon and text a Cell in, and keeps a `│` in its
tint where the terminal draws no bands; tables fit the view by narrowing their widest column, never below
`MIN_COLUMN` Cells (`fit_columns`, cached in one `computed` from the table's laid-out width, with cells and rules
borrowing its column widths through `Memo::with`), their cells wrapping with the sides as tall as the row
(`terminal::glyph_column`, as a quote's bar); tasks show
`☐` / `☑`. The tests are `nsh-base`'s `tests/base/terminal.rs`.

## Accessibility

Headings have role `header`, links (and footnote references) role `link` with their title as the hint, task markers
role `checkbox` with their checked state, a disclosure's summary role `button` with its `expanded` state, images role
`image` with their alt text as the label. The texts are real texts, so screen readers read the document in order.

## Formulas on the web

The typesetter (`text_view/math.rs`: RaTeX and the glyph outlines) and the KaTeX fonts are about 0.5 MB of Brotli that
pages without formulas should not pay for. `nsh package` keeps the code in a side module with the gate
`nsh_feature_math` (`onDemand`, so neither `prefetchSides` nor `preloadSides` touches it) and publishes the fonts as
`nsh-math.bin`. The first formula a `TextView` makes calls `runtime_data::load("math")`: `loadData` loads the side
module, runs its gate, then hands over the fonts. Until then the formula shows as its TeX; the rows that have one are
made again afterwards (`text_view/formula.rs`). A page without a `sides` table (the dev host) runs the gate from the
module, which has everything.

## Performance

- Markdown that grows at its end is read from the last boundary on ("Reading only what can change"): an update
  parses the blocks since the last paragraph, not the text before them (about 0.04 ms for a typical reply, at 20 KB
  as at 40 KB), and compares the kept blocks by pointer. What still grows with the document is the pass over its
  blocks: a pointer copied and compared per block in the document's and the rows' memos, then `Each`'s own pass over
  its rows and the commit (`nsh-core`), about 1.2 µs a block in all (0.8 ms an update at 640 blocks).
  Eligible streaming tables and lists also reuse parsed and mounted rows/items, with or without a streaming caret.
  Replaced text, containers and MDX are parsed whole on
  each change, a text with definitions around the change (`Edit`); with plugins each change reads the text from its
  start, in parts when it is long. Baselines: `performance.md` "`TextView` streaming".
- A long text given at once is read in parts ("Reading only what can change"), with plugins too: 1.9 MB of short
  sections in about 0.3 s instead of 2.1 s. Baselines: `performance.md` "`TextView` long text".
- Rows are made again only when their value changes (`Each` with the position and kind as the key, the row's item as
  the value), and render functions only when their value changes.
- A disclosure makes its content only while open.
- Typeset formulas (`math.rs`) cache RaTeX's em-space display lists (and rejected TeX fragments) in a bounded 512-entry LRU cache keyed by `(tex, display)`, so streaming chunks in an open paragraph or quote, recycled list rows, and theme or size changes skip re-parsing and re-laying out unchanged formulas.
- Images default to their natural size (one `image_size` read each), at most the width of the text. An app's
  `renderImage` element on its own (a paragraph or a cell of images) sits in a view as wide as the text, so its own
  `w-full` fills the text's width and its `max-w-full` holds it there; in a line of text it keeps the size it asks for.

## From gpui-kit

| gpui-kit | NSH |
|---|---|
| `TextView::markdown` / `::html` | `markdown` / `html` props; `document` for blocks the app builds |
| `TextViewStyle` (colors, code block style, heading sizes) | A default typography in the theme's colors; `classes` / `styles` by part; `TextViewParts` (typed, Rust) |
| Selection across the view | `selectable`: the view is a selectable view, one selection across its blocks (drag, double / triple click, Shift+click; long press and handles); a `selectable` `View` joins several views and texts |
| Code block actions (copy) | `codeBlockActions` (`copy` built in, the app's with `renderCodeBlockAction` / `onCodeBlockAction`) |
| Highlighter (tree-sitter) | Built in (syntect, Allsum's palette, feature `highlight`); the app's `CodeHighlighter` (Rust, styled ranges) or `renderCodeBlock` replaces it |
| Table actions | `renderTableActions` |
| `MarkdownPlugin` | `MarkdownPlugin` (Rust) and `MarkdownExtension` (declared, from TS too) |
| `image_source` / image loading | `renderImage`; the default loads the URL with the runtime's image loader |
| Link clicks | `onLinkPress({ url })` |
| Task box presses | `onTaskPress({ index, checked })` (boxes are always pressable, like links): the task's place in the document, counted by structure (`Block::tasks`) so a closed disclosure's tasks keep theirs |
| Streaming fade / motion | The app's: the blocks are views it styles and animates (`nsh`'s `Animated`, layout animation) |

## Limits

- Anchors are reported, not scrolled to: the app scrolls its `Scroll` to the heading it finds.
- A table column's floor is estimated from its text, not measured (Tables, above): inline images and custom nodes count for nothing.
- Spans take no padding: inline code and `<mark>` backgrounds hug their characters.
