# RichEditor

`RichEditor` is `nsh/base`'s rich text editor. Its kernel (`crates/nsh-base/src/rich_editor/`) follows ProseMirror's
architecture: a document whose structure a schema defines, changes as steps grouped into transactions, immutable
editor states, commands, plugins, and adapters to the formats apps store. The kernel is headless: it depends on no view
and is tested on its own; the native view renders its states and turns the platform's input into transactions.

## Credits

The kernel is a Rust port of [ProseMirror](https://prosemirror.net) (`prosemirror-model`, `-transform`, `-state`,
`-commands`, `-schema-list`, `-history`, `-keymap`, `-inputrules`, `-gapcursor`, `-dropcursor`, `-tables`; MIT,
© Marijn Haverbeke and others), and the extension layer follows [Tiptap](https://tiptap.dev) (MIT, © Tiptap GmbH):
data structures, algorithms, names, options and command semantics come from them, and their MIT licenses apply to
what is ported. A module ported from one names its source in its module doc; keep that when adding one.

## Modules

| Module | What it holds |
|---|---|
| `model/` | `Schema` (node and mark types from a `SchemaSpec`, content expressions compiled to `ContentMatch` automata), `Node`, `Fragment`, `Mark`, `Slice`, `ResolvedPos`, `NodeRange`; `Node::replace` after ProseMirror's `replace.ts`; ProseMirror's JSON shape |
| `transform/` | `Step` (an object-safe trait: `ReplaceStep`, `ReplaceAroundStep`, `AddMarkStep` / `RemoveMarkStep`, `AddNodeMarkStep` / `RemoveNodeMarkStep`, `AttrStep`, `DocAttrStep`), `StepMap` / `Mapping`, `Transform` and the structure helpers (lift, wrap, split, join, `replace_step`'s fitter) |
| `state/` | `EditorState`, `Transaction`, `Selection` (text, node, all, custom), plugins and decorations |
| `commands/` | prosemirror-commands and prosemirror-schema-list: `Command`s over a state and an optional dispatch, `chain_commands`, `base_keymap` |
| `extensions/` | optional behavior as plugins: `history`, `keymap`, `input_rules`, `markdown` (Markdown shortcuts as you type, Markdown paste and copy, mapped by `MarkdownNames`); `starter`, the optional starter schema (paragraphs, headings, quotes, code, lists, images, the common marks) with its keymap and input rules |
| `tables/` | prosemirror-tables: `TableMap`, `CellSelection`, `fix_tables`, the `table_editing` plugin, the table commands and Tiptap's table node specs (see "Tables") |
| `details` | a foldable block (`details`): Tiptap's `details` / `detailsSummary` / `detailsContent`, the summary a block edited in place, the fold kept by the view (`extensions::kit::details_kit`, not in the starter) |
| `formats/` | `DocFormat`: `JsonFormat`, `PlainTextFormat`, `MarkdownFormat` (names mapped by `MarkdownNames`; GFM task items read as `taskList` / `taskItem`, a run of them splitting a bullet list, and write as `- [x]` / `- [ ]`; Markdown read to 64 levels of blocks and inline content, deeper content as its text, so a paste of thousands of nested quotes cannot run the stack out), the clipboard's `slice_to_text` / `slice_from_text` |

The starter schema requires a paragraph at the start of each list item. When the reader fills in an empty
paragraph before another block, the writer puts that block on the indented line immediately below the marker.
A blank line there would end the item.

Blank lines can separate items in one Markdown list. The writer alternates `.` and `)` between adjacent ordered lists
and `-` and `+` between adjacent bullet or task lists of the same type. Each container starts its own sequence.

The Markdown writer uses backtick fences for code blocks. It writes backticks and ASCII whitespace in a
language as character references. This keeps the language in one token and line endings out of the code.

At the start of a paragraph line, the writer encodes the first space or tab as `&#32;` or `&#9;`.
The reference prevents Markdown from consuming the indentation or starting a new block. At the end of a
paragraph or before a soft break, it encodes the last space or tab so Markdown keeps the whitespace and
does not turn the soft break into a hard break. These rules also apply to copied inline content.
Explicit hard breaks and code keep their usual Markdown forms.

Markdown trims both ends of a heading. After closing the inline marks, the writer encodes the outermost
space or tab at each end as `&#32;` or `&#9;`. This keeps the whitespace in both ATX and setext headings.

## Documents defined by the schema

The kernel knows no node or mark by name. A document's types, their content (`"paragraph+"`, `"inline*"`,
`"(heading | paragraph) block*"`), groups, attributes with defaults and validation, allowed marks and mark exclusion
are the schema's, written in Rust (`SchemaSpec`) or JSON (`SchemaSpec::from_json`). The first block type is the
default one (what `Enter` creates, what fills required content). `starter` is a schema like any app's, not a part of
the kernel; formats and commands take type names or types as parameters.

When bold and italic start together, the Markdown writer opens the longer run first within the enclosing
marks and keeps schema order for ties. Closing both and reopening bold would write `*****`, which can leave
literal asterisks on import. If a link or strikethrough splits the run, a character reference keeps an
internal space or tab inside the reopened emphasis.

The Markdown writer moves leading and trailing Unicode spaces outside emphasis and strikethrough
delimiters, as it does for spaces and tabs. The delimiters then touch the text, and adjacent words
stay searchable in the Markdown source. If a delimiter would touch a soft break, a character
reference keeps the space next to the break inside the mark. A link whose label consists of
Unicode spaces moves with its label when the enclosing mark has to close before it.

## Steps and transactions

Every change is a step: it applies to a document or fails, has a `StepMap` that maps positions across it, inverts
against the document it applied to, maps over other changes, may merge with the next one and serializes to JSON. A
`Transform` collects steps, the documents between them and the mapping of all of them; a step that fails leaves the
transform unchanged. Code that maps a few positions through part of a transform's mapping right away (the steps since a
command began) borrows it (`Mapping::slice_ref`, `slice_from_ref`); `Mapping::slice` copies every map, which in a loop
over blocks, cells or history items costs the square of the steps.

A `Transaction` is a transform with the state's selection, stored marks, metadata and an origin
(`TransactionOrigin`: user, input, paste, drop, remote, history, plugin, API). One user action is one transaction: a
keystroke, a paste, a command, an IME commit. `EditorState::apply_transaction` applies it atomically: plugins'
`filter_transaction` may refuse it, the new document must pass `Node::check` against the schema, and plugins'
`append_transaction` results are applied too, or nothing is (`StateError`).

## Positions

Positions are ProseMirror's linear positions: a text counts its length, a leaf node one, a node with content its two
boundaries. Text lengths are UTF-16 code units, as the platforms' text systems and JS count them (texts are stored as
UTF-8; `model::utf16_to_byte` converts). Commands and the view move by grapheme clusters, never inside one, and never
split a surrogate pair. An exception is a Backspace key in a script typed a code point per key (Hebrew,
Arabic and the scripts beside them up to U+08FF, the Indic scripts from Devanagari to Sinhala, Thai, Lao,
Tibetan, Myanmar, Khmer): it takes the code point before the caret alone (a vowel sign, a virama, the last
letter of a conjunct) and leaves the rest of the cluster (`backspace_len`, which judges a cluster by its
first code point). What it leaves of a conjunct can join the consonant after the caret, and the caret is
then inside that cluster. A deletion the platform makes in the sink is replayed as the Backspaces that
take as much (`replayed_backspaces`, `exact_deletion`), so an on-screen keyboard that takes a vowel sign
leaves its letter too. They are counted in the textblock's text before the caret when that ends with the
text deleted, since the sink can start inside a cluster of it, and in the sink's text otherwise, as for
a range iOS announces away from the caret; the last of them takes the rest of a cluster that goes whole.
A text selection's head has an `Affinity` (upstream, downstream) that says on which side of a
line wrap or a bidi boundary the caret shows. Left and Right (with
Shift too) go through the text in its stored order, except on Linux in a textblock with right-to-left text:
there the caret goes the way the key points on screen, as in `GtkTextView` (`Geometry::visual_step`, from the
painted carets), and leaves a line at the side its paragraph reads to. Deleting and moving by words keep the
stored order. Positions shift with every change: anything that must outlive edits
(comments, anchors, collaboration) keeps an id in a node's attributes or a mark, never a position, or maps its
positions through each transaction's `mapping`.

## Editor state

`EditorState` is immutable and cheap to clone. It holds the schema, the document, the selection, the stored marks (the
marks the next typed text gets, set by toggling a mark at a cursor and cleared when the selection moves), the plugins
and their states, and a revision that counts applied transactions. `apply` returns a new state; the old one stays
valid, which is what history, diffing and the view's updates rely on. States read from and write to JSON.

## Selections

`Selection` is `TextSelection` (anchor and head in inline content), `NodeSelection` (one selectable node),
`AllSelection` (the whole document) or a custom kind an extension implements (`CustomSelection`: table cells, gap
cursors). Every kind maps through changes, gives its content as a `Slice`, replaces it, and has a bookmark that maps
without a document. `Selection::near` / `find_from` find a valid selection where a position is not one.

## Plugins

A plugin is an `Arc<dyn PluginSpec>` with a unique `PluginKey`; two plugins with one key are an error when the state is
created. Its hooks:

- State: `init_state` when the state is created, `apply_state` for each applied transaction, in plugin order.
- `filter_transaction`: any plugin may refuse a transaction before it applies.
- `append_transaction`: after a transaction (or a round of them) applies, each plugin in order may return one more,
  seeing only the transactions it has not seen. Rounds repeat until no plugin appends; more than 64 rounds is
  `StateError::AppendLoop`, so two plugins answering each other cannot hang the editor.
- Events: `handle_key_down`, `handle_text_input`, `handle_paste` are asked in plugin order and the first that returns
  `true` consumes the event; the view's default handling runs only when none does. Keymaps and input rules are plugins
  of this kind, so their order in the plugin list is their priority.
- `decorations`: inline, view and node decorations the view draws without changing the document.
- `view_created` / `view_updated` / `view_destroyed`: the plugin's part of a view's life.

Asynchronous work (a link preview, a spell check, a server's answer) never edits a stored state: when the result comes
back it builds a new transaction against the state current then, maps positions it remembered through the changes
since (or looks nodes up by id), checks that what it targets still exists, and dispatches.

## Node views

A node type can have a node view: native UI for a node (an image with a caption, an embed, a math block, a checkbox in
a task item). Its contract:

- `create(node, decorations)`: the view for a node.
- `update(node, decorations) -> bool`: the node changed; `false` has the view recreated.
- `editable_content_slot`: where the node's content renders and stays editable, if it has any; without one the node is
  an atom the view treats as one unit.
- `select` / `deselect`: a node selection takes or leaves the node.
- `handle_event(event) -> bool`: events inside the view; `true` keeps them from the editor.
- `destroy`: the view is gone.

A node view never mutates its node: an attribute change (a resized image, a toggled checkbox) is a transaction
(`set_node_attribute`), so it is undoable, mapped, collaborated and checked like any other change.

An app's TS extension renders its atoms with `addNodeView` (`js/node_views.rs`). `createRichEditor` calls it once and
registers a `JsNodeView` for the type; the JS function cannot live in a `Send + Sync` node view, so it stays in a
thread-local table the view indexes. Its element is a `Renderer` the editor's host renders with the function itself
(`Renderer::__js_fn`): unlike a prop's function, it is called once per key with props reading the latest value (a
signal behind a `Proxy`), and a value that differs is set in place, nothing is made again. Both runtimes render it
under the owner the editor's host was made under, so a node view sees the context around the `RichEditor`. The value is the node's
JSON and whether it is selected, never its position, and an element made again for the same node (every span of a
block is, as text is typed before it) shares the props' state through its key (`b<block>` or `i<block>.<leaf>`), so
its value stays equal and no JS runs. `getPos` reads a position a Rust effect keeps (JS reads no Rust signal);
`updateAttributes` and `deleteNode` dispatch transactions. Inline views report their widths for the geometry; an
edit before them moves them all, and `layout_rev` goes up once for all of them, in a task.

A view decoration (`Decoration::view(pos, side, render)`, ProseMirror's `Decoration.widget`) draws the app's view in a
line without a node: one unit of the drawn text, none of the document. `spec.key` is its identity, as in ProseMirror:
decorations with the same key and side are equal and draw as one, so the row keeps its element whatever function comes with the
next set, wherever in its block it is then (`SpanKeys::sync`); without a key the function itself (`Arc::ptr_eq`) and the `class` are compared, so a mapped or cloned set
keeps it and one made anew does not. `DecorationViewCx::pos` reads the row's offset when asked. In JS the
component goes through the same table and `Renderer` as a node view's function, with props that never change
(`RichDecorationViewProps`).

## The native view (`rich_editor/view/`)

`RichEditor` (`nsh/base`) is a Rust component over an `EditorSession` (`view/session.rs`): the one live editor the
view and the app share (`Arc<Mutex<…>>`, `Send + Sync`). The session holds the state, applies transactions
(`dispatch`, or the app's `set_dispatch_transaction` committing with `update_state`), runs commands (`run`, `can`,
`is_active`) and notifies subscribers; `focus` / `blur` are requests to the views showing it. The JS class crosses
through `SessionJs` (`set_session_js`), the `editor` prop's decoder. Without an `editor`, the view makes its own
session from `schema` / `content` JSON and built-in `plugins` by name (`starter`, `history`, `baseKeymap`,
`markdown`).

Data flows one way. The view subscribes to the session (on the engine thread; changes made on other threads show
with the next one made there) and on each new state: gives the document's blocks ids (`controller.rs` `Tree`: a block
keeps its id while it is the same node, or the node at its index with its type), collects the plugins' decorations
and reports `change` (the revision only: the document is read on demand, `docJson()`) and `selectionChange`.

Rendering (`render.rs`): a scroll view of the content box, holding the selection's boxes, the blocks, the
placeholder and the caret. The scroll view is `flex: 1 1 auto` in the root, so the root sizes as CSS's `height:
auto`: without a height it is the content's height (the core lays the blocks' texts out in the same commit as the
edit), a `max-height` shrinks the scroll view, which scrolls from then on, and a set height or flex size is filled
as before. A block is a view keyed by id whose classes and styles are its node's
part (`classes.nodes` / `styles.nodes` by type name, then `type[attr=value]`), node decorations' `class` and `style` (CSS,
`parts::css_style`) and the `selectedNode` part; a decoration's `style`, as every declared style, wins over
classes, the `selectedNode` part's included. Containers hold their children's views; the children of a node whose spec's `extra.listMarker`
is `"bullet"` or `"ordered"` (the starter's lists) carry a marker the view draws in the `bulletMarker` or `orderedMarker` part, absolutely
placed in the indent before the item (`•`, `◦`, `▪` by bulleted depth, or the number from the list's
`extra.listMarkerStart` attribute, `order` by default), as TextView places its markers; it is not in the document and
takes no positions; a task item (`extra.render = "task"`) is a row of a `Checkbox` filling the `taskCheckbox` part's
box, whose indicator holds a `✓` in the `taskCheckmark` part while `checked` and the app gives that part classes or a
style (without it nothing is drawn, as before the part existed), and its content; a textblock is one text whose spans are its texts with
their marks' parts (`classes.marks`), split at inline decorations (their `class`); inline leaves are their one-unit
`leafText` (a line break), attachments (their node view), their `renderText` as a span of their part (a mention's
`@name`, still one position: a press inside it lands on its nearer side), else a box of their part; view decorations are
attachments: a box with their spec's `class` around what their function renders. A node view (`node_view.rs`: `NodeView`, registered in `NodeViews` or a
plugin's `node_views` as an `Arc<dyn NodeView>`) renders a node type's blocks: `create` makes the element, which
follows `cx.node()` while `update` returns true; `editable_content_slot` puts the editor's rendering of the content
(`cx.take_content()`) inside it, measured in the block's box (a block moved by an edit before it carries it along)
and again when its frame in its parent or the block's size changes; otherwise the node is an atom selected and moved
over as a unit. The only looks of the view's own are the caret (2 points, the theme's `foreground`), the selection (the
theme's selection color), the placeholder (`muted-foreground`) and the composition (underlined), each a part the app
restyles.

Long documents (`render.rs`, `doc_blocks`): past 300 top-level blocks the view mounts only the top-level blocks within
1.5 viewports of the visible part, in steps of 16, plus the ones the selection is in when they are near, between two
spacers whose heights come from the blocks' last measured frames (the measured average where a block was never
mounted). Shorter documents mount every block. The window follows document changes, the selection, the scroll offset,
and the viewport. It takes new top-level frames and the content inset together after layout (`doc_frames_rev`).
Each block's height and its distance to the next (`Geometry::measure_blocks`) are kept while it is not mounted. One that
changes by no more than a device pixel keeps its old value: frames are rounded to device pixels where they are, the
spacers decide where that is, and following the rounding never comes to rest. The upper spacer leaves out the space
above the first mounted block (its margin and the gap), which stands there already.

Geometry (`geometry.rs`): maps document positions to laid-out coordinates and back by querying each textblock's
`TextGeometry` (`Text::on_text_layout`, which translates UTF-16 offsets across synthetic span-padding spacers
internally), so the caret, selection boxes, inline leaves, and hit tests follow the app's real fonts, mixed styles,
attachments, and padding without re-shaping. A position at a wrap shows at the upper line's end with
`Affinity::Upstream`. `TextGeometry::line_boundary` supplies both edges; the editor skips trailing break
spaces only on a soft wrap. The platform still places the caret and draws the selection.
The view reports `contentSizeChange({ contentSize })` (as `Input`'s `onContentSizeChange`) when the laid-out
document's size changes, at most once per engine frame. `contentSize` is the full flow extent in points, including
offscreen blocks and independent of the viewport's minimum height; it excludes the `content` part's padding.
Scrolling does not report (`onScroll` does). The event stops at idle and its pending task is canceled with the view.
Rust uses `RichEditor::on_content_size_change`, whose listener receives
`RichEditorEvent::ContentSizeChange { content_size }`.

Scrolling uses the core's `watch_scroll` on the editor's vertical scroll view. `onScroll` reports its offset,
scrollable content size, and viewport once laid out and whenever they change. The scrollable size includes the
content box's padding and minimum viewport height.
Selection reveal also reveals the target box in the scroll views around the editor: a hidden box the reveal
places at the `scroll_target_rect` it reveals (`reveal_target`, next to the caret) is passed to the core's `Reveal` with nearest alignment
and no animation, so an auto-height editor inside a scroll view keeps the caret in view as it grows; the editor's
own scroll view keeps its `scroll_margin` behavior.

`RichEditorApi` addresses one view even when multiple views show the same session. `set_scroll_offset` queues an offset
and `scroll_to_position` queues a document position. Both use the same post-layout scheduling as caret reveal.
`scroll_to_position` uses the line or node's bounds. Outside the render window it starts with the top-level block's
estimated bounds and corrects the alignment after layout. The internal estimate uses the virtual spacers' pitches
and the document wrapper's inset. At a shared block boundary, a position jump targets the next block's start.
A mounted block far from the viewport can have no layout either: the core renders and lays out what a scroll view holds
as it comes near (`unlaid_rect`). Both requests then go to an estimate first, a few times at most, and to the exact
place once the text is laid out; after a second without a layout the request is dropped, so it cannot move the view later.
Selection reveal uses the preceding block's end, where a node selection's head can fall.

Input (`controller.rs`): as the code `Editor`, an invisible native input at the caret (the sink) takes typed text
and input methods. The sink is the editor's one stop of Tab; the content box takes the pointer only
(`focusable(false)`), and a press in it focuses the sink. For screen readers the sink is the editor's text box and the
content box is no element (`accessible(false)`): every platform makes a view that takes presses a button, which VoiceOver
on iOS read before the text box, named by the text drawn in it. The drawn text (each textblock's text view, a list's
markers, with the inline images, node views and mark views drawn in that text) is hidden from accessibility, since the
sink's value reads it: an inline image as its `alt`, an inline node view as its node's `render_text` (what a node view's
own elements would say is not read). What else the box holds is reached on its own: a task's checkbox, a `details`
marker, a block image's `alt`, the app's block node views and `content_layer`. Without an `accessibility_label`, the `placeholder` names the
sink, as a text box's names it on the web. The keyboard is the sink's, so the editor's
`input_accessory` (`inputAccessoryViewID`) is set on the sink, as an `Input`'s, and so are `auto_correct` and `auto_capitalize` (`autoCorrect`, `autoCapitalize`; both off by default, as the sink was before the props): a word the keyboard corrects is a change that replaces sink text, replayed as below, and the text the sink holds before the caret on iOS, macOS and Android is what the keyboard reads to correct and to capitalize.
Neither applies in a code block (a textblock whose spec is `code`): a memo over the selection, which it watches only
while the app asks for either, turns them off there, and the iOS input reloads a focused keyboard whose traits changed
(`reloadInputViews`, once an IME composition ends). The keyboard's prompt over a word it will correct is not
drawn: the iOS sink gives no rect for its text, which is not where the editor draws it; the keyboard's bar offers
the correction. A node selection of a block atom has no caret: the sink is at the node's box, where a platform
that scrolls a field into view as it focuses it (a browser) finds it, and scrolling the selection into view
(`scroll_into_view`) brings the node in whole, as ProseMirror scrolls a node selection's DOM node. The sink's changes
are replayed at the caret as the code `Editor`'s are (`sink_text.rs`), except that a deletion is replayed as the
Backspaces that take the text deleted, not as one per grapheme, and a caret the
platform moves in the sink without a key (an input method that puts its caret between the brackets it typed) moves
the editor's by as much, within the textblock and over text the document shows the same way. The sink is emptied
when the caret moves and once it holds 256 bytes; on iOS it is set to the text of the caret's textblock before it
instead (`sink_context`, 128 bytes at most), as UIKit's keyboard repeats a held Delete (and speeds up to words) only
over text it sees before the input's caret; on macOS to the last 8 bytes of it (whole characters), what input methods
that put a space between Chinese and Latin text read before the caret, and no more: the sink is a point wide, so each
character it holds is a line of it, and the candidates open where its text ends. Because `empty_sink` can run more than
once before the platform's next text report (for example a caret move or 8-byte context refill applied by AppKit,
followed by a `Backspace` whose replacement `InputValue` is dropped when the next character lands first), `Sink::emptied`
keeps both the text the platform last reported and any intermediate context values until the next `sink_edited`, matching
the longest prefix the platform's text still extends. The platform's text stays while it still ends with that text, or is a
shorter end of it that is not empty (a held Delete in a sink of 128 bytes leaves it shorter than the context, which reaches
further back): setting it again would stop the held Delete. A platform drops a value that arrives after the user typed (iOS's
`Input::set_value`) without telling the engine, so while `Sink::emptied` keeps a text, a move of the sink's caret waits
50 ms for the text of an edit made there, as a forward move waits for an insertion's; a move followed without one shows
the platform holds the value, and the kept texts are dropped (`follow_sink_caret`). Android and GPUI report an edit's caret
after its text (UIKit and AppKit before it), so an app that answers the edit with a transaction (a space put before an "@")
may have the sink set to another text by then: that caret is the edit's (`Sink::edited_caret`), not a move in the new
text, and is not followed. Since the sink holds text, a deletion in it can read the same on either side of the
caret ("hello" to "helo"): iOS says where it deletes (`onKeyPress`'s `start` and `end`, from
`shouldChangeTextInRange:`), and that deletion is taken as Backspaces at the editor's caret (`exact_deletion`) rather
than read from the texts; one away from the caret (the platform's caret and the editor's parted) is made at the caret
too, and the sink set again. UIKit reports the caret a deletion leaves, at the range's start, before the deletion's
text, which the engine can take a turn later: the editor does not follow that caret (`sink_selection`), or its own
would step back over the text about to go and the deletion, made there, take the character before it ("abcd|" to
"ab|d"). Typed text goes to plugins' `handle_text_input` (input rules), else is inserted with the stored
marks (origin `Input`). A change that deletes and types at once (autocorrect, a picked suggestion) is one replacement
of the text it deletes when the caret's textblock reads that text there (`sink_replace`), as ProseMirror applies a DOM
text change: `handle_text_input` with its range, else `insert_text` over it, which keeps the replaced text's marks
(`marks_across`), the caret after the new text. Replayed as Backspaces and typing, a bold word corrected whole would
take the marks before it. iOS says what a correction replaces (`onKeyPress`'s `key`, the new text, with `start` and
`end`), and a text that bears that out is read against the text the sink was set to (`is_replacement`): a correction
at its start can share nothing with it ("i" to "I"), and read from the texts alone, as typed into the text the
platform reported before the sink was set, would go in after the word ("iI"). UIKit reports the caret after the new
text before that text, which the engine can take a turn later: the editor does not follow it (`sink_selection`), as
for a correction that shortens the word it falls inside the old word, and the change read there would leave the caret
before the word's end ("helllo" to "hell|o"). The caret of an announced edit is skipped only until the edit's text, the
next key or a caret the editor follows (`follow_sink_caret`), so an edit whose text never comes does not keep a later
move there from being followed.
While an input method composes, its text shows in the line at the caret with the block's
typography, and the document waits; the caret is drawn after it, as a native text view draws it after its marked
text (on its line, also where the text after it wraps to the next), while the sink (where the candidates open) stays
at its start. The commit is one transaction tagged with the composition's id (`composition`
meta, which the history groups). `RichEditorEvent::CompositionChange(bool)` (Rust
`.on_composition_change`, JS `onCompositionChange({ composing })`) reports each view's start/end transitions,
including cancellation, after its session flag, held input and composition signal are updated. Updates within an
active composition keep the same state and emit no further transition. Starting and canceling composition leave
the document and transaction revision unchanged; a text commit remains a normal transaction. Observers can retain
the view while composing and release it on the end notification. While the editor cannot be edited (`editable` false,
the session's `editable` / `setEditable(false)`, or a plugin's `editable`), the sink still takes text and the document keeps it out: each sink change that inserts
text reports `RichEditorEvent::ReadonlyInput` (Rust
`.on_readonly_input`, JS `onReadonlyInput()`), with no payload,, so an app can offer editing to a soft keyboard's
typing, which arrives as no key. It is sent from `sink_edited`, once per change of the sink (a composition's commit
once, before the end's `CompositionChange(false)`), not from `text_input`, which the ref's
`insertText` also calls. A change that only deletes (a soft keyboard's Backspace) and pastes report nothing: the
event is for typed text, a hardware keyboard's Backspace and Mod+V arrive as keys an app can bind, and the touch
menu of a read-only editor offers no Paste. A hardware Return is a bound key too, so only a software keyboard's return
reports. A change that replaces sink text (autocorrect, a picked suggestion) reports again. Keys: the view binds, while focused, every keystroke a keymap could use (`keys.rs`)
and offers each as a `KeyEvent` to the selected node's view, the plugins' `handle_key_down`, the base keymap, then
copy / cut / select all and the caret movement (graphemes, words, line ends, lines and pages by geometry, keeping the
goal x, the document's ends). A hard line ends after its spaces and before the break (both units of a CRLF).
On an empty line its end is its start, with downstream affinity, so moving to the end and deleting back to the
start stays on that line. Left or Right onto a selectable inline atom a node view draws selects it as a node
first and the next press moves past it (`inline_node_beside`, prosemirror-view's `selectHorizontally`): the node view
shows it as `selected`, the caret being hidden. An atom drawn without a node view (a built-in image), or whose spec
turns `selectable` off (a mention, a hard break), is stepped over as one character. An Escape none of them takes collapses
a selection to its head; with nothing selected, in a terminal, it blurs the editor, so the focus can leave it, and elsewhere it
passes the key on to the binding below the editor's (`KeyBindingHandle::pass_on`), so the app's Escape shortcut
runs (Escape stays bound for the plugins' own, a suggestion's). With no such binding, an Escape inside a dialog goes
back in its window (`Command::Back` to the window's root, from the core's `pass_key`), as one nothing used would: the
platform took the key for the editor's. Any other key left at the end goes on to the app's bindings the same way, an app's
Command+S, unless it repeats while held (`Rv::pass_on`). What follows the plugins is `key_default`. A key a JS plugin
captured (`captureKeys`) is taken at once, so the press never waits for JS; `hand_back_later` awaits the handler's
answer and, when it is `false` (ProseMirror's `handleKeyDown` returning `false`), runs `key_default` for the key in
the focused view, outside a composition, unless the document or selection changed meanwhile (a key typed after it):
the hand-back is dropped then rather than act on a place the user has left. The keyboard's trackpad on iOS 17 and later (the space bar held, two
fingers on an iPad's keyboard) moves the editor's caret, not the sink's: the sink listens to the internal
`onFloatingCursor` (`EventKind::FloatingCursor`: `phase` `start`, `move` or `end`, and `position`, the trackpad's point
in the sink), so UIKit's floating cursor, which walks the caret through the text the sink holds, does not run
(`Rv::floating_cursor`). Only the point's moves count: each puts the caret at the text nearest the caret's middle at the
start moved by as much (`hit`, anywhere in the document, scrolled into view), as a text view's floating cursor. The
point goes as far as the content box's edges or, along a table's rows, as the table's first and last columns
(`table_reach`), which the table scrolls to show; a move past them moves the start on, so turning back moves the caret
at once. When the caret's table scrolls sideways to show it, the start moves with what the table shows
(`Floating::table`), or the caret would run a column ahead at each move. The caret is drawn steady meanwhile, the sink
keeps the text it held at the start, and the end (or the sink's blur, as UIKit reports the end to the input that has the
focus then) sets the sink to the text before the caret. During a composition the trackpad leaves the caret alone. iOS 15
and 16 bound the trackpad's point to the sink, a point wide, so there the input does not report it and UIKit's floating
cursor runs (`reports_trackpad`).
Presses: a node view's `handle_event`, the plugins' click hooks (`handle_click_on` per ancestor, then
`handle_click`, double and triple likewise), then a caret (Shift extends), a word, the textblock or a node selection (a press inside an inline node view's box
selects its node without Shift or Mod: `inline_view_at`, after prosemirror-view's `selectClickedLeaf`; an inline
view's box is the range box the text engine placed its attachment at);
a caret the pointer places at the caret's own position (a press or tap on it) keeps the stored marks, as in
prosemirror-view, which dispatches no equal selection (`updateSelection`); the position decides, since such a press
may change the caret's affinity;
a drag extends through `create_selection_between`, and past the viewport's top or bottom it scrolls the view on a timer (the code `Editor`'s `AutoScroll` and `edge_speed`) and extends again at each step;
a drag from a press that selected a node keeps the node selected, and moves nothing, until the pointer gets past the
node (`at_pressed_node`), so a click whose pointer wobbles is still a click. Paste: HTML through `transform_pasted_html` and the
`clipboard_parser` (else the schema's), read by `DomParser::parse_from_clipboard`: HTML an editor copied carries
`data-pm-slice` and comes back as the copied slice (its open depths, its whitespace, wrapped in its context again,
at most as deep as HTML is read),
other HTML is fitted to the selection (`parse_with_context`); else text through `transform_pasted_text`,
`clipboard_text_parser` (else `slice_from_text`, its text with the stored marks when set and only else the marks at the
selection: a format chosen with nothing selected goes on pasted text as on typed text, where ProseMirror's paste takes
only the latter); then `transform_pasted`, `handle_paste`, else a replace of the selection (origin `Paste`).
A paste with nothing in it (a terminal's, with only an image on the clipboard) asks `handle_paste` alone, with an empty
slice, as ProseMirror does; unhandled, it changes nothing.
A JS plugin's paste hooks (`RichEditorPlugin.transformPasted` / `handlePaste`; `PluginSpec::__js_hooks` hands them
to the view) cannot run in the paste event, where JS is not running: when a plugin has one, pastes queue
(`Rv::pastes`) and one task (`drain_pastes`) takes them in order through the same steps, awaiting each JS hook
(`Callback::call_async`). After each await it checks the state: a document or selection changed meanwhile means the
content was made for another place, so the paste starts over from the current state (dropped after three tries);
Rust hooks so always see the current state. Typing never waits; a paste waits a JS turn.
`EditorSession::paste_html` / `paste_text` (JS `pasteHTML` / `pasteText`, ProseMirror's) take the same steps
(`parse_paste`, `paste_transaction`, shared with the view) without the JS hooks: they are what a `handlePaste` calls
to go on with content it cleaned up, and a JS hook could only answer a turn later.
(images with their bytes, `file:` URLs from a file manager) go to the app as `onPasteFiles` and insert nothing,
as Tiptap's file handler leaves them to its `onPaste`. Files dropped on the desktops are the host's `onFileDrop`
(a component's host takes a view's file drop events, `ComponentHostProps`): the root listens only when the app
does, the sink belongs to that destination as any input does, and the document and selection stay. Copy
(ProseMirror's; also a cut and the touch edit menu's Copy and Cut): the selection's slice through each plugin's
`transform_copied`, put on the clipboard as text and HTML in one write (`set_clipboard_item`): the text by
`clipboard_text_serializer`, else `slice_to_text`; the HTML by the schema's `DomSerializer` and
`serialize_for_clipboard`, which records the slice's open depths and context in `data-pm-slice` as ProseMirror does,
so ProseMirror and Tiptap editors read it back too.
A press while an input method composes first ends the composition where it was typed (`Rv::after_composition`), as in a native
text field, and is made once the text is laid out with the commit.

Touch screens (`view/touch.rs`, after the code `Editor`'s `touch.rs`): a tap places the caret as a press does, a
double tap (two taps within 300 ms and 24 points, or the platform's click count) selects a word and a triple tap the
textblock; a long press selects the word under the finger, or places the caret where the finger is off every word
(a space, past a line's end), and arms a sweep: the content claims the touches as the finger moves
(`claim_touches(on_move)`, kept from the scroll views) and extends the selection by whole words from the pressed one.
The range a gesture made is the touch selection; while it is the selection and the editor has the focus, a handle
(a 32-point wide hit area holding the `selectionHandle` knob, above the start's line and below the end's, and, but on
Android, a 2-point stem of the knob's color along the line) stands at
each end and moves that end as a finger drags it, scrolling the end into view. Anything else that changes the
selection drops it (`Rv::touch_follow`, from `take_state`). On Android a tap also shows the insertion handle under the
caret (`caret_handle`), whose hit area covers the caret's line: a double tap's taps that land on
it are handed to the text (`Rv::end_caret_drag`) and select the word on that line. The system's edit menu opens on the sink
(`ElementRef::open_edit_menu`, `Command::OpenEditMenu`: `UIEditMenuInteraction` on iOS, a floating `ActionMode`
on Android) over the selection when the long press's finger lifts, after a sweep, a double tap, a handle let go and
a tap on the selection, and at the caret after a long press on blank space or a tap on the caret. As gpui-kit's
input, it offers Cut, Copy, Paste and Select All and leaves out what cannot apply (`touch::menu_actions`): Cut and
Copy without a selection, Cut and Paste in a read-only editor, Select All when everything is selected. The bounds
are the session's selection, which the view may not have rendered yet, grown by the knobs' room above and below
while handles show, so the menu leaves them free to take a finger. Paste is the sink's own (its `onPaste`, with
HTML and files); Cut, Copy and Select All come back as `EventKind::EditAction` and run as the keys' commands do.

The bubble menu (`bubbleMenu`, a slot): an empty box over the selection's lines, or its node's box for a node
selection (`Rv::selection_box`; a block atom has no text or caret to go by), inside the
content box so it scrolls with the text, anchors an `overlay()` holding the app's content (`bubbleMenuPlacement`,
`bubbleMenuOffset`); the overlay flips and stays on screen as the core's overlays do. Whether it shows is the app's:
it passes the slot while it wants the menu.

The content layer (`contentLayer`, a slot): a box over the whole content box, after everything the editor
draws (`render.rs` `content_layer`), so what the app places in it scrolls with the text in the same frame: a
block's handle in the margin, a marker beside a node. The box takes no press (`pointer-events: box-none`); its
children do. The app places them in the content box's points, which `nodeRect(pos)` (a block's box) and
`coordsAtPos(pos)` answer in.

Tables (`view/table.rs`): the tree walk flattens a table (a node whose spec's `extra.tableRole` is `"table"`): its
cells, row after row, are the table's children; rows have no view. The table's block is a grid (`grid()`): a column
per column of its `TableMap`. The grid measures the rendered cells, including inline node views, with
`fit-content(20rem)` for each automatic track (`minmax(min-content,auto)` with `fullWidth`: the grid is as wide as the
scroll view, so the free space stretches those tracks, long text wraps, and a column that cannot wrap overflows the
grid and scrolls; when every column has a width, the last one's track is `minmax(<width>,auto)`, so the table never
shrinks below the editor's text after the last resize; a drag narrowing that column while it is drawn wider than its
width, which would show nothing, saves nothing, while narrowing it in a table wider than the editor is saved). The
table's hit bounds reach its last cell, so the handles of columns past the editor's edge still resize. A saved `colwidth` or live resize sets a track to that width, at least
`cellMinWidth`. Each row fits its content and is at least its saved `height`. The horizontal scroll view gives the
grid room to measure its contents and scrolls when it is wider than the editor. Each cell is placed at its map slots (`col-start` / `col-end` /
`row-start` / `row-end`, so spans and rowspans need no row views) and takes its node part as other blocks do. The
default look is the theme's: the table's top and left borders and each cell's right and bottom ones (`border`, 1
point), cells padded 8 × 4, header cells on `muted`. A cell selection paints no text boxes: each selected cell holds a
box of the `selectedCell` part (the theme's selection color), and `selection_box` is the cells' union.

Presses and keys in tables: a press inside a cell hits that cell's textblocks only (`Geometry::hit_in`: a neighbor
beside it may be nearer), and a press on a cell's or table's own padding places the caret rather than selecting the
cell. Up and Down on a cell's first or last visual line go to the cell above or below at the goal x (with no such
cell, the keymaps' `arrow` leaves the table); Tab and Shift-Tab are the `table` extension's keys. Over the content,
`controls` draws the tables' handles while the document can be edited: on desktops a 6-point band on each column's
right border and each row's bottom border (`resizable`; the last column's when `lastColumnResizable`; a press anywhere
on a band resizes, including the half of the last column's or row's band past the table's edge), the column- or
row-resize cursor, its line (`tableResizeHandle`, the theme's `primary`) on hover and while dragged; a drag previews
the new size in the grid's tracks and commits `setColumnWidth` / `setRowHeight` once on release (at least
`cellMinWidth`, rows 16 points). The current cell gets a column grip on the table's top border and a row grip
on its left border (bars of the `tableGrip` part, the theme's `muted-foreground`). The hovered cell takes precedence
over the selection. In a scrolling table the viewport clips the column grip and its left edge anchors the row grip. A press selects the column or row (a cell selection). A drag on desktops shows the drop line
(`tableDropIndicator`, `primary`) and moves the column or row with `moveTableColumn` / `moveTableRow` on release.
A grip let go before the pointer moved `DRAG_SLOP` (4 points, in any direction) is a press, reported after its
selection as `RichEditorEvent::TableMenu` (`onTableMenu`, `RichEditorTableMenu`: the table's position, the `row`
or the `column`, and the grip's box in the root view as `bounds`, where an app's menu is placed);
a drag, a gesture the platform takes away (`cancel_table_press` on the responder's termination) and a grip the
document lost before the release (its table or line gone) report none.
On touch screens a tap on a grip reports at once (a finger never drags a grip). As in common web editors, the
row or column ends up selected either way: NSH selects it at the press, so a drag shows what it carries.
Table gestures come before the content box's selecting (`Rv::table_target` at the press).

Each table's handles and grips are a region of their own (`table_controls`), placed from that table's layout alone
(`Rv::table_layout`). Every block reports its frame in an event of its own, so a region over all the tables, run again
on `layout_rev`, laid every table out again for each block: the first commit of a long document with tables grew with
its square. A table's region follows its own revision (`Rv::watch_table`), which `Rv::table_moved` moves when the
table's frame, a cell's frame, or the frame or inset of a box around it changes (`Tree::tables` lists the
document's tables in order, and `Tree::table_holders` those in each other box), and the selection's table
(a memo of its block) wakes only the two tables a change of it concerns. The drop line is a region of its own too
(`drop_line`).

The controls are in a layer of their own over the content box, out of the document's flow. In a scroll view that culls
its content, an `each` makes its rows past the 32nd later, and the core sizes their placeholders as the views in the
flow beside them: beside the document's wrapper, every table past the 32nd added the document's whole height to the
scroll range. The layer also holds an empty view placed absolutely, so the core asks for those rows at once
(`Core::size_placeholders`), also when no table has controls yet (no resize handles, or the caret elsewhere).

Each drawn table is memoized once per table node change (`Rv::track_table` -> `TableMemo` / `TableData` in
`view/table.rs`, unified under the table block id for both plain tables and `editable_content_slot` node views).
`TableData` seeds its `Arc<TableMap>` from `EditorState::table_map` (so maps already built by `fix_tables` or
toolbar `can()` checks are reused) and computes column `widths`, per-cell `rects`, and `CellPlacements` in a single
pass. Separate `placements` and `widths` memos keep `CellPlacements::eq` and `Vec<Option<Points>>` equality stopping
downstream cell and track updates when text changes inside a cell, while `Rv::table_data` updates `latest` on demand
regardless of reactive flush order between `doc_blocks` and `controls` / `active_grips`. `layout_of`, `active_grips`,
`line_selection`, `stretched`, and `table_vertical` all read `TableData` (falling back to `EditorState::table_map` for
unmounted tables), and `Rv::selected_cells` memoizes the active `CellSelection`'s block ids so keystrokes outside a
cell selection wake zero cells.

Screen readers get the editor as its sink's text box (`render.rs` `DocText`, nsh#5292): the sink's accessibility value
is the document as it shows, each leaf read as it is drawn (a one-character `leaf_text` such as a line break's, else
the type's `render_text`, a mention's `@name`, else an inline image's `alt`, `read_leaf`) and each textblock, or block
leaf with text, a line of its own
(`Fragment::text_between_with` with a `"\n"` separator), with the selection as UTF-16 offsets of it
(`DocText::offset`). The text is kept per top-level block and read again only for the blocks a change replaced; the
break before a block depends on a block before it taking a line, so a block leaf without text (a rule) takes none.

## The JS API (`rich_editor/js/`)

```tsx
import { createRichEditor, RichEditor, history, keymap, inputRules, markdownRules, markdown, toggleMark } from "nsh/base";

const editor = createRichEditor({ schema, doc, plugins: [history(), keymap({ "Mod-b": toggleMark("bold") }), inputRules(markdownRules()), markdown()] });
editor.run(toggleMark("bold")); editor.can(toggleMark("bold")); editor.isActive("bold");
editor.dispatchTransaction = (tr) => editor.applyTransaction(tr);

<RichEditor editor={editor} class="…" />;
```

- `RichEditorSession` (`#[class]`) holds an `EditorSession` and the schema; `createRichEditor` makes one, and the
  session's `SessionJs` bridge (registered by `js::register`) turns an instance into the view's `editor` prop.
  States, documents, selections and transactions cross as JSON only when the app asks, typed by declared interfaces
  (`RichNodeJSON`, `RichTransactionJSON`, ...; `json.rs`). `defineSchema` reads `nodes` / `marks` objects in the JS
  object's key order (`JsIn::keys`), since serde_json's maps sort their keys.
- Commands and kernel plugins are data (`RichCommand`, `RichPluginSpec`, `RichInputRule`: `JsObject`s made by
  `toggleMark(..)`, `history(..)`, `markRule(..)`, ...), resolved against the editor's schema when they run or the
  editor is made (`commands.rs`, `plugins.rs`). `chain` runs commands on the states each leaves and dispatches their
  steps as one transaction; `first` is ProseMirror's `chainCommands`.
- `insertContent(content, format?)` (the command object and the session method) is not the registry's
  `insertContentAt`: plain text is read by `slice_from_text`, Markdown and JSON become a `Slice::max_open`, and all
  of them go through `Selection::replace`, so a paragraph produced by a document format splices into the text around
  the caret while structure that cannot fit stays in blocks. An HTML string is the exception: it is parsed by
  `DomParser::parse_insert_fragment` and inserted with Tiptap's `insertContent` algorithm, since HTML can represent
  bare inline content and Tiptap's string input is HTML. `pasteHTML` / `pasteText` remain the paste algorithms.
- `RichEditorPlugin` (`#[class]`) is a plugin whose behavior is the app's. Its callbacks live in a thread-local table
  of the engine thread (`HookRef`), since the kernel's plugins and the session are `Send + Sync`. Captured keys are a
  native keymap consumed while `capturing` is set, reported to JS with `post`; decorations travel
  under the plugin's key in a transaction, as Rust values (`set_meta_any`: a component is no JSON, and
  `dispatchTransaction` may commit the transaction later) beside the JSON the hooks see, and the plugin maps them
  natively; `filterTransaction` / `appendTransaction` are called
  with `Callback::call` only inside the app's own synchronous calls (`CallGuard`), so the platform's input never
  waits for JS. They run outside the session's lock, so they may read the editor (the state from before the
  transaction); a dispatch from inside one is refused (`StateError::DispatchInHook`). `dispatchTransaction` is called in the app's calls and posted for input; the Rust transaction waits
  under its `id` until `applyTransaction` takes it, keeping its Rust metadata (history).
- Methods that may run JS hooks (`run`, `dispatch`, `setContent`, ...) take `this: Instance<Self>` rather than a
  borrow, so a hook calling the editor again (`applyTransaction` from `dispatchTransaction`) is not re-entrant.

## Extensions: the Tiptap layer

The kernel is ProseMirror; the layer apps and third parties build with is Tiptap's: an **extension** contributes, in
one unit, to the schema (node and mark types, attributes on other types), the commands, the keymap, input and paste
rules and plugins, ordered by priority. NSH keeps Tiptap's names and semantics and changes one thing: logic is Rust,
JS describes.

- **`Extension`** (`extensions/extension.rs`): `name`, `kind` (`Extension`, `Node`, `Mark`), `priority` (100 by
  default, `DEFAULT_PRIORITY`; higher first, as Tiptap's `sortExtensions`), `options` (JSON), `top_node`, and parts
  that are functions of the options, set with builder methods named as Tiptap's hooks:
  - the schema stage: the node or mark spec (`Extension::node` / `Extension::mark`, `with_node_spec`),
    `add_global_attributes` (`GlobalAttributes`: attributes added to, or replacing those of, other types),
    `add_extensions` (children);
  - the runtime stage, from an `ExtensionContext` (name, options, the built `Schema`, the editor's
    `CommandRegistry`): `add_keyboard_shortcuts`, `add_input_rules`, `add_paste_rules`, `add_plugins`
    (`addProseMirrorPlugins`); and `add_commands` (name → `CommandFactory`), `add_storage`.
  `configure(options)` deep-merges into the options (`merge_options`, Tiptap's `mergeDeep`); `with_options` gives
  defaults under what was configured; `extend()` is a copy whose parts the builders replace (keep a clone to call the
  parent's). Every part is an `Arc`'d `Send + Sync` function, so extensions are cheap to clone and share.
- **`ExtensionManager`** resolves a list: `resolve` flattens each extension followed by its children, sorts stably by
  priority and refuses duplicate names (`ExtensionError::DuplicateName`); `schema_spec` collects the nodes and marks
  in that order (the first `top_node` names the document) and applies the global attributes; the commands are the
  built-in registry's plus every extension's, later ones replacing earlier ones. The runtime order is Tiptap's
  (`runtime_order`: the list reversed, then sorted by priority), so an app's extension listed after the starter kit
  binds before it and the core runs last. `plugins()` is the input rules' plugin, the paste rules' plugin, **one**
  keymap plugin merging every extension's bindings in runtime order (`merge_keymaps`: a key's commands run until one
  applies), then each extension's plugins. One merged keymap rather than Tiptap's one plugin per extension: the
  keymap tries a binding with Shift spelled out before the shifted character's, and that must hold across
  extensions (`Mod-Shift-b`, the quote, over bold's `Mod-B`). `with_core` puts the core extensions first
  (`core_extensions`: `keymap`, the core keymap and `clearDocument`).
- **The built-in extensions** (`extensions/kit.rs`): `document` (`doc`), `paragraph`, `text`, `heading` (`levels`),
  `blockquote`, `bullet_list`, `ordered_list`, `list_item`, `task_list`, `task_item` (`nested`), `code_block`
  (Tiptap's code block options), `code_block_highlight` (`defaultLanguage`; `code_block_highlight_with` adds the
  Rust-only `detect_language` guess for blocks naming no language, the view's only), `hard_break` (`keepMarks`), `horizontal_rule`, `image` (a block; `inline`, false, puts it in the text. Documents saved with images in a paragraph are split at them as they are read: `formats/block_image.rs` for JSON and Markdown, `trim_textblock` for HTML), the marks `bold`, `italic`,
  `strike`, `code`, `underline`, `link`, `highlight`, `subscript`, `superscript`, `text_style`, and `text_align`
  (`types`, `alignments`, `defaultAlignment`: a global attribute), `history` (`depth`, `newGroupDelay`),
  `trailing_node` (`node`, `notAfter`), `typography` (each replacement `false` or a string), `list_keymap`; each with
  its Tiptap commands (`toggleBold`, `toggleHeading({ level })`, `toggleBulletList`, `setTextAlign`, ...).
  `starter_kit()` brings them all, in the starter schema's order; an option named as one (`document` for `doc`,
  `history` or `undoRedo`) set to `false` leaves it out, an object configures it. `builtin(name)` finds one. The
  starter's plain functions (`starter::schema`, `schema_spec`, `keymap`, `plugins`, `input_rule_list`,
  `paste_rule_list`) are made from the same pieces, the schema and plugins by a manager of the core and the kit.
  Link's autolinking, CharacterCount and Suggestion are plugin factories with options structs (below); an extension
  wraps one with `Extension::new("characterCount").with_options(...).add_plugins(|cx| ...)`, reading its options
  struct from `cx.options`.
- **By name**: `register_extension(name, make)` registers an extension on the engine (a `global`), and
  `extension_named(name)` finds it, else a built-in one. An app's crate registers from its `#[native_module]`
  function with `registry.rich_extension(name, make)` (`RichExtensionRegistry`, which runs `register_extension` in
  the set's setup); JS gets it with `richExtension(name, options)`.
- **Commands** are named (`toggleHeading`, `setLink`, ...) with JSON arguments: an extension's `commands` map a name
  to a Rust factory `fn(args) -> BoxCommand`. JS runs them as data, `command("toggleHeading", { level: 2 })` (or the
  typed helpers `nsh/base` exports), composes them with `chain` / `first`, and asks `can`. Commands never take a JS
  closure: one would run QuickJS on the input path. App crates add extensions, and so commands, plugins and node views
  in Rust, through their UI set (`#[native_module]`), which registers them by name for JS to use.
- **Queries** are native: `isActive(name, attrs)`, `getAttributes`, `getMarkRange`, `findParentNode`, `coordsAtPos`,
  `posAtCoords`, `selectionRect`; JS reads them on the revision it listens to (`on("revision", …)`). The three geometry queries answer
  in points of the editor's content box (the box that scrolls, so its scroll offset is already in them) from the
  last view that mounted the session (`ViewGeometry`, registered by the controller); with no view they answer
  nothing. `pageCoordsAtPos` / `posAtPageCoords` answer the same in page (root) points, for UI an app places
  outside the editor (a block handle): the view keeps the content's page offset, measured after each layout of the
  content and as a handle drag starts, and moved by the scroll since.
  Scrolling an ancestor or a sibling's layout can move the editor on the page with every editor-local frame
  unchanged, so the view also measures its placement when its viewport lays out and after each page query
  (`Rv::place`, one measurement in flight): a query after such a move answers by the new placement a frame
  later, with no app call. Local coordinates, document and selection remain unchanged.
  A query's position outside `0..=doc.content.size` throws a `RangeError` (ProseMirror's `resolve`;
  `RichEditorSession::check_pos`), never a `null`: `null` is an answer (no node after the position, no view, no
  such parent). `run` / `can` throw a `TypeError` for a command, node or mark type the editor does not know.
- **Handle drags** (Tiptap's drag handle, ProseMirror's `view.dragging`): `dragBlock(pos, page)` selects the block
  at `pos` (a table too, though a press does not select one) and carries it closed, or, pressed inside a selection over
  several of its siblings, all of them, `dragTo(page)` moves the drop
  cursor and `endDrag()` drops it, removing the source, as one undo step; the app's handle sends its pointer's
  page points (`ViewRequest::DragBlock` / `DragTo` / `EndDrag`). The drop goes before or after the innermost block
  at the pointer's height whose parent takes the block, by the half the pointer is over, wherever the pointer is
  across (the handle sits in the gutter); off every block, beside the nearest block that takes it, so a list item
  dropped below its list stays in it. A selection dragged with Mod held across blocks covers them whole on release
  (Tiptap's NodeRange), ready for the handle to carry. The view tells the session its focus (`isFocused`, `focus` / `blur` events) and honors `setEditable`.
- **Events**: `revision` (the session's subscribers: `{ revision }` after every change, from any source), `create`, `update`, `selectionUpdate`, `transaction` (a summary), `focus`, `blur`, `paste`, `drop`,
  `delete`, `destroy`, posted to JS after the fact.
- **Formats**: JSON (Tiptap's document JSON loads as is), Markdown (each type's form declared by its extension), HTML
  (parse rules and `toDOM` per type, `DomParser` / `DomSerializer`; `format: "html"` reads `content` and `setContent`, `getHTML()` writes), text (`renderText` per type).
- **JS face** (`js/extension_api.rs`): `createRichEditor({ extensions: [StarterKit.configure({ heading: { levels:
  [1, 2, 3] } }), Underline], content, editable })`. The built-in extensions are classes whose statics make them
  (`configure`, `extend`); a class itself in `extensions` is the extension with its defaults (`ExtensionEntry` reads a
  function's `name`). `RichExtension` (what they make) has `name`, `type`, `priority`, `options`, `configure` and
  `extend`. Tiptap's `Image` is `RichImage` (`Image` is the core's), `Link` is `RichLink` (`Link` is `nsh/base`'s component), `TextStyle` is `RichTextStyle` (`TextStyle` is the style type; a test of `nsh-js`'s declarations keeps exports from shadowing shared types) and `Text` is `richExtension("text")`.
  `defineExtension({ name, priority, node | mark, topNode, addOptions, addKeyboardShortcuts, addCommands,
  addInputRules, addPasteRules, addProseMirrorPlugins, addGlobalAttributes, addStorage, addNodeView })` declares the app's: its
  functions run once, in `createRichEditor` (a synchronous call, where JS runs anyway), with the extension's options,
  and return data (commands, rules and plugins as data, `RichEditorPlugin`s), which `to_extension` turns into a Rust
  `Extension`. Errors found when the schema is known (an unknown type in a binding) collect in `Diagnostics` and
  make `createRichEditor` throw. The session keeps the manager's `CommandRegistry`, so `command("toggleBold")` and
  the extensions' commands resolve per editor. `schema` + `plugins` stay the kernel-level way to make an editor;
  with `extensions`, `schema` is refused and `plugins` come after the extensions'.

## Link, CharacterCount, Suggestion (`extensions/link.rs`, `character_count.rs`, `suggestion.rs`)

Tiptap's three behaviors as plain plugin factories with an options struct (`LinkOptions`, `CharacterCountOptions`,
`SuggestionOptions`, each with Tiptap's defaults), so an extension can wrap each as is. Their commands are named
commands of the built-in registry (`register_commands` of each module): `setLink`, `toggleLink`, `unsetLink`,
`setCharacterLimit`, `exitSuggestion`, `replaceSuggestion`, `insertMention`.

- **Link** (`link(options) -> Vec<Plugin>`): a `link` plugin keeping the options in the state (the commands read
  the allowed protocols there), `autolink` (`append_transaction`: the changed ranges of the transactions mapped to
  the new document; a range ending in white space, or spanning two textblocks after Enter, has its last word checked
  with `word_link`, linkify's `isValidLinkStructure`; history transactions, `preventAutolink` and code marks are
  skipped), `handleClickLink` (`handle_click`: Mod or a read-only editor opens the link through `LinkOptions::open`,
  NSH's `open_url` by default, so the embedding app's URL handler sees it first) and `handlePasteLink`
  (`handle_paste`: a URL pasted over a selection links it; `transform_pasted`: URLs in pasted text are linked).
  Text with the built-in `link` mark shows its `href` (under its `title`) while the pointer rests on it, on the
  desktops outside a terminal (`render.rs` `spans`: `link_hint` in the span; hover only, the span takes no press, so
  the caret, the selection and `handleClickLink` are as without; `elements.md` "A link's hint"). A piece an app's
  `MarkView` renders is the app's element, and its hint the app's.
  `find_links` is the detector: URLs with a protocol, host names whose top-level domain is a known one (every
  two-letter country code and a list of generic ones), e-mail addresses; trailing punctuation and unbalanced
  closing brackets stay outside, as linkify's. `is_allowed_uri` is Tiptap's expression; `should_auto_link` is
  Tiptap's default (no IP addresses or dotless hosts without a protocol). The starter's link mark is not inclusive,
  so the white space typed after a link never joins it.
- **CharacterCount** (`character_count(options) -> Plugin`, key `characterCount`): its state holds the current
  limit (the `characterCount` meta of `setCharacterLimit` changes it) and the options, which `characters(state,
  mode)` / `words(state)` / `character_limit(state)` read. `filter_transaction` refuses a change that grows the
  count past the limit (a document over it already may shrink), and `EditorSession::run` then answers that the
  command did not apply. The kernel's filters see a transaction and do not
  change it, so the paste trimming Tiptap does in its filter happens in `transform_pasted`: the longest start of
  the pasted slice whose result fits (a binary search over the slice's positions, each candidate applied with
  `Node::replace` and counted). The first transaction trims a first document over the limit (`auto_trim`).
- **Suggestion** (`suggestion(options) -> Plugin`, keyed by `options.key`): `find_suggestion_match` is Tiptap's
  (the look-ahead of `allowSpaces` scanned by hand, as Rust's `regex` has none); the state follows Tiptap's
  `apply` (exit meta, dismissed range mapped and kept until white space is typed or the trigger moves, inactive
  outside the range or with a selection). `handle_key_down` while active: Escape runs `on_key_down` and dispatches
  the exit meta; then `on_key_down`; then `capture_keys` are taken and recorded in the state (`last_key`,
  `key_count`, a meta-only transaction outside the history), which is how JS's list hears its keys without the
  input path waiting for JS. Whether the list shows is decided beforehand for the same reason, as GPUI Kit's
  completion menu is open while it has items: `set_suggestion_open` (JS `setSuggestionOpen`) stores `open` with a
  meta, `apply` opens it again when the query or the decoration id changes (a new suggestion), and while it is
  `false` the captured keys are not taken (Enter reaches the keymap and the plugins after it). An unchanged state
  dispatches nothing, so an app saying it on every `transaction` does not loop. `decorations` gives the active range the options' classes. `mention_node` /
  `insert_mention` are Tiptap's Mention (the text `char + (label ?? id)`, a space after it, a space already there
  taken in).

The JS face (`js/extensions.rs`): `link`, `characterCount`, `suggestion` (plugin specs of the kinds `Link`,
`CharacterCount`, `Suggestion` with typed option objects), `withMention`, the command helpers
(`setSuggestionOpen` among them), and the session's
`suggestion(key)`, `characters(mode)`, `words()` and `characterLimit`.

## Find and replace (`extensions/search.rs`)

A port of `prosemirror-search`, with its names: `SearchQuery` (`search`, `caseSensitive`, `literal`, `regexp`,
`replace`, `wholeWord`), the `search(options) -> Plugin` plugin (key `search`) whose state is `SearchState { query,
range, matches, deco }`, `set_search_state(tr, query, range)` (a `search` meta), `get_search_state(state)`,
`get_match_highlights(state)`, and the commands `findNext`, `findNextNoWrap`, `findPrev`, `findPrevNoWrap`,
`replaceNext`, `replaceNextNoWrap`, `replaceCurrent`, `replaceAll` (named commands of the built-in registry, with
`setSearchState`). It is a plugin, not session API: the session knows nothing of search, as ProseMirror's core does
not.

- Matching: a textblock's text is searched a run at a time, a run being the adjacent text nodes (marks split text into
  nodes, a match crosses them); an inline node without text ends a run, as `prosemirror-search` reads a leaf as
  `\u{fffc}`, so a match stays in one block and is drawn as one inline decoration. A plain query is escaped into a
  regular expression, so both kinds run on `regex` (linear time whatever the app's query, Unicode case folding,
  `^` / `$` per line). Unless `literal`, `\n` `\r` `\t` `\\` in a plain `search` and in `replace` are the
  characters. A replacement expands `$&` (the match), `$1`..`$9` (a regexp's groups) and `$$`, one digit as
  `prosemirror-search`'s `parseReplacement`. Empty matches (`^`) are found for
  replacement and get no decoration.
- State: `apply` rebuilds the matches and decorations when the meta sets a query, and when a transaction changes
  the document or sets the selection (the range mapped through it), as `prosemirror-search` does: the match equal to
  the selection gets the active class. The plugin finds matches once per such transaction; a find bar showing
  "3 of 12" counts `get_match_highlights`.
- Commands: `findNext` searches from the selection's end to the range's end, then (wrapping) from the range's start
  to the selection's start; `findPrev` the other way. A scan starts at its start, so an earlier match does not hide
  one overlapping it. `replaceNext` replaces the match the selection is exactly on
  and selects the next one, found before the replacement and mapped through it (with none, the replacement stays
  selected; with no match selected it selects the next, as `findNext`); `replaceCurrent` replaces it and
  keeps the replacement selected; `replaceAll` replaces every match from the last to the first in **one**
  transaction, so one undo takes it back.
- Classes: `prosemirror-search` draws with the CSS classes `ProseMirror-search-match` and
  `ProseMirror-active-search-match`. NSH has no stylesheet, so `SearchOptions::match_class` /
  `active_match_class` are the decorations' classes themselves (`bg-amber-400/30`, `bg-amber-400/70` by default,
  `Editor`'s amber).

The JS face (`js/extensions.rs`, `js/mod.rs`): `search(options?)` (a plugin spec of kind `Search` with
`initialQuery`, `initialRange`, `matchClass`, `activeMatchClass`), `setSearchState(query, range?)` and the eight
commands as command helpers, and the session's `getSearchState()` / `getMatchHighlights()` (ranges).

## Tables (`tables/`)

A port of prosemirror-tables with Tiptap's table extensions on top. Nothing in it knows node names: a type's role
is its spec's `extra.tableRole` (`"table"`, `"row"`, `"cell"`, `"header_cell"`, `TableRole`), and
`table_node_types(schema)` finds the four (cached by name in the schema; a cached `NodeType` would hold its schema).
`tables::nodes` gives Tiptap's specs: `table` (`tableRow+`, isolating, `extra.render = "table"` plus the options the
view reads: `cellMinWidth`, `resizable`, `lastColumnResizable`, `fullWidth`), `tableRow` (`height`), `tableCell` / `tableHeader`
(`block+`, isolating, `colspan`, `rowspan`, `colwidth`: one width per spanned column, 0 for none). HTML is Tiptap's
(`<table style><colgroup>…<tbody>`, `data-colwidth`).

- `TableMap` (`map.rs`): the grid of a table, each slot the offset of the cell covering it, computed as
  prosemirror-tables does with its `problems` (`TableProblem`: collisions, missing cells, overlong row spans,
  disagreeing column widths, zero size). Spans read clamped to HTML's bounds (`colspan` 1..=1000, `rowspan`
  1..=65534), and a grid past `TableMap::MAX_SLOTS` (2^20) maps empty with `TableProblem::TooLarge`, which
  `fix_tables` leaves alone, so untrusted JSON cannot size an allocation. What makes or grows a table refuses to go
  past it too: `create_table`, adding a row or column, a paste of cells (its content then goes in as any other), a
  repair, and the empty cells that fill a Markdown table's short rows. `TableMap::get` computes it on every call so
  no process-wide cache keeps table subtrees and schemas alive; `EditorState::table_map` (`state/editor_state.rs`)
  caches up to two recent tables by node identity across calls on the same document (shared across `fix_tables`,
  commands, `can()` checks, and view seeding), and the view keeps each drawn table's `TableData` (`TableMemo`) per
  node (`view/table.rs`). `find_cell`,
  `col_count`, `next_cell`, `rect_between`, `cells_in_rect`, `position_at`, and `cells()` (each cell with its
  `Rect`), which with `column_widths(table)` is what the view lays a table out from.
- `CellSelection` (`cell_selection.rs`): a `CustomSelection` (JSON `{type: "cell", anchor, head}`, which
  `Selection::from_json` knows, so chains and stored states keep it) whose ranges are its cells' contents, and which
  caches its `Arc<TableMap>`, `table_start`, `Rect`, and ascending `positions` so `rect()`, `cell_positions()`,
  `contains_cell()` (`O(log K)` binary search), `for_each_cell()`, `is_row_selection()`, `cells_content()`, and
  same-table `map()` reuse it without recomputing. It maps
  as prosemirror-tables' (a row or column selection stays one when its table changed), has a bookmark, and its
  `content()` is the rectangle as rows (`cells_content`). The `replace` hook of `CustomSelection` (added for it,
  `false` by default) fills the first cell and empties the others, so typing over and pasting into a cell
  selection work through `Selection::replace`. `cell_selection_between(state, anchor, head)` is the drag:
  cells of one table (the outer table's for nested ones), none within one cell.
- `fix_tables` (`fix.rs`): prosemirror-tables' `fixTables`, run on the tables a change touched
  (`changed_descendants` by identity) by `fix_tables_plugin`'s `append_transaction`, and on all of them by the
  `fixTables` command.
- `table_editing` (`editing.rs`): keys (arrows and Shift-arrows, Backspace / Delete on cell selections),
  `create_selection_between` (drags) and
  `normalize_selection` in `append_transaction` (selected cells, rows and tables become cell selections, cell
  boundary and triple-click selections are trimmed as prosemirror-tables', and a text selection whose ends are in
  two cells of one table becomes a cell selection). The kernel has no view, so where prosemirror-tables asks
  `endOfTextblock`, `arrow` / `shift_arrow` check that the cursor is at its textblock's first or last position and
  in the cell's first or last block; the view, which knows visual lines, may call them for Up / Down on the first or
  last line too.
  Its `handle_paste` is prosemirror-tables' `handlePaste` (`copypaste.rs`, its `pastedCells`, `clipCells` and
  `insertCells`): cells pasted (a slice of rows or cells, or a table) with the caret in a cell overwrite the cells
  from that one right and down, the table growing to fit and spanning cells split at the edges, and select them;
  over a cell selection, the pasted cells (other content as one cell) are repeated or cut to fill it. Without it a
  slice of cells would go in after the caret's cell, leaving that cell as it was and widening its row.
- Commands (`commands.rs`), by Tiptap's names in the built-in registry (`table_command_factories`), so every editor
  resolves them: prosemirror-tables' `addColumnBefore` / `After`, `deleteColumn`, `addRowBefore` / `After`,
  `deleteRow` (both refuse to delete every column / row), `mergeCells`, `splitCell` (`split_cell_with_type`),
  `setCellAttribute`, `toggleHeaderRow` / `Column` / `Cell`, `goToNextCell` / `PreviousCell`, `deleteTable`; Tiptap's
  `insertTable({rows, cols, withHeaderRow})`, `mergeOrSplit`, `fixTables`, `setCellSelection({anchorCell,
  headCell})`; NSH's for the view: `moveTableRow` / `moveTableColumn({from, to, select, table})` (the moved index
  grows to the smallest span no merged cell crosses, as does the target; a target inside the moved span is refused;
  the table is rebuilt and replaced in one step, the moved lines selected as a row / column selection by default),
  `setColumnWidth({col, width, table})` (each cell covering the column gets the width at its index of `colwidth`) and
  `setRowHeight({row, height, table})`; `table` is the position before a table, the selection's by default. The
  Rust API takes `Points`; JSON takes numbers, `null` for none. Tiptap's Tab is `go_to_next_cell_or_add_row`.
- The kit (`extensions/kit.rs`): `table` (options `HTMLAttributes`, `resizable`, `cellMinWidth`,
  `lastColumnResizable`, `allowTableNodeSelection`, `fullWidth`; Tab, Shift-Tab, Backspace / Delete deleting a fully selected
  table; `fix_tables_plugin` and `table_editing`), `tableRow`, `tableCell`, `tableHeader`, and `table_kit()`
  (`tableKit`), outside `starter_kit`. In JS: `TableKit`, `RichTable`, `RichTableRow`, `RichTableHeader`,
  `RichTableCell` (`nsh/base`'s `Table*` names are the `Table` component's) and the command helpers of
  `js/tables.rs`.
- Formats: Markdown reads GFM pipe tables (the first row as header cells, short rows filled) and HTML blocks
  starting with `<table` (through `DomParser`); it writes a pipe table when the table has a header row of header
  cells only, no merged cells and one paragraph of text per cell, and the table's HTML on one line otherwise, which
  reads back as it was (tables are not among `MarkdownFormat::losses`). Plain text writes a row as a line of
  tab-separated cells.

Not ported yet: pasting cells into tables (prosemirror-tables' `clipCells` / `insertCells`; pasting into a cell
selection replaces the cells' content through the `replace` hook). Column resizing is the view's (above), not a
plugin.

## Phases

1. The headless kernel: model, transform, state, commands, history, keymaps, input rules, the starter schema, formats.
   Done.
2. The native view: rendering, selection and caret, input and IME on each platform, node views, decorations.
3. The base extensions as components (lists, links, images, tables, mentions), `createRichEditor` and `<RichEditor>`
   with their declarations and compat cases; the gallery and website examples.

## Future work: collaboration

Steps are already what collaboration needs: they serialize, map and rebase, transactions carry a `Remote` origin and
the history skips remote changes while mapping its own over them. A collaboration extension (prosemirror-collab's
central authority, or a CRDT binding) comes after the view.
