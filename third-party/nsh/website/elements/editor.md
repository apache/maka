---
title: Editor
description: "The Editor component: a code editor with syntax highlighting, line numbers, several carets, folding, soft wrap, find and replace, diagnostics and decorations, and the keys of code editors."
group: base
demo: el-editor
---

# Editor

`Editor` is a code editor: syntax highlighting for more than fifty languages, line numbers, several carets, folding,
soft wrap, find and replace, diagnostics and decorations, with the keys of code editors (moving and duplicating lines,
comments, indentation, brackets and quotes that close as they are typed). It holds files of any length: only the rows
in view are made, and highlighting follows each edit line by line, so a long file scrolls and types as a short one
does. Typing goes through the platform's input, so input methods (pinyin, kana, dead keys) and soft keyboards work as
they do in any text field.

The editor owns behavior and comes with a look of its own built from the theme's tokens: the theme's `font-mono` at
13pt in 20pt rows, line numbers in `muted-foreground`, a faint `muted` band behind the lines with a caret, selections
in a tint of `primary`, indent guides in `border`, and the built-in syntax colors that [`TextView`](./text-view.md)'s
code blocks use, in light and dark. Each part takes the app's styles over these defaults (`classes` and `styles`).
Rust makes one with `nsh_base::editor()`, TSX with `<Editor>` from `nsh/base`.

```tsx tabs
import { mount, signal } from "nsh";
import { Editor } from "nsh/base";
import { Window } from "nsh/desktop";

const MAIN = `fn main() {
    println!("Hello, world!");
}
`;

function App() {
  const source = signal(MAIN);
  return <Editor value={source()} onChange={({ value }) => source.set(value)} language="rust" class="flex-1" />;
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::{EditorChange, editor};
use nsh_core::prelude::*;

const MAIN: &str = "fn main() {\n    println!(\"Hello, world!\");\n}\n";

fn code() -> impl IntoElement {
    let source = signal(SharedString::from(MAIN));
    editor()
        .value(move || Some(source.get()))
        .language("rust")
        .on_change(move |change: &EditorChange| source.set(change.value.clone()))
        .flex_1()
}
```

The editor fills the box the app gives it (`flex-1`, a height) and scrolls its text inside: vertically always,
sideways when lines are longer than the box, or not at all with `softWrap`, where long lines wrap at the editor's
width. Code and Latin text wrap at spaces, so operators such as `->` and paths stay whole. Chinese, Japanese and
Korean text wraps where Unicode's line breaking rules allow, as text elsewhere does: between characters, and never
before closing punctuation such as `，` or `）` or after opening punctuation such as `「`.

A very long line, such as a minified file's, opens and edits as quickly as any other. Without `softWrap` it shows its
first 10,000 characters and a `⋯`; with `softWrap` it shows whole. The text itself is always complete: the end of the
line is selected, copied, found, edited and saved with the rest, and a caret or a match there shows at the `⋯`. Lines
of more than 20,000 characters show without the built-in highlighting.

## The text

- **Controlled**: pass `value` and set it again in `onChange`, which reports the whole new text. A `value` the app
  changes (a file loaded, a formatter's output) replaces the text as one edit undo takes back, and the carets and
  folds away from what changed stay where they are.
- **Uncontrolled**: pass `defaultValue` and read the text from `onChange` or the ref's `value()`.

An app that keeps its own copy of the text, such as a syntax tree or a language server's document, updates it from
`onChange`'s `edits` instead of comparing the two texts:

```tsx
<Editor
  defaultValue={text}
  onChange={({ edits }) => {
    for (const { range, text } of edits) copy.replace(range.start, range.end, text);
  }}
/>
```

```rust tabs
editor().default_value(text).on_change(move |change: &EditorChange| {
    for edit in &change.edits {
        copy.replace(edit.range.start, edit.range.end, &edit.text);
    }
})
```

Each edit is a `range` of the text before the change and the `text` that takes its place. There is one for every caret
and for every match `replaceAll` replaced (edits that touch are joined into one), and undo and redo report theirs too.
The last in the text comes first, so applying them in order needs no adjusting. The text before is the last one
`onChange` reported, or the `value` the app set since then. An app that sets another `value` from inside `onChange`
starts its copy again from the next `value` reported, since edits made in the meantime are of the earlier text.

Line breaks are `\n`: `\r\n` and `\r` in a text that comes in become `\n`.

## Languages

`language` names the language by its name, an alias, an extension or a file name, in any case: `"rust"`, `"rs"`,
`"typescript"`, `"tsx"`, `"main.go"`, `"Dockerfile"`, `"Makefile"`. It decides the highlighting, the comment that
`mod+/` toggles, the brackets that match and indent, the pairs typing closes, the characters words are made of, and
the default indentation: four spaces, two for web languages (JavaScript, TypeScript, JSON, HTML, CSS, YAML, ...), tabs
for Go and Makefiles. `tabSize` and `hardTabs` set the indentation for every language. Any other name is plain text,
unless the app registered it ([its own languages](#your-own-languages)).

The languages: Rust, JavaScript, JSX, TypeScript, TSX, JSON, Python, Go, C, C++, C#, Java, Kotlin, Swift, Objective-C,
Objective-C++, Ruby, PHP, Lua, Shell, Fish, PowerShell, SQL, HTML, XML, Vue, Svelte, CSS, SCSS, Sass, Less, Markdown,
YAML, TOML, INI, Dockerfile, Makefile, CMake, Dart, Scala, Elixir, Erlang, Haskell, OCaml, F#, Clojure, Zig, Perl, R,
Julia, Nix, Terraform, Protocol Buffers, GraphQL and Diff.

```tsx
<Editor value={source()} onChange={({ value }) => source.set(value)} language={file().name} tabSize={2} softWrap class="flex-1" />
```

### Your own languages

Rust code teaches an app's editors more languages, and highlights any language with a highlighter of its own (a
tree-sitter grammar, a parser of the app's). `register_language` registers an `EditorLanguage`: its name, aliases,
extensions and file names, and its editing rules (comments, brackets, the pairs typing closes, word characters,
indentation), with `syntax` naming a built-in grammar to highlight it with. `register_highlighter` gives a language,
built-in or registered, the app's highlighter: a type implementing `EditorHighlighter`, which hears every edit (lines,
bytes and positions, as tree-sitter's edits take them) and gives each line's tokens (`EditorToken`, or a tree-sitter
capture or TextMate scope through `EditorToken::from_scope`) within a time budget, off the UI thread. The editor keeps
the tokens, moves them with the text as it is edited and asks again for the lines in view, as it does of the built-in
highlighter. `language` finds the registered languages first, by name, alias, extension or path, in editors and diff
views alike.

Each engine keeps its own languages. A Rust app registers them in its root before it mounts its editors; an app's
crate registers them for the TSX app in the setup of its UI set, which every engine running the app calls first.

```rust
use nsh_base::editor::{EditorLanguage, register_highlighter, register_language};
use nsh_core::prelude::*;

static NIMBLE: EditorLanguage = EditorLanguage::new("Nimble")
    .extensions(&["nb"])
    .line_comment("#")
    .tab_size(2);

#[native_module("my-app/native")]
fn native(registry: &mut Registry) {
    registry.setup(|| {
        register_language(&NIMBLE);
        register_highlighter("nimble", || Box::new(NimbleHighlighter::default()));
    });
}
```

```tsx
<Editor value={source()} onChange={({ value }) => source.set(value)} language="build.nb" class="flex-1" />
```

## Editing

The editor works as code editors do:

- **Several carets.** Alt-click (Option-click) adds a caret, `mod+d` selects the next occurrence of the selection,
  `mod+shift+l` all of them, and the add-caret keys add one on the row above or below. Typing, deleting, moving and
  every command act at each one; Escape goes back to one. `undoSelection` (`cmd+u`, `ctrl+u`) goes back to the
  selections before the last move. The carets blink while the editor has the focus; on Linux they stay shown after
  ten seconds with no edit, caret move or focus change (GTK's default), until the next one.
- **Selections grow** by units with `expandSelection` (`ctrl+shift+cmd+right`, `shift+alt+right`): the word, a
  string's contents and the string, a bracket pair's contents and the pair, the line, the text; `shrinkSelection`
  goes back the same way. `splitSelectionIntoLines` (`shift+alt+i`) turns a selection over several lines into one
  selection per line.
- **Indentation.** A new line keeps the line's indentation and adds a level after an opening bracket (Python's `:`,
  Ruby's `do`, ...); Enter between a pair of brackets puts the closing one on its own line. Tab and Shift+Tab indent
  and outdent the selected lines; Backspace in leading spaces goes back to the previous indent stop. `autoIndent` turns
  this off.
- **Brackets and quotes** close as they are typed, wrap a selection, and step over the closing one when it is typed
  again (`autoClose`). The bracket at the caret and its partner are outlined.
- **Undo** takes back whole runs of typing: a word, a deletion, a command. A move or a press starts a new step.
- **Folding.** A line followed by lines indented deeper folds them away with the marker in the gutter: `⌄` to fold,
  `›` and the `⋯` after the line to unfold. A caret that moves into a fold opens it ([Folding](#folding)).
- **Presses.** With a pointer, a click places the caret, a double click selects a word, a triple click a line,
  Shift-click extends the selection and a drag selects by what the click selected. An Alt+Shift drag
  (Option+Shift; Control+Alt on Linux too) selects a block: one selection per row, between the same columns, which
  keep going past the end of short lines. On touch screens a tap places the caret, a double tap or a long press selects
  the word under the finger, and handles at the ends of that selection move each end as a finger drags them (the
  text around them still scrolls).
- **Clipboard.** Copy and cut with no selection take the whole lines of the carets, and those paste back as whole
  lines above the caret's line. `onPaste` reports every user paste (`{ text, html, files, tooLarge, uris }`, matching
  [`Input`](./input.md)) before any text is inserted. Set `pasteBehavior="report"` to inspect or rewrite pasted content
  and insert it yourself with `insert(...)`. On native platforms, local `file:` URLs delivered to `onPaste` gain
  read-only `fs/promises` access at those exact paths.

`readOnly` keeps the text as it is while it is still selected, searched and copied.

## Keys

The editor's keys work while it has the focus; other inputs keep theirs. `mod` is Command on macOS and iOS and Control
elsewhere (`keymap`'s keystrokes).

| Keys (macOS) | Keys (Windows, Linux) | Command |
|---|---|---|
| Arrows, with Shift to select | Arrows, with Shift to select | Move by character and row |
| `alt+left` / `alt+right` | `ctrl+left` / `ctrl+right` | Move by word |
| `cmd+left` / `cmd+right`, `home` / `end`, `ctrl+a` / `ctrl+e` | `home` / `end` | The line's first non-blank character (then its start) / the line's end |
| `cmd+up` / `cmd+down` | `ctrl+home` / `ctrl+end` | The start / end of the text |
| `pageup` / `pagedown` | `pageup` / `pagedown` | Up / down a page |
| `alt+backspace` / `alt+delete` | `ctrl+backspace` / `ctrl+delete` | Delete a word left / right |
| `cmd+backspace` / `cmd+delete`, `ctrl+k` | `ctrl+shift+backspace` / `ctrl+shift+delete` | Delete to the line's start / end |
| `cmd+z` / `cmd+shift+z` | `ctrl+z` / `ctrl+shift+z`, `ctrl+y` | Undo / redo |
| `cmd+a` | `ctrl+a` | Select all |
| `cmd+l` | `ctrl+l` | Select the line (again: the next one too) |
| `cmd+d` | `ctrl+d` | Select the next occurrence |
| `cmd+shift+l` | `ctrl+shift+l` | Select every occurrence |
| `cmd+alt+up` / `cmd+alt+down` | `ctrl+alt+up` / `ctrl+alt+down` | Add a caret above / below |
| `escape` | `escape` | Back to one selection |
| `alt+up` / `alt+down` | `alt+up` / `alt+down` | Move the lines up / down |
| `alt+shift+up` / `alt+shift+down` | `alt+shift+up` / `alt+shift+down` | Duplicate the lines up / down |
| `cmd+shift+k` | `ctrl+shift+k` | Delete the lines |
| `cmd+enter` / `cmd+shift+enter` | `ctrl+enter` / `ctrl+shift+enter` | A new line below / above |
| `tab` / `shift+tab`, `cmd+]` / `cmd+[` | `tab` / `shift+tab`, `ctrl+]` / `ctrl+[` | Indent / outdent |
| `cmd+/` | `ctrl+/` | Toggle the line comment |
| `cmd+shift+\` | `ctrl+shift+\` | Go to the matching bracket |
| `ctrl+j` | `ctrl+j` | Join the lines |
| `ctrl+t` | | Swap the characters around the caret |
| `ctrl+alt+left` / `ctrl+alt+right`, with Shift to select | | Move by part of a word (camelCase, snake_case) |
| `shift+alt+a` | `shift+alt+a` | Toggle the block comment |
| `shift+alt+i` | `shift+alt+i` | Split the selection into lines |
| `ctrl+shift+cmd+right` / `ctrl+shift+cmd+left` | `shift+alt+right` / `shift+alt+left` | Expand / shrink the selection |
| `cmd+u` | `ctrl+u` | Back to the previous selections |
| `cmd+g` / `cmd+shift+g`, `f3` / `shift+f3` | `f3` / `shift+f3` | Find the next / previous match |
| `cmd+e` | | Find the selection (`onFindWithSelection`) |
| `cmd+alt+[` / `cmd+alt+]` | `ctrl+shift+[` / `ctrl+shift+]` | Fold / unfold the caret's line |
| `f12` | `f12` | Go to the definition at the caret (`onDefinitionRequest`) |
| `cmd+.` | `ctrl+.` | Code actions at the selection (`onCodeActionRequest`) |
| `cmd+c` / `cmd+x` / `cmd+v` | `ctrl+c` / `ctrl+x` / `ctrl+v` | Copy / cut / paste |

macOS and iOS also have Cocoa's text keys: `ctrl+b` / `ctrl+f` / `ctrl+p` / `ctrl+n` move, `ctrl+h` / `ctrl+d`
delete.

The commands without default keys, and the app's own, take the keys the app binds with
[`keymap`](../modules/nsh.md#keymap), running them through the ref's `run`:

```tsx
import { keymap } from "nsh";

let editor!: EditorRef;

keymap.bind({
  "f9": () => editor.run("sortLinesAscending"),
  "mod+shift+u": () => editor.run("transformToUppercase"),
  "mod+alt+0": () => editor.run("foldAll"),
  "mod+alt+j": () => editor.run("unfoldAll"),
});
```

The editor's own bindings come before the app's while it has the focus: Mod+Enter inserts a line below, whatever the
app bound to it. To take such a key, as a query editor running its text with Mod+Enter does, bind it with
[`keymap`](../modules/nsh.md#keymap)'s `overFocused: true` while the editor has the focus (`onFocus` / `onBlur`).

## Find and replace

`search` is what to find: `{ query, caseSensitive?, wholeWord?, regex?, inSelection? }`. Its matches are highlighted, the one the
selection is on more strongly, and `onSearchChange` reports `{ result }`, a `{ count, current, error }`: how many matches, which one
the selection is on (from 0), and why a regular expression is not valid. `findNext` and `findPrevious` select the next
and previous match, wrapping around; `replace(text)` replaces the current match and selects the next one, and
`replaceAll(text)` replaces every match as one edit and returns `{ count }`, how many. A regular expression's replacement refers to
its groups as `$1` and `${name}`.

`inSelection` finds only inside what was selected when it turned on (the carets' lines when nothing was): the scope
stays while it stays on, through edits, as the selection moves from match to match. `findWithSelection` (`cmd+e` on
macOS) reports the selected text, or the word at the caret, with `onFindWithSelection`, for the find bar to take as
its query.

The find bar is the app's own:

```tsx
import { signal, Text, View } from "nsh";
import { Button, Editor, type EditorRef, type EditorSearchResult, Input } from "nsh/base";

function Find(props: { source: string; onChange: (value: string) => void }) {
  let editor!: EditorRef;
  const query = signal("");
  const replacement = signal("");
  const result = signal<EditorSearchResult>({ count: 0 });
  const status = () =>
    result().error ?? (result().current != null ? `${result().current! + 1} of ${result().count}` : `${result().count} found`);
  return (
    <View class="flex-1">
      <View class="flex-row items-center gap-2 border-b border-border p-2">
        <Input value={query()} onChange={({ value }) => query.set(value)} onSubmit={() => editor.run("findNext")} placeholder="Find" class="flex-1" />
        <Text class="text-sm text-muted-foreground">{status()}</Text>
        <Button onPress={() => editor.run("findPrevious")} class="px-2"><Text>↑</Text></Button>
        <Button onPress={() => editor.run("findNext")} class="px-2"><Text>↓</Text></Button>
        <Input value={replacement()} onChange={({ value }) => replacement.set(value)} placeholder="Replace" class="flex-1" />
        <Button onPress={() => editor.replace(replacement())} class="px-2"><Text>Replace</Text></Button>
        <Button onPress={async () => console.log("replaced", (await editor.replaceAll(replacement())).count)} class="px-2"><Text>All</Text></Button>
      </View>
      <Editor
        ref={editor}
        value={props.source}
        onChange={(e) => props.onChange(e.value)}
        language="ts"
        search={query() ? { query: query() } : undefined}
        onSearchChange={(e) => result.set(e.result)}
        class="flex-1"
      />
    </View>
  );
}
```

## Diagnostics

`diagnostics` marks the problems a language server or a linter reports: a thin wavy underline under each range in its
severity's color (`error`, `warning`, `info`, `hint`). Positions are lines and UTF-16 columns from 0, as a language server's, so
its diagnostics pass through as they come. The marks stay on their text while the user types, until the app passes
new ones; showing the messages (a list, a hover card at the line) is the app's.

A diagnostic carries the rest of a language server's `Diagnostic` too. Its `tags` draw its text as language clients do:
`unnecessary` code (an unused variable, unreachable code) is faded and `deprecated` code struck through, in the
`unnecessaryText` and `deprecatedText` parts; a hint with a tag shows in its text alone. `codeDescription.href` is the
page that describes its code (a lint rule's), and `relatedInformation` lists the other places that tell about it
(`{ location: { uri?, range }, message }`): the hover hands both to the app, which shows them in its hover card and
opens the page. A language server sends tags as numbers (`1`, `2`); the editor takes their names.

```tsx
const problems = signal<EditorDiagnostic[]>([]);

async function lint(text: string) {
  // [{ range, severity, message, source?, code?, codeDescription?, tags?, relatedInformation? }]
  problems.set(await check(text));
}

<Editor
  value={source()}
  onChange={({ value }) => {
    source.set(value);
    lint(value);
  }}
  language="ts"
  diagnostics={problems()}
  classes={{ diagnosticWarning: "bg-orange-500", unnecessaryText: "text-zinc-400" }}
  class="flex-1"
/>
```

## Decorations

`decorations` style ranges the app chooses: semantic highlighting from a language server, the statement being run, the
lines a review changed. A decoration's `class` and `style` style its text; `lineClass` and `lineStyle` style the rows
of its lines, behind the text; its `label` shows a text in its range's place ([Labels](#labels)). Like diagnostics,
they stay on their text through edits until the app sets new ones. While an input method composes, its text shows in
place in the row, which keeps its decorations: the text after it moves aside with its own, and the composed text is
styled as it will be once committed (inside a decoration that continues on both sides of the caret, not one that
starts or ends there).

```tsx
const range = (line: number, start: number, end: number) => ({ start: { line, column: start }, end: { line, column: end } });

<Editor
  value={source()}
  language="sql"
  readOnly
  decorations={[
    { range: range(4, 0, 0), lineClass: "bg-green-500/10" },
    { range: range(7, 6, 18), class: "underline text-blue-600" },
  ]}
  class="flex-1"
/>
```

### Fonts

A decoration's `fontFamily`, `fontSize` and `fontWeight` set the font of its text, so a Markdown notes app built on `Editor` shows
inline code and code blocks in a monospaced font and its headings larger and bolder. The editor measures the text in that font:
carets, selections, presses and soft wrap follow it. A row is as tall as its largest text needs, the editor's
`lineHeight` grown in proportion to the size (a 26 point heading in a 13 point editor with 20 point rows takes a row of
40), and never shorter than `lineHeight`. Where decorations with fonts overlap, the innermost one's family, size and weight
win, each on its own (an inner `fontFamily` keeps an outer `fontSize` and `fontWeight`). Set the font and weight here rather than with `class` or
`style`, which the editor does not measure (a bold weight in `class` makes proportional glyphs draw wider than their measured advance, shifting carets and selections). In a terminal the text keeps its Cells.

```tsx
<Editor
  value={notes()}
  onChange={({ value }) => notes.set(value)}
  fontFamily="Inter"
  fontSize={15}
  lineHeight={24}
  decorations={[
    { range: range(0, 0, 14), fontSize: 22, fontWeight: 600 },
    { range: range(2, 8, 20), fontFamily: "Menlo", class: "bg-zinc-500/10" },
  ]}
  class="flex-1"
/>
```

### Gutter and overview ruler marks

A decoration's `gutter` puts a mark in a strip before the line numbers, beside every line its range covers: the lines
a version-control diff added or modified, or a breakpoint (an empty range covers its line, as with `lineClass`). With
`placement: "before"` it is a line across the strip at the boundary before the range's start, where lines were
deleted. The strip is `gutterDecorationsWidth` points wide (3 by default) and stays while a decoration has a gutter
mark, so the text keeps its place as marks come and go. A range inside a fold marks the fold's row.

A decoration's `overviewRuler` puts a mark on the overview ruler, the strip along the editor's right edge, 14 points
wide (a scroll bar's; the `overviewRuler` part sets another width), that maps the whole text to its height, as Monaco's does. A mark is at
least 6 points tall and takes a `lane` of the ruler: `left`, `center` (the default), `right` or `full`. The ruler shows
while a decoration has a mark there.

Each mark takes the app's `class` and `style`, drawn in the foreground color without them. Both follow edits as the
decoration's range does; an edit that deletes a marked range leaves an empty one where it was.

```tsx
<Editor
  value={source()}
  onChange={({ value }) => source.set(value)}
  language="ts"
  decorations={[
    { range: range(2, 0, 0), gutter: { class: "bg-yellow-500" }, overviewRuler: { lane: "left", class: "bg-yellow-500" } },
    { range: { start: { line: 3, column: 0 }, end: { line: 5, column: 0 } }, gutter: { class: "bg-green-500" } },
    { range: range(6, 0, 0), gutter: { class: "bg-red-500", placement: "before" }, overviewRuler: { lane: "left", class: "bg-red-500" } },
  ]}
  class="flex-1"
/>
```

### Your own highlighting

A decoration's `token` colors its text as the built-in highlighting colors that kind of token (`comment`, `keyword`,
`string`, `number`, `title`, `attr`, `built`, `deletion`), in place of what the built-in highlighter found there: the
app's own highlighter (a language server's semantic tokens, a parser of its own) maps its tokens onto these and gets
the editor's colors in light and dark. The innermost decoration's token wins; `class` and `style` apply over it.
`highlighting={false}` turns the built-in highlighter off, so the app's tokens color the text alone, while `language`
still decides comments, brackets and indentation.

```tsx
const kinds: Record<string, EditorToken> = { keyword: "keyword", function: "title", string: "string", type: "built" };

<Editor
  value={source()}
  onChange={({ value }) => source.set(value)}
  language="ts"
  highlighting={false}
  decorations={semanticTokens().map((t) => ({ range: range(t.line, t.start, t.end), token: kinds[t.type] }))}
  class="flex-1"
/>
```

### Labels

A decoration's `label` shows a text in place of its range's: a date written as `⏰ 2026-11-25 09:00` shown as a
"Tomorrow 09:00" chip, a link's source shown as its title. `labelClass` and `labelStyle` style the label's box (a
background, rounded corners, padding), which sits in the row centered on the text and as wide as it is laid out. Its
text is in the font a decoration's `fontFamily` / `fontSize` / `fontWeight` sets around it (a date in a heading is the heading's size and weight),
unless `labelClass` sets another. While
the editor has the focus and a caret or a selection touches the range (inside it or at either end), the range's text
shows instead, so the caret moves through it and edits it as any text; when the caret leaves, the label comes back.
The text stays the document's: copying, undo, search and screen readers read it. On an empty range (`start == end`),
the label is inserted inline without hiding any text (parameter hints, end-of-line diagnostics) and stays shown when
the caret touches it. A non-empty range must lie on one line; one overlapping an earlier replacing label shows its
text, and an empty-range label inside an active replacing label is skipped while that label hides its text.

```tsx
<Editor
  value={note()}
  onChange={({ value }) => note.set(value)}
  decorations={reminders(note()).map((r) => ({
    range: r.range,
    label: r.relative, // "Tomorrow 09:00"
    labelClass: "px-1.5 rounded-md bg-amber-500/15 text-amber-700",
  }))}
  class="flex-1"
/>
```

## Blocks

`blocks` make room between two lines for content of the app's own, which `renderBlock` renders: a Markdown notes app
shows an image under the line of its `![](…)` source, a review shows a comment under the line it is about, a linter a
problem under its line. A block names its `line` (from 0), stands `above` or `below` it (`placement`, `below` by
default; in Rust `EditorBlock::above(id, line, height)` or `EditorBlock::below(id, line, height)`; a soft-wrapped
line's blocks stand above its first row or below its last) and is `height` points tall. Its
content fills that room, as wide as the text area; what does not fit is clipped. `id` keeps the content: it is rendered
when the block comes into view, kept while the block stays in view and unchanged, and released when it leaves, so a
long document with many images makes only those on screen. Without `renderBlock` a block is blank room.

A block is not text. The caret moves up and down past it, selections and copies leave it out, and the gutter beside it
is empty. With `renderBlock`, a press, a drag or the pointer over a block is its content's, and the caret stays where it
is. A blank block (no `renderBlock`) passes them to the text: a press or a drag over it lands on the row beside it, at
the pointer's x (above a line, on its first row; below, on its last). A wheel or a finger over a block scrolls the
text. The editor's height, scrolling to a line or to the caret, scrolling while a drag selects, and
the page Page Up and Page Down move by count its room.

Blocks move with their lines as the text is edited, until the app sets new ones: a line break typed at either end of a
line leaves its blocks beside its text, lines added above move them down, and the blocks of a deleted line stay where
it was, beside the line that takes its place. A fold hides the blocks of the lines it hides and those below its first
line. In a terminal a block takes whole rows.

```tsx
// The images of a Markdown note, each under its source line.
const images = computed(() => {
  const seen = new Map<string, number>();
  return note()
    .split("\n")
    .flatMap((line, i) => {
      const src = /^!\[[^\]]*\]\((.+)\)$/.exec(line.trim())?.[1];
      if (!src) return [];
      const n = seen.get(src) ?? 0;
      seen.set(src, n + 1);
      // Keyed by the image, not its line: typing above it keeps its content.
      return [{ id: `${src}#${n}`, line: i, src }];
    });
});

<Editor
  value={note()}
  onChange={({ value }) => note.set(value)}
  softWrap
  blocks={images().map((image) => ({ id: image.id, line: image.line, height: 180 }))}
  renderBlock={(block) => (
    <Image src={images().find((image) => image.id === block.id)?.src ?? ""} class="flex-1 my-2 object-contain" />
  )}
  class="flex-1"
/>
```

In Rust:

```rust
use nsh_base::{editor, editor::EditorBlock};
use nsh_core::prelude::*;

// A card above line 0 and an image's room below line 4.
fn note() -> impl IntoElement {
    editor()
        .default_value("# Trip\n\nDay one\n\n![](beach.jpg)\n")
        .soft_wrap(true)
        .blocks(vec![
            EditorBlock::above("summary", 0, px(48.0)),
            EditorBlock::below("beach.jpg#0", 4, px(180.0)),
        ])
        .render_block(|block: &EditorBlock| view().flex_1().child(text(block.id.clone())))
        .flex_1()
}
```

## Folding

Folds start where lines are indented deeper than the line before them. `foldRanges` gives the editor the app's
own ranges instead (`{ startLine, endLine }`, the shape of a language server's folding ranges, which pass through as
they come): line `startLine` shows the fold and the lines after it through `endLine` fold away. They stay on their
lines through edits until the app passes new ones.

Folds nest: folding a block keeps the folds inside it folded, so unfolding the block shows them as they were.
`foldRecursive` folds a block and every block inside it, `unfoldRecursive` unfolds them all, `foldLevel(n)` folds
every block at nesting level `n`, and `foldSelection` (or `foldRange(range)`) folds any lines, wherever folds start.
`onFoldChange` reports the folded ranges after every change, and `folds()` / `setFolds(ranges)` read and restore
them, to keep them with the file.

```tsx
const ranges = signal<EditorFoldRange[]>([]);
const folded = new Map<string, EditorFoldRange[]>();

<Editor
  ref={editor}
  value={file().text}
  language={file().name}
  foldRanges={ranges()} // from the language server's textDocument/foldingRange
  onFoldChange={({ folds }) => folded.set(file().name, folds)}
  class="flex-1"
/>
<Button onPress={() => editor.foldLevel(2)}><Text>Fold the methods</Text></Button>
```

Call `setFolds(ranges)` right after setting `value` to restore folds in the new text’s first frame.
Pass an empty array to clear the folds. Call `revealLineAtTop(line)` to restore the top line.

## Line numbers

`lineNumbers={false}` hides the line numbers.

Pass a function to show your own text for each line instead. Use it for an excerpt that keeps the line numbers of its
file, or for relative line numbers. The function takes a line from 0, the same line `onLineNumberPress` reports, and
returns the text to show:

```tsx tabs
const caret = signal(0);
const relative = (at: number) => (line: number) => `${line === at ? line + 1 : Math.abs(line - at)}`;

<Editor
  value={source()}
  lineNumbers={relative(caret())}
  onSelectionChange={({ selections }) => caret.set(selections.at(-1)!.head.line)}
/>
```

```rust tabs
// Runs again when `caret` changes.
let caret = signal(0u32);
let relative = EditorLineNumbers::from_fn(move |line| match caret.get() {
    at if at == line => (line + 1).to_string(),
    at => at.abs_diff(line).to_string(),
});

editor()
    .value(move || Some(source.get()))
    .line_numbers(relative)
    .on_selection_change(move |all: &Vec<EditorSelection>| {
        caret.set(all.last().map_or(0, |s| s.head.line));
    })
```

- **Updates.** In TSX, pass another function to show other texts. Read the signal where you set the prop, as
  `relative(caret())` does. A signal read inside the function does not run it again. A Rust function runs again when a
  signal it read changes; it must not write signals.
- **Calls.** The editor calls the function for the lines in and near the view, the first line and the last line. It
  never calls it for every line of a long text.
- **Width.** The gutter fits the widest text it has shown, and at least two digits, in the editor's font. It gets wider
  when a wider text scrolls into view, and stays that wide when the text scrolls away. It gets narrower only when the
  texts, the function or the number of lines change.
- **First texts.** A Rust function's texts are there from the first frame. A TSX function's come just after the editor
  first shows, so the gutter can widen once then and move the text to the right.
- **Errors.** If a TSX function throws for a line, that line shows no text and the error is logged.
- **Wrapped lines.** Only the first row of a wrapped line shows its text.

## Breakpoints and context menus

A press on a line number reports `onLineNumberPress({ line })`, the place for a breakpoint the app draws as a decoration.
The secondary button (a right click, Control-click on a Mac) reports `onContextMenu({ position, x, y })`: the
position in the text under the pointer and the point in the root view, where the app opens its own menu. On touch
screens a long press, a double tap, a handle let go and a tap on the selection report it too, with `selection`: the
selection's box in the root view (`{ x, y, width, height }`), and `x` / `y` at its top middle, for the edit menu.

```tsx
<Editor
  value={source()}
  onContextMenu={({ x, y, selection }) =>
    Menu.popup(selection ? editItems : contextItems, { x, y })
  }
/>
```

```tsx
const breakpoints = signal<number[]>([]);

<Editor
  value={source()}
  language="py"
  onLineNumberPress={({ line }) =>
    breakpoints.set(breakpoints().includes(line) ? breakpoints().filter((l) => l !== line) : [...breakpoints(), line])
  }
  decorations={breakpoints().map((line) => ({ range: range(line, 0, 0), lineClass: "bg-red-500/15" }))}
  class="flex-1"
/>
```

## Language features

Suggestions, hover information, go to definition and code actions come from the app's language server. The editor
draws the completion list, the inline completion and the definition link itself, with their keys; for the rest it
gives the app the moments and the places, and the app draws its popups (an [`Overlay`](./overlay.md) anchored to a
`pageBounds`).

### Completion

With `completion`, the editor asks the app for suggestions and shows them as a list under the word being typed (above
it near the bottom of the window):

- Typing a letter, digit or `_` at the end of a word asks with `onCompletionRequest(event)`, trigger `"typing"`: `event`
  has its `id`, the caret's `offset` and `position`, the `query` (the word typed so far) and the `queryStart` offset
  where it starts. Each of `completionTriggerCharacters` (`["."]`, `["::", "<"]`) asks with an empty query after it,
  trigger `"character"` (and the `character`), and `showCompletions()` or `run("showCompletions")` asks at the caret,
  trigger `"invoked"`.
- The app answers with `presentCompletions(event.id, items)`. Each item is a language server's `CompletionItem` shape:
  `label`, and optionally `kind` (`"function"`, `"variable"`, `"class"`, ...), `detail`, `documentation`,
  `insertText`, `filterText`, `sortText`, `range` and `additionalTextEdits`. The answer to the latest request shows; an earlier one, or one
  for a word the caret has left, is set aside.
- Typing on filters the list in place: the query matches each item's `filterText` (else its label) as letters in
  order, in any case, words starting with the query first, then the closest matches, then by `sortText`. The matched
  letters stand out. Pass `incomplete: true` (`presentCompletions(id, items, true)`) for the editor to ask again as
  typing goes on.
- Up and Down (and Control+P / Control+N) move through the list, Page Up and Page Down by a page, Enter and Tab
  accept, Escape closes it. The pointer marks an item and a click (a tap on touch screens) accepts it. The selected
  item's `documentation` shows beside the list.
- Accepting replaces the item's `range` (else the query) with its `insertText` (else its label), as one step undo
  takes back, at the caret and at every other caret with the same text before it, and reports
  `onCompletionAccept({ item })`.
- To add an import with a completion, put the replacements in `additionalTextEdits`. Each entry has the same
  `{ range, text }` shape as `edit`. Use positions in the document at request time. The editor applies the extra
  edits once across all carets. One Undo restores the original text and selections. All ranges must be valid,
  disjoint and start at different positions. Otherwise the editor dismisses the item without changing the text
  or firing `onCompletionAccept`. Typing filters these items in place. The editor shifts the ranges to follow what
  you type and cancels acceptance if you edit inside an extra replacement.
- An item of kind `"snippet"` inserts an LSP snippet at the primary caret: `$n` and `${n}` are empty placeholders,
  `${n:default}` a placeholder with text, `${n|one,two|}` a choice (the first text), `${VAR:default}` a variable (`$VAR` and
  `${VAR}` insert nothing), `$0` the final stop, and `\$`, `\}` and `\\` escapes. A nested placeholder inserts its
  default text. The first placeholder is selected, Tab and Shift+Tab walk the stops, and placeholders with the same
  number are selected and edited together. `$0` (else the snippet's end) is last; Escape or an edit outside the
  placeholders ends the walk. Only `"snippet"` items are expanded; another item inserts its text as it is.
- The list closes as the caret leaves the word, on a space or other punctuation, when the editor loses the focus and
  when the caret scrolls out of view.

A pause in typing (`inlineCompletionDelay`, 300 ms by default) with no list showing asks for an inline completion:
`onInlineCompletionRequest({ id, offset, position })`. `presentInlineCompletion(id, text)` shows `text` at the caret in
a muted color, Tab inserts it, and Escape, an edit or a move clears it.

```tsx
let editor!: EditorRef;

<Editor
  ref={(r) => (editor = r)}
  value={source()}
  onChange={({ value }) => source.set(value)}
  language="ts"
  completion
  completionTriggerCharacters={["."]}
  onCompletionRequest={async (e) => {
    const items = await server.completion(e.position);
    editor.presentCompletions(e.id, items);
  }}
  onInlineCompletionRequest={async (e) => {
    editor.presentInlineCompletion(e.id, await assistant.suggest(e.offset));
  }}
  class="flex-1"
/>
```

### Hovers and presses

- `onHover(event)`: the mouse rests over a character with no button down (desktops and the web; a drag selects
  text). `event` has its `position`, its UTF-16 `offset`, the `range` of its word, the pointer's `pagePosition`, the
  word's `pageBounds`, the `modifiers` held and the `diagnostics` there, whose messages the app shows. Moving to
  another word reports the next hover at once.
- `onHoverEnd()`: the mouse left the word or the editor, or the text changed or scrolled under it.
- `onTextPress(event)`: a character was pressed, after the editor placed its caret: `{ position, offset, range,
  pagePosition, modifiers, clicks }`.
- `caretBounds()` and `rangeBounds(range)`: where the caret and a range are, `{ bounds, pageBounds }` (in the editor
  and in the root view): a popup of the app's opens there.
- `offsetAt(point)`: the offset in the text nearest `point`, in the root view's coordinates (as
  `onTextPress`'s `pagePosition`): a caret placement without a press — the boundary nearest the
  point, the start of its row left of the text, the end past a line's end. It follows scrolling
  and moving the views around the editor; `null` before the editor is laid out.

```tsx
const hover = signal<EditorHoverEvent | null>(null);

<Editor
  ref={editor}
  value={source()}
  language="ts"
  onHover={(event) => hover.set(event)}
  onHoverEnd={() => hover.set(null)}
  class="flex-1"
/>
<If when={hover()}>
  {(event) => (
    <Overlay anchor={event().pageBounds} placement="top" class="rounded-md border border-border bg-popover p-2">
      <Text>{event().diagnostics.map((d) => d.message).join("\n") || describe(event().range)}</Text>
    </Overlay>
  )}
</If>
```

### Go to definition and code actions

Holding Mod (Command on macOS and iOS, Control elsewhere) turns the words under the mouse into links, as in code
editors:

- With Mod held over a word (pressed while the mouse rests there, or the mouse moved there with it held), the editor
  asks with `onDefinitionRequest(event)`, trigger `"hover"`: `event` has its `id`, the character's `position` and
  `offset`, and the word's `range`. Answer with `presentDefinitionLink(event.id, range)` when the language server
  finds a definition: the range is underlined (the `definitionLink` part) and the pointer becomes a hand over it. The
  link goes when Mod is released, the mouse leaves it or the text changes or scrolls, or with `hideDefinitionLink()`.
  The answer to the latest request shows; an earlier one is set aside.
- A Mod-click on a word asks with trigger `"press"`; on the link the caret stays where it is. F12 (`goToDefinition`,
  `run("goToDefinition")`) asks for the word at the caret, trigger `"key"`. The app goes to the definition:
  `revealPosition` and `setSelections` for one in the same text, its own navigation for another file.
- Mod+. (`showCodeActions`, `run("showCodeActions")`) reports `onCodeActionRequest({ range, position, bounds })`: the
  primary selection (start first), the caret and its box. The app asks its language server for actions, shows its
  menu at `bounds.pageBounds` (a [`Menu`](./menu.md) or an `Overlay`), and applies the chosen one's edits with
  `edit(edits)`.

```tsx
let editor!: EditorRef;

<Editor
  ref={(r) => (editor = r)}
  value={source()}
  onChange={({ value }) => source.set(value)}
  language="ts"
  onDefinitionRequest={async (e) => {
    const target = await server.definition(e.position);
    if (!target) return;
    if (e.trigger === "hover") editor.presentDefinitionLink(e.id, target.originRange ?? e.range);
    else editor.revealPosition(target.range.start, true);
  }}
  onCodeActionRequest={async (e) => {
    const actions = await server.codeActions(e.range);
    const picked = await choose(actions, e.bounds?.pageBounds);
    if (picked) editor.edit(picked.edits);
  }}
  class="flex-1"
/>
```

## Size and scrolling

With `minRows` and / or `maxRows` the editor grows with its text: it is as tall as its rows, at least `minRows`
of them, and from `maxRows` on its text scrolls, as a message box or a cell of a notebook does. Otherwise the
app sizes it, and `scrollBeyondLastLine` lets the text scroll on past its last line: up to a screen (`true`, the
default), not at all (`false`) or a number of rows. As the caret moves, `cursorSurroundingLines` rows stay in view
around it. Dragging a selection past the editor's edges scrolls on, faster the farther out the pointer goes.

`revealLineAtTop(line)` puts the zero-based line at the top. A hidden line puts the first line of its fold at the
top. The editor clamps the position to the scroll range. The line stays at the top as layout settles, until the text
changes or the reader or app scrolls.

```tsx
function openFile(file: { text: string; folds?: EditorFoldRange[]; line?: number }) {
  value.set(file.text);
  editor.setFolds(file.folds ?? []);
  editor.revealLineAtTop(file.line ?? 0);
}
```

In a container with rounded corners, or under bars floating over the editor, `scrollbarInset` keeps the scroll bars
that far from the editor's edges, as a [scroll view's](./scroll.md) does; the text still scrolls under them. The
vertical bar and the overview ruler keep within its top, bottom and right, the horizontal bar (without `softWrap`)
within its left, right and bottom.

```tsx
<View class="flex-1 overflow-hidden rounded-xl border border-border">
  <Editor defaultValue={source()} language="rust" scrollbarInset={{ top: 8, bottom: 8 }} class="flex-1" />
</View>
```

`showWhitespaces` shows a `·` for each space and a `→` for each tab (the `whitespace` part), and `rulers` draws a
line at each of its columns (the `ruler` part), as guides of a line's length.

```tsx
<Editor
  defaultValue={message()}
  language="markdown"
  minRows={2}
  maxRows={8}
  rulers={[72]}
  showWhitespaces
/>
```

`onScroll({ offset, contentSize, size })` reports where the text is scrolled, with the keys of a
[`Scroll`](./scroll.md)'s: `offset` is `scrollOffset()`, `contentSize` what the text scrolls over and `size` the
viewport. Without `softWrap` the content is as wide as the viewport plus how far the text scrolls sideways; wrapped, it
is as wide as the viewport and `offset.x` is 0. It fires once the editor is laid out and again when one of them
changes: a scroll, a resize, an edit or a fold that changes the content's size. An editor under a title draws a line
or a fade at its top edge once the text scrolls under it:

```tsx
const scrolled = signal(false);

<View style={{ flex: 1 }}>
  <View class={scrolled() ? "h-px bg-border" : "h-px"} />
  <Editor
    defaultValue={notes()}
    language="markdown"
    softWrap
    onScroll={({ offset }) => scrolled.set(offset.y > 0)}
    style={{ flex: 1 }}
  />
</View>
```

## Methods

`ref={editor}` gives the editor's methods (`EditorRef`), for the app's buttons, menus and keys. Methods that return a
value (`value()`, `selections()`, `replaceAll()`, `canUndo()`, `caretBounds()`, `folds()`, ...) return a `Promise` of it in JS, so `await`
them: `const text = await editor.value()`. A method given a line past the text (`fold`, `scrollToLine`, `goToLine`,
...) changes nothing and logs a warning naming the method and the line. `scrollToLine`, `revealPosition` and `goToLine`
called before the editor is first laid out (from an effect on the ref as it mounts) scroll once it has a size; the
last one called wins, and `setScrollOffset` drops a waiting one.

| Method | Description |
|---|---|
| `focus()`, `blur()` | Takes the focus, or gives it up. |
| `value()` | `Promise<string>`: the text. |
| `setValue(value)` | Replaces the text, as an edit undo takes back. |
| `insert(text)` | Types `text` at each selection, as it is (brackets do not close). |
| `edit(edits)` | Applies `{ range, text }` replacements (ranges of the current text; one overlapping an earlier one is skipped) as one step undo takes back; the selections move with the text around them. Code actions and formatting edits go here. |
| `selections()` | `Promise<EditorSelection[]>`: every selection, `{ anchor, head }`, the primary (newest) last. |
| `setSelections(selections)` | Sets the selections (the last one primary) and scrolls the primary one into view. |
| `run(command)` | Runs a command, as its keys would ([Commands](#commands)). |
| `replace(text)` | Replaces the current match and selects the next. |
| `replaceAll(text)` | `Promise<EditorReplaceAll>`: replaces every match as one edit; `{ count }`, how many. |
| `fold(line)`, `unfold(line)` | Folds the lines under line `line` (from 0), or unfolds it. |
| `foldRecursive(line)`, `unfoldRecursive(line)` | Folds the fold on line `line` and every fold inside it, or unfolds them all. |
| `foldLevel(level)` | Folds every fold at nesting level `level` (1: the outermost). |
| `foldRange(range)` | Folds the lines of `range` (`{ startLine, endLine }`), wherever folds start. |
| `folds()` | `Promise<EditorFoldRange[]>`: the folded ranges, nested ones included. |
| `setFolds(folds)` | Folds exactly `folds`. |
| `scrollToLine(line)` | Scrolls line `line` into view, unfolding what hides it. |
| `revealLineAtTop(line)` | Places line `line` at the top. |
| `canUndo()`, `canRedo()` | `Promise<boolean>`: whether there is an edit to take back, or to do again. |
| `caretBounds()` | `Promise<EditorBounds \| null>`: the primary caret's box, `{ bounds, pageBounds }`, in the editor (its scrolling applied) and in the root view; `null` before the editor is laid out. |
| `rangeBounds(range)` | `Promise<EditorBounds[]>`: the boxes of `range`, one per row it covers. |
| `offsetAt(point)` | `Promise<number \| null>`: the UTF-16 offset in the text nearest `point`, in the root view's coordinates (as `onTextPress`'s `pagePosition`): the boundary nearest the point, the start of its row left of the text, the end past a line's end; `null` before the editor is laid out. |
| `scrollOffset()`, `setScrollOffset(offset)` | `Promise<Point>`: how far the text is scrolled; scrolls it to `{ x, y }`. |
| `visibleRange()` | `Promise<EditorRange>`: the text the viewport shows, from its first row's start to its last row's end. |
| `selectedText()` | `Promise<string>`: the primary selection's text. |
| `offsetToPosition(offset)`, `positionToOffset(position)` | `Promise<EditorPosition>`, `Promise<number>`: between UTF-16 offsets of `value()` and positions. |
| `revealPosition(position, center)` | Scrolls `position` into view, unfolding what hides it; to the middle with `center`. |
| `goToLine(line)` | Puts the caret at line `line`'s start (from 0) and scrolls it to the middle. |
| `showCompletions()` | Asks for completions at the caret, the word before it the query ([Completion](#completion)). |
| `presentCompletions(id, items, incomplete?)` | Answers completion request `id`: the list shows `items`, filtered by what has been typed since; with `incomplete`, typing on asks again. No items close the list. |
| `hideCompletions()` | Closes the completion list. |
| `presentInlineCompletion(id, text)`, `hideInlineCompletion()` | Answers inline completion request `id` with `text`, shown at the caret; clears it. |
| `presentDefinitionLink(id, range)`, `hideDefinitionLink()` | Answers definition request `id` (trigger `"hover"`): `range` is underlined as a link ([Go to definition](#go-to-definition-and-code-actions)); hides it. |

```tsx
let editor!: EditorRef;

<Button onPress={() => editor.run("toggleComment")}><Text>Comment</Text></Button>
<Button onPress={async () => save(await editor.value())}><Text>Save</Text></Button>
<Button onPress={async () => (await editor.canUndo()) && editor.run("undo")}><Text>Undo</Text></Button>
<Button onPress={() => editor.setSelections([{ anchor: { line: 0, column: 0 }, head: { line: 0, column: 0 } }])}>
  <Text>Go to the top</Text>
</Button>
<Editor ref={editor} value={source()} onChange={({ value }) => source.set(value)} language="rs" class="flex-1" />
```

### Commands

`run` takes the editor's commands by name (`EditorCommand`):

| Commands | What they do |
|---|---|
| `moveLeft`, `moveRight`, `moveUp`, `moveDown`, `moveWordLeft`, `moveWordRight`, `moveLineStart`, `moveLineEnd`, `movePageUp`, `movePageDown`, `moveDocumentStart`, `moveDocumentEnd` | Move the carets. |
| `selectLeft`, `selectRight`, `selectUp`, `selectDown`, `selectWordLeft`, `selectWordRight`, `selectLineStart`, `selectLineEnd`, `selectPageUp`, `selectPageDown`, `selectDocumentStart`, `selectDocumentEnd` | Extend the selections. |
| `moveToMatchingBracket` | To the bracket matching the one at the caret. |
| `selectAll`, `selectLine`, `selectWord`, `selectNextOccurrence`, `selectPreviousOccurrence`, `selectAllOccurrences` | Select. |
| `moveSubwordLeft`, `moveSubwordRight`, `selectSubwordLeft`, `selectSubwordRight` | Move or extend by part of a word (camelCase humps, snake_case parts). |
| `moveParagraphUp`, `moveParagraphDown`, `selectParagraphUp`, `selectParagraphDown` | Move or extend to the blank line before or after the paragraph. |
| `expandSelection`, `shrinkSelection` | Grow the selections by a unit, or back. |
| `undoSelection`, `redoSelection` | Back to the selections before the last move, or forward again. |
| `splitSelectionIntoLines` | One selection per line of each selection. |
| `addCaretAbove`, `addCaretBelow`, `singleSelection` | Add a caret; back to one selection. |
| `deleteBackward`, `deleteForward`, `deleteWordLeft`, `deleteWordRight`, `deleteToLineStart`, `deleteToLineEnd`, `deleteLine` | Delete. |
| `newline`, `newlineBelow`, `newlineAbove`, `indent`, `outdent`, `toggleComment`, `toggleBlockComment` | Lines, indentation and comments. |
| `sortLinesAscending`, `sortLinesDescending` | Sort the selected lines (every line with only a caret). |
| `transformToUppercase`, `transformToLowercase`, `transformToTitleCase` | Change the case of the selections (a caret: its word). |
| `trimTrailingWhitespace` | Remove the whitespace at the end of every line. |
| `moveLinesUp`, `moveLinesDown`, `duplicateLinesUp`, `duplicateLinesDown`, `joinLines`, `transposeCharacters` | Rearrange. |
| `undo`, `redo` | Undo and redo. |
| `fold`, `unfold`, `foldAll`, `unfoldAll` | Fold at the caret's line, or everything. |
| `foldRecursive`, `unfoldRecursive` | Fold the caret's fold and every fold inside it, or unfold them. |
| `foldSelection` | Fold the lines of each selection that spans several. |
| `findNext`, `findPrevious` | Select the next or previous match of `search`. |
| `findWithSelection` | Report the selected text for the find bar (`onFindWithSelection`). |
| `copy`, `cut`, `paste` | The clipboard. |
| `showCompletions` | Ask for completions at the caret ([Completion](#completion)). |
| `goToDefinition` | Ask for the definition of the word at the caret (`onDefinitionRequest`, trigger `"key"`). |
| `showCodeActions` | Ask for the code actions at the selection (`onCodeActionRequest`). |

## Styling the parts

`class` and `style` style the editor's box. `classes` takes Tailwind classes by part and `styles` inline styles by
part; a part's classes come after its own default styles, so they win, and its `styles` win over its classes. The font
is set with `fontFamily`, `fontSize` and `lineHeight`, which the editor measures its text in; like every text, it grows
with the user's text size (`fontScale()`), and the rows grow with it.

```tsx
<Editor
  value={source()}
  onChange={({ value }) => source.set(value)}
  language="tsx"
  fontFamily="JetBrains Mono"
  fontSize={14}
  lineHeight={22}
  class="flex-1 rounded-lg border border-border"
  classes={{
    gutter: "bg-muted",
    lineNumber: "text-xs",
    activeLine: "bg-yellow-500/10",
    selection: "bg-blue-500/30",
  }}
  styles={{ caret: { backgroundColor: "#f59e0b", width: 3 } }}
/>
```

| Part | What it is | Default |
|---|---|---|
| `gutter` | The column of line numbers and fold markers | 12pt before the numbers, 4pt after the markers |
| `lineNumber` | Every line number | Right-aligned, `muted-foreground` |
| `activeLineNumber` | The numbers of the lines with a caret, after `lineNumber` | `foreground` |
| `foldMarker` | The marker of a line where a fold starts | `⌄`, `›` folded, `muted-foreground` |
| `overviewRuler` | The overview ruler along the right edge, while a decoration has a mark there | none |
| `content` | The text area beside the gutter | 4pt before the text |
| `line` | Every row of text | |
| `activeLine` | Behind the rows of the lines with a caret, below the scroll indicators | `muted`, faint |
| `selection` | Behind selected text | A tint of `primary` |
| `caret` | The carets | 2pt wide, `foreground`, blinking |
| `composition` | The text an input method is composing | Underlined |
| `searchMatch` | The matches of `search` | Translucent amber |
| `currentSearchMatch` | The match the selection is on, after `searchMatch` | Stronger amber |
| `matchingBracket` | The bracket at the caret and its partner | A 1pt border |
| `indentGuide` | A guide per indentation level | A 1pt line of `border` |
| `foldPlaceholder` | What a folded line shows after its text | ` ⋯ `, `muted-foreground` |
| `placeholder` | Shown while the text is empty | `muted-foreground` |
| `diagnosticError` | The line under an error | `destructive` |
| `diagnosticWarning` | The line under a warning | Amber |
| `diagnosticInfo` | The line under an information | Blue |
| `diagnosticHint` | The line under a hint | `muted-foreground` |
| `unnecessaryText` | The text of an `unnecessary` diagnostic | `muted-foreground` |
| `deprecatedText` | The text of a `deprecated` diagnostic | Struck through |
| `whitespace` | The marks of spaces and tabs (`showWhitespaces`) | `·` and `→`, `muted-foreground` at 60 % |
| `ruler` | The lines of `rulers` | A 1 point line of `border` |
| `selectionHandle` | The knobs of the handles at the ends of a touch selection | A 10pt dot of `primary`; on iOS it ends a 2pt stem along the end's line, of the knob's color |
| `selectionHandleStart`, `selectionHandleEnd` | The start's knob (above its line) and the end's (below), after `selectionHandle` | |
| `completionMenu` | The completion list's box | `popover`, a 1pt `border`, rounded, a shadow |
| `completionItem` | Every item of the list | A row's height, 8pt of padding |
| `selectedCompletionItem` | The selected item, after `completionItem` | `accent` |
| `completionMatch` | The letters of a label the query matched | Semibold, `primary` |
| `completionDetail` | An item's detail, after its label | Right-aligned, `muted-foreground` |
| `completionKind` | An item's kind, before its label | A short name (`fn`, `var`, `cls`), `muted-foreground` |
| `completionDocumentation` | The selected item's documentation, beside the list | As `completionMenu`, at most 320pt wide |
| `inlineCompletion` | The inline completion at the caret | `muted-foreground` |
| `definitionLink` | The underline of the definition link | A 1pt line of `primary` under the text |

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `value` | `.value(..)` | `string` | | The text, controlled by the app (set it again from `onChange`). |
| `defaultValue` | `.default_value(..)` | `string` | | The first text, when the editor keeps its own. |
| `language` | `.language(..)` | `string` | plain text | A language's name, alias, extension or file name ([Languages](#languages)). |
| `placeholder` | `.placeholder(..)` | `string` | | Shown while the text is empty. |
| `readOnly` | `.read_only(..)` | `boolean` | `false` | The text is selected and copied, not changed. |
| `autoFocus` | `.auto_focus(..)` | `boolean` | `false` | Takes the focus when it appears. |
| `lineNumbers` | `.line_numbers(..)` | `boolean \| ((line: number) => string)` | `true` | The gutter's line numbers. A function returns the text of each line, from 0 ([Line numbers](#line-numbers)). |
| `softWrap` | `.soft_wrap(..)` | `boolean` | `false` | Long lines wrap at the editor's width. |
| `tabSize` | `.tab_size(..)` | `number` | the language's | The columns of a tab and of an indentation level. |
| `hardTabs` | `.hard_tabs(..)` | `boolean` | the language's | Indents with tabs. |
| `folding` | `.folding(..)` | `boolean` | `true` | Indented lines fold with the gutter's markers. |
| `foldRanges` | `.fold_ranges(..)` | `EditorFoldRange[]` | by indentation | Where folds start, the app's ([Folding](#folding)). |
| `highlighting` | `.highlighting(..)` | `boolean` | `true` | The built-in syntax highlighting ([Your own highlighting](#your-own-highlighting)). |
| `autoClose` | `.auto_close(..)` | `boolean` | `true` | Brackets and quotes close as they are typed. |
| `autoIndent` | `.auto_indent(..)` | `boolean` | `true` | A new line keeps the indentation and indents after an opening bracket. |
| `activeLine` | `.active_line(..)` | `boolean` | `true` | The rows of the lines with a caret are highlighted. |
| `indentGuides` | `.indent_guides(..)` | `boolean` | `true` | The guides of indentation. |
| `scrollBeyondLastLine` | `.scroll_beyond_last_line(..)` | `boolean \| number` | `true` | The text scrolls on past its last line: up to a screen (`true`), not at all (`false`) or that many rows. |
| `scrollbarInset` | `.scrollbar_inset(EdgeInsets { .. })` | `Partial<Edges>` | | Keeps the scroll bars this far from the editor's edges ([Size and scrolling](#size-and-scrolling)). |
| `fontFamily` | `.font_family(..)` | `string` | the theme's `font-mono` | The font the text is drawn and measured in. |
| `fontSize` | `.font_size(..)` | `number` | `13` | The font size, in points. |
| `lineHeight` | `.line_height(..)` | `number` | `20` | The height of a row, in points; in a terminal a row is one Cell. |
| `search` | `.search(..)` | `EditorSearch` | | What to find ([Find and replace](#find-and-replace)). |
| `diagnostics` | `.diagnostics(..)` | `EditorDiagnostic[]` | `[]` | Problems to mark ([Diagnostics](#diagnostics)). |
| `decorations` | `.decorations(..)` | `EditorDecoration[]` | `[]` | Ranges the app styles or shows as labels ([Decorations](#decorations)). |
| `gutterDecorationsWidth` | `.gutter_decorations_width(..)` | `number` | `3` | The width of the gutter's strip of decorations' marks, in points. |
| `blocks` | `.blocks(..)` | `EditorBlock[]` | `[]` | Room between lines for the app's content ([Blocks](#blocks)). |
| `renderBlock` | `.render_block(..)` | `(block: EditorBlock) => JSX.Element` | | The content of a block in view. |
| `classes` | `.classes(..)` | `EditorClasses` | `{}` | Tailwind classes by part. |
| `styles` | `.styles(..)` | `EditorStyles` | `{}` | Inline styles by part, over the classes. |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | | What screen readers call the editor. |
| `showWhitespaces` | `.show_whitespaces(..)` | `boolean` | `false` | Spaces and tabs show as `·` and `→`. |
| `rulers` | `.rulers(..)` | `number[]` | `[]` | Columns to draw a vertical line at. |
| `minRows` | `.min_rows(..)` | `number` | | The editor grows with its text from this many rows ([Size and scrolling](#size-and-scrolling)). |
| `maxRows` | `.max_rows(..)` | `number` | | The editor grows with its text up to this many rows, then scrolls. |
| `cursorSurroundingLines` | `.cursor_surrounding_lines(..)` | `number` | `1` | The rows kept in view above and below the caret. |
| `completion` | `.completion(..)` | `boolean` | `false` | The editor asks for suggestions and shows them as a list ([Completion](#completion)). |
| `completionTriggerCharacters` | `.completion_trigger_characters(..)` | `string[]` | `[]` | What else asks for completions as it is typed. |
| `inlineCompletionDelay` | `.inline_completion_delay(..)` | `number` | `300` | Milliseconds typing pauses before an inline completion is asked for. |
| `pasteBehavior` | `.paste_behavior(PasteBehavior::Report)` | `"insert" \| "report"` | `"insert"` | What a paste does: `"insert"` inserts the pasted text after reporting `onPaste`; `"report"` inserts nothing, so the app handles what `onPaste` reports. Images and files are never inserted. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | | The editor's box. |

## Events

| Event | Rust | Description |
|---|---|---|
| `onChange` | `.on_change(\|change: &EditorChange\| ..)` | The text changed: `{ value, edits }`, the whole new text and the [separate edits](#the-text) that made it. |
| `onSelectionChange` | `.on_selection_change(\|selections: &Vec<EditorSelection>\| ..)` | The selections changed: `{ selections }`, every one, the primary last. |
| `onFocus`, `onBlur` | `.on_focus(\|\| ..)`, `.on_blur(\|\| ..)` | The editor took or lost the focus. |
| `onSearchChange` | `.on_search_change(\|result: &EditorSearchResult\| ..)` | The search's matches changed: `{ result }`, a `{ count, current, error }`. |
| `onLineNumberPress` | `.on_line_number_press(\|line: &u32\| ..)` | A line number was pressed: `{ line }`, the line, from 0. |
| `onContextMenu` | `.on_context_menu(\|event: &EditorContextMenuEvent\| ..)` | The secondary button was pressed over the text, or a touch selected text: `{ position, x, y, selection? }`. |
| `onHover` | `.on_hover(\|event: &EditorHoverEvent\| ..)` | The mouse rests over a character ([Language features](#language-features)). |
| `onHoverEnd` | `.on_hover_end(\|\| ..)` | The hover ended. |
| `onTextPress` | `.on_text_press(\|event: &EditorTextPressEvent\| ..)` | A character was pressed: with its word, the modifiers and the clicks. |
| `onFindWithSelection` | `.on_find_with_selection(\|query: &String\| ..)` | `findWithSelection` ran: `{ query }`, the text for the find bar's query. |
| `onFoldChange` | `.on_fold_change(\|folds: &Vec<EditorFoldRange>\| ..)` | The folded ranges changed: `{ folds }`, every one, nested ones included. |
| `onCompletionRequest` | `.on_completion_request(\|event: &EditorCompletionRequest\| ..)` | The editor asks for completions: `{ id, offset, position, query, queryStart, trigger, character? }` ([Completion](#completion)). |
| `onCompletionAccept` | `.on_completion_accept(\|event: &EditorCompletionAcceptEvent\| ..)` | An item was accepted and inserted: `{ item }`. |
| `onInlineCompletionRequest` | `.on_inline_completion_request(\|event: &EditorInlineCompletionRequest\| ..)` | Typing paused: `{ id, offset, position }`, for an inline completion. |
| `onDefinitionRequest` | `.on_definition_request(\|event: &EditorDefinitionRequest\| ..)` | The editor asks for a definition: `{ id, position, offset, range, trigger }` ([Go to definition](#go-to-definition-and-code-actions)). |
| `onCodeActionRequest` | `.on_code_action_request(\|event: &EditorCodeActionRequest\| ..)` | The user asked for code actions: `{ range, position, bounds? }`. |
| `onScroll` | `.on_scroll(\|e: &EditorEvent\| ..)` | The text scrolled, or it or the viewport changed size: `{ offset, contentSize, size }`, as a `Scroll`'s (`EditorEvent::Scroll(offset, content_size, size)` in Rust). It fires once the editor is laid out and again when one of them changes ([Size and scrolling](#size-and-scrolling)). |
| `onPaste` | `.on_paste(\|e: &PasteEvent\| ..)` | The user pasted: `{ text, html, files, tooLarge, uris }`, the same payload as [`Input`](./input.md)'s `onPaste` (`files` as `File`s, local files' `file:` URLs). Fires before the `onChange` of any text inserted. |

## Accessibility

Screen readers call the editor by its `accessibilityLabel`; its focus is a text input's, so the platform's text
services (input methods, dictation, soft keyboards) work in it. The platform also receives the whole document as the
editor's text value, with the primary selection's range and bounds, so screen readers can read the text and where the
selection is.

## Related

- [TextView](./text-view.md): documents of Markdown and HTML, whose code blocks share the editor's syntax colors.
- [DiffView](./diff-view.md): the changes between two texts, in the editor's syntax colors.
- [Input](./input.md): single and multiline text fields with the platform's own editing.
- [`keymap`](../modules/nsh.md#keymap): the app's keys for the editor's commands.
- [`nsh/base`](../modules/nsh-base.md): the other base components.
