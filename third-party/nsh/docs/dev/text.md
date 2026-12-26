# Text

- **Text**: `<Text>`; styles `numberOfLines`, `textOverflow` (`ellipsis|clip|ellipsis-start|ellipsis-middle`: `EllipsizeMode`'s
  `Tail|Clip|Head|Middle`; on macOS the cut last line goes where its paragraph's alignment puts the other lines, and a
  `clip` line wider than its box starts at its paragraph's start edge whatever the alignment, as CSS does for a
  paragraph of that direction (`dir="auto"`): the right one for a right-to-left paragraph (its `writingDirection`, else
  its first strong character's, as CoreText resolves a natural direction), so the beginning of the text stays in view;
  such a right-to-left line's box starts left of the content box, and `onTextLayout` reports its negative `x`),
  `fontFamily` (system or imported fonts:
  `import Inter from "./Inter.ttf"` evaluates to the family name and registers the font before the first frame; a host can register the same files itself,
  `NshView.registerFont` / `NshAppView.registerFont`, and the app names the family), `fontWeight` (on Apple,
  the native UI faces selected for the nine standard weights keep their calibrated CJK fallback metrics; only intermediate weights and explicitly named variable faces receive an OpenType `wght` override),
  `fontStyle` (italic runs leave color emoji upright, in runs of their own: `AttributedText::push`, as WebKit does;
  Chrome and Android would slant them; a family without an italic face leans by CSS's oblique angle, 14°, as browsers
  and Android synthesize it: on macOS and iOS a shear in the font's matrix, which `nsh_platform_apple::core_text`'s
  `slant_fallbacks` also sets on the upright fonts CoreText falls back to, such as CJK in the system font's italic),
  `fontVariationSettings` (CSS's `font-variation-settings`, interned as `fontFeatureSettings` is; part of every engine's
  font key. A `wght` in it wins over `fontWeight`: on Apple the axes are set after the weight, Android and DirectWrite get
  the weight among them, as either takes the place of the font's own coordinates. GPUI's `Font` has no axes),
  `letterSpacing`, `textDecorationLine` + `textDecorationColor`, `textTransform` (`capitalize` starts words where browsers do: after
  any punctuation or symbol but an apostrophe, a middle dot or `_` inside a word; `style::capitalize`), `lineHeight`, `textAlign`,
  `textIndent` (CSS's `text-indent`: the first line of every paragraph starts in from the leading edge, by points or
  `em` of the node's font size; see below), `textAlignVertical` (the core moves the content box down), and `fontSmoothing`.
  `fontSmoothing` defaults to `auto`, using platform rendering. On the web, an unset value follows CSS inheritance.
  Choose `antialiased` for grayscale antialiasing, or set `auto` explicitly to reset an inherited value.
  The setting affects drawing only and stays out of
  `layout_eq`. macOS turns off the context's font smoothing while drawing an `antialiased` run's glyphs. The web
  encoder writes the run's `-webkit-font-smoothing` CSS, which affects rendering in browsers on macOS. Web inputs
  also inherit the setting.
  macOS inputs follow it too, for their text and placeholders ([macOS](macos.md)). `adjustsFontSizeToFit` shrinks
  the fonts (down to `minimumFontScale`, at least 0.1) until the text fits its box and lines (`Paragraph::fit`, a binary search in the core).
  On iOS and macOS, a positive fixed-height box keeps its first line even when that line is taller than the box
  (Dynamic Type on iOS; on both, a box a fraction of a point shorter than the line's measured height).
  CoreText positions it from the same top edge as an unconstrained line; the view's drawing bounds clip the
  excess. Empty and zero-height boxes stay empty.
  On both, the box a text measures holds its cut last line as drawn: the end of the text that `ellipsis-start` and
  `ellipsis-middle` keep (and an ellipsis, which takes the font of the text's end) grows that line when it is set in a
  larger font or holds a taller attachment, below the line above, as on a line not cut; a fixed `lineHeight` holds a
  larger font there as on any line (if either the set or shown line's font ascent exceeds `MaximumLineHeight`,
  yielding negative clamped descent in CoreText, zero growth is reported symmetrically rather than clamping
  one side alone or depending on a `+1 pt` frame-height margin). Even a uniform CJK run can be shorter than the ellipsis in its Latin UI
  font. Measuring skips truncating only when both the rest of the text and the token's ascent, descent and
  leading fit the line set in its place. The token is typeset only if needed (or if its metrics require a fallback
  font or attachment delegate), and its construction is shared with final layout. A box too short for the text
  keeps such a line below the line above too.
  `onTextLayout` reports the final lines (`TextEngine::lines`: range, box, ascender, descender, cap / x height); Rust
  components can subscribe with `Text::on_text_layout` (`TextGeometry`) to query `lines`, `hit_test`, `caret_rect` and
  `range_rects` directly on the engine's final layout in source UTF-16 offsets (skipping synthetic span-padding
  spacers and their glue).
  An end ellipsis never follows whitespace on any engine: the cut line shows its text up to the last word or character
  that fits. CoreText (macOS, iOS), DirectWrite (Windows) and the web engine's own cut already end there, and tests hold
  them to it. Pango (Linux) and `StaticLayout` (Android) end a line wherever their measurement lands, after a space too,
  so the Linux engine drops the whitespace glyphs before the ellipsis from the recorded runs and moves the ellipsis up
  (the line moving on by its alignment's share of the room freed), and Android lays the line out again with an ellipsis
  width that ends it at the word. A cut after a hyphen (`14-…`) stays as each engine draws it.
  On CoreText a line cut before another paragraph ends with its own (`clamped_last_line`, for measuring and drawing):
  the break has no width, so the next paragraph would continue on the line. `"First\nSecond"` in one line is `First…`,
  though `First` fits, and `First` with `"clip"`; an empty line is a bare `…`, as with `-webkit-line-clamp`.
  With `Tail`, a content-width measurement of that cut line includes the paragraph and `…` (still capped
  by any width constraint); text not cut before another paragraph keeps the single measuring pass.
  `"ellipsis-start"` and `"ellipsis-middle"` still cut the rest of the text as one line.
  The last line of a paragraph includes the whitespace hanging past its end in its width, unless an ellipsis
  replaces it: a caret after typed spaces (`RichEditor` puts one at the line's width) stands past them on every
  engine. A line broken inside a paragraph keeps its width within the box; a caret after its break-space stands
  at the next line's start.
  Final layouts are hit-tested by their engine too, in the content box (`TextEngine::hit_test`,
  `caret_rect`, `range_rects`): the caret position nearest a point (`TextPosition`: a UTF-16 offset and its
  `Affinity`, which says whether an offset that ends a wrapped line and starts the next is on the earlier line), the
  caret's line-high box, and the line-high boxes a range covers, appended to the caller's buffer. Each backend's
  selection and selectable views hit-test with the same code; an engine that only reports `lines` gets an estimate
  (each line's characters spread evenly over its width). The headless engine hit-tests whole characters, 0.55 em
  each (and each attachment's own width), on its one line. CoreText retains original offsets for the visible suffix of head / middle
  truncations and omits the ellipsis from range boxes; mixed-direction ranges split by visual run on both Apple
  backends. Web hit testing measures cluster rectangles in the complete drawn DOM run on first use, keeps both
  edges at bidi boundaries and caches them with the layout. Linux selection drawing reuses its rectangle buffer.
  Span updates of metadata only (a test id, a link's `href`) remount the text metadata with its cached final layout
  (`LaidText`), retaining fitted font sizes. They preserve prepared state and measurement caches and raise no
  `onTextLayout`.
- **Shared and batched preparation**: a block's typesetting state (`TextEngine::Prepared`) is an `Rc` that blocks with the
  same text share for the rest of the commit (`SharedPrepared` in `MeasureCache`, keyed by the block's layout hash and
  checked against the text: equal, or equal but for colors when the engine draws them from the text). The states go when
  the commit is laid out, as each block's own went before, so no typesetting outlives a commit but during a burst of
  width changes: a text laid out at another width than its last layout, whatever changed it (the window, or the app,
  as a sidebar's drag or an animated width does), keeps its state for the next width, and every kept state goes once
  the widths settle (`Core::take_text_kept`, `Core::release_kept_text`). The engine times that on its own, apart from
  a window's resize bursts: keeping the state changes no layout, and a width the app changes does not start a burst.
  A layout (a root, or the dirty relayout boundaries) gathers the texts it has never laid out and, when the engine says
  it prepares in batches (`TextEngine::prepares_in_batches`) and there are 8 or more, prepares them with one
  `TextEngine::prepare_batch` call: each distinct text once, a text whose state the commit already has takes that
  state without a request, and the results are shared like the others. CoreText says so and prepares a batch of 32 texts
  or more on up to four threads, at least 8 texts each (its font and paragraph-style caches are behind locks). The other
  engines prepare one text at a time, as layout first needs it.
- **Paragraph indents**: `textIndent` is resolved with the text's other paragraph options (`TextOptions::indent`,
  `em` at the node whose font size it is set with) and reaches the engines through `TextEngine::prepare_with`, with a
  default that calls `prepare_aligned`: `AttributedText` stays what it was, so engines outside this repository compile
  and lay out as before. Each engine starts the first line of every paragraph (the text's first line, and each line
  after a newline) in from the paragraph's leading edge, and the line breaks with the width that leaves: CoreText's
  `FirstLineHeadIndent` on macOS and iOS (whose suggested frame size counts it in), Pango's `pango_layout_set_indent`
  (which ignores it for centered alignment, as Pango documents), Android's `LeadingMarginSpan.Standard` over each
  paragraph's first line (an ordinary paragraph span, so `StaticLayout` breaks the first line at the remaining width
  and `getLineWidth` counts the margin), and the line breakers the web and GPUI own (`wrap::Line::indent` and GPUI's
  `Broken`/`Row`, whose `measure` adds the indent to the first line's width and whose `layout` places its runs,
  backgrounds and attachments from it). DirectWrite has no first-line indent, so the Windows engine lays the text out
  with a zero-height inline object (a U+FFFC margin) at the start of each non-empty paragraph: DirectWrite breaks,
  justifies, orders and aligns around it, and the engine maps the offset it added back to the original text for
  `measure`, `lines`, paragraph cuts, hit tests and selection, so nothing reports a synthetic character. The terminal
  engine (`Cells`) has no fractional position: it starts a paragraph's first row the nearest whole Cell in and has no
  margin to hang into, and the headless engine, whose model is one line, adds the indent to a paragraph's first line
  in its size only. A value that is not positive is no indent on every engine: CSS's negative `text-indent` hangs the
  first line into the margin, which the engines cannot do the same way (Windows has no inline object width to give it,
  Android's `LeadingMarginSpan` has no negative margin, Pango's negative indent hangs the lines after the first, and a
  terminal has no margin), so `TextOptions` drops it.
- A text laid out gives Taffy its first line's baseline, below its top through its padding and border
  (`TextEngine::first_baseline`: every built-in engine, CoreText on macOS and iOS, Android, Pango, DirectWrite, GPUI,
  the web, Cells and the headless one; `measure_leaf`, cached per width in `TextContext::baseline`), so a flex row
  with `items-baseline` lines its texts up by their first baselines on every platform, as CSS does. An engine that does
  not report one (the trait's default, for a custom engine) gives `None` and the text is aligned by its bottom edge,
  Taffy's fallback for a box without a baseline: texts of different sizes in a row then sit off each other's baseline
  by the difference of what is below their baselines. Only a text
  aligned by baseline is asked (`layout_tree::Aligned`, from its `align-self` or its container's `align-items`), and
  only when it is laid out, not measured (Taffy's baseline pass lays its items out); a deferred single-style text
  estimates its baseline from a cached one-character sample in `MeasureCache::lines` and still verifies its real
  baseline once materialized.
- CoreText (macOS and iOS) measures a text by typesetting it in a box as wide as the constraint and reading CoreText's
  suggested size from that frame's lines (`Prepared::frame_size`). Laying it out in a box that frame holds (as wide,
  or for flush-left text any width from its widest line to the one measured, and tall enough) takes those lines
  instead of typesetting them again (`Measured::fits`), so a measure and the layout after it, `first_baseline`'s
  too, break the lines once. A text cut by `numberOfLines` is measured by CoreText alone and typeset again.
- Under a fixed `lineHeight` CoreText places a baseline a whole number of points below its line's top. Laying a text out
  on macOS and iOS then moves all its lines together to the device pixel a browser has them on
  (`core_text::strut_baseline`, CSS's half-leading as Blink rounds it: the ascent and descent to device pixels, the half
  above them down to one, the font's line gap left out, which CoreText adds below the line), so 12/16 text of the system
  font stands at 12.5 on a 2x screen, not at 13. The lines' boxes stay, and with them the carets and selections. An
  attachment that would stick out of its line, or that grows it, keeps the whole text where CoreText placed it. The
  engine reads the screen's scale from the `DeviceScale` it shares with its surface, which sets it before it tells the
  core of a new pixel ratio; the core then prepares every text again (`Core::pixel_ratio_changed`).
- A text its line limit cuts shows all of itself in a hint while the pointer rests on it (`core/cut_text.rs`), as
  AppKit's expansion tooltips do, with no API: whether a text is cut is the framework's to know, not the app's to work
  out. A text that can be cut hears `MouseEnter` / `MouseLeave` (one bit of its mounted events, no `Touch`); the pointer
  coming to it measures it with and without its limit, and only then are the hint's nodes made. They are released when
  the pointer leaves. A hint of the app's on the text or around it (a `tooltip`, a link's URL) goes first.
- Words stay whole where a text's box takes its width from its content (an absolutely positioned label, an item
  not stretched across a column): the core measures it as CSS's fit-content, no narrower than its longest word
  (`fit_content_width`, `min_content_width`), so every engine gets the same width and none breaks a word between
  characters. A box given its width (a size, a maximum width, a stretched or flexed item) keeps it, and a word wider
  than that breaks between characters, as each platform's engine breaks it. A terminal gives each text the Cells it
  has room for (`terminal_layout`). A text that grows at its end (a streamed reply) looks only at its new words for
  its longest one (`MinContentWalk`), so each chunk costs what it brings.
- A text engine whose lines take all that fits and whose `measure` reports the widest line's width says so
  (`TextEngine::breaks_lines_greedily`: macOS, Linux). The core then reuses a measurement for every maximum width from
  that width to the one measured (`measure_text`, `SameLines`), and measures a growing width a little ahead to cover
  the next ones, until a text's lines change within that margin. Limits on lines are measured at every width. A
  window's resize changes the width of every text of a page on every size.
  Another width with the same lines also keeps the final layout when every line starts at the box's left
  (`flush_text`, `keeps_lines`), so the platform has nothing to typeset and macOS nothing to draw.
  During a burst of resizes (`Core::set_resizing`, the engine's `RESIZE_BURST_GAP`), text more than a screen away from
  the screen (`Core::mark_near_screen`, from the last commit's frames) is neither measured nor laid out at new widths:
  it keeps its height, and catches up as it comes near or in the commit after the burst ends. Content below the
  viewport's height therefore settles when the drag ends; a page scrolled past text that grows keeps what it shows
  (`core/resize_anchor.rs`).
  A text out of the layout (`display: none` on it or on a view around it, `hidden`) is sent with an empty layout (its
  text unchanged, for tests and screen readers): its box is zero, and the web, which does not clip text to its box,
  would still draw the glyphs laid out in it.
  `userSelect: "text"` (or `select-text`): range selection, drawing only (`AttributedText::selectable` /
  `selection_color`, not part of layout). Where a platform draws the highlight itself, its color is
  `nsh_core::selection::highlight_color`: a translucent `selectionColor` as written (`selection:bg-primary/20`), an
  opaque one (or the platform's accent) at the system highlight's opacity, so one color looks the same everywhere.
  Inputs follow it too: the web sets it as a field's `::selection` (`--nsh-selection` with the class `nsh-sel`, the
  browser's highlight without a color); Windows' RichEdit fills a selection with an opaque color (the system's acetate
  blend without a color), so a field with a color turns acetate off and hands RichEdit the highlight blended over the
  nearest opaque background behind it, else the window's (`text_input::backdrop`); a transparent color keeps acetate.
  iOS inputs and single selectable texts show UIKit's highlight, which UIKit draws from the tint (`selectionColor`)
  itself, at an opacity of its own. iOS (`text_selection.rs`): the CoreText `TextView` adopts `UITextInput`
  (non-editable: no keyboard, `inputView` is empty) and a `UITextInteraction` (`NonEditable`) attached only while the text
  is selectable gives UIKit's long press, loupe, handles, highlight (the view's tint, which `selectionColor` sets) and edit
  menu (Copy, Select All, and the system's Look Up / Translate / Share); positions are UTF-16 offsets on the CTLines.
  The interaction plays no haptic for a custom `UITextInput`, so the view plays the selectable view's medium impact when
  UIKit sets a selection where there was none (the long press, a double tap), prepared as the finger lands.
  Resigning first responder (another input focusing) ends the selection, and so does a tap around it that no view takes
  as a press and no control takes (`OutsideTap`, a recognizer on the page while the text is first responder, for
  selectable views too: UIKit ends none there). Android: a text outside a selectable
  view is a `SelectableView` of one text (`TextBox.own`, made at the first touch; the shared model below). A long press
  selects the word and the rest of the gesture extends it; handles are the theme's
  `textSelectHandleLeft/Right` in popup windows (so they escape clipping and take their own touches), the highlight is
  `Layout.getSelectionPath` in `selectionColor` (an opaque one at 33% alpha, `TextBox.highlightColor`; the theme's `textColorHighlight` by default) and a floating
  action mode offers Copy, Select all, Share and the installed apps' text actions. The phones' handles are `nsh_core::selection::handle_color` (Java:
  `SelectionColors.handle`): `selectionColor` made opaque, a transparent one kept (it hides the selection: OTP and time
  fields). UIKit draws an input's or a single text's handles, caret and highlight in one tint, so that tint is the
  opaque color and the highlight there is UIKit's own of it; a selectable view's handles, drawn by the area, take the
  start text's color, as Android's. A touch elsewhere in the surface (`Mounter.touchDown`), new text or
  detaching ends it; one selection at a time per surface. Copy gives attachments as their copy texts and leaves the
  others' placeholders out on both. Text that is
  not selectable has no interaction, listener or extra drawing. `selectable` is `Option<bool>` (unset, or `false` from
  `userSelect: "none"` / `select-none`; a view's `userSelect` reaches the texts in it that set none) because the
  web's desktop idiom selects text that is not set off by default, as a web page does, except inside views that take presses or touches. Web: the browser's own selection, `::selection` in
  `selectionColor` (an opaque one at 30%); copying joins the absolutely placed runs with each line's break ([web.md](web.md)). Linux (`text.rs`, desktop conventions): a mouse drag selects characters (past a 3 pt slop, 10 pt over a
  press target, so clicking a link still presses it), a double click words, a triple click the paragraph (drags go on by
  them), Shift+click extends; the highlight is drawn behind the glyphs in `selectionColor`, an opaque one at 30% (the system blue by
  default); the view takes keyboard focus only while it has a selection, for Ctrl+C (and Ctrl+Insert), Ctrl+A and
  Escape, and a press anywhere else (but on a control, below) or losing focus ends it; a finished drag also sets the primary selection.
  Touchscreen drags scroll instead; there is no context menu. GPUI (`nsh-platform-gpui` `text.rs`): the same selection
  (Cmd instead of Ctrl on macOS), plus a right-click menu (Copy, Select All: `chrome::popup_actions`). Its text engine is
  built on GPUI's text system (`nsh-platform-gpui` `text.rs`). GPUI loads variable fonts at their default weight only, so on
  Linux the UI font is the first of a list that GPUI can set in bold (GNOME's Adwaita Sans is variable: Noto Sans or
  DejaVu Sans take its place, with Adwaita Sans's ascent and descent, so lines are as tall as GTK's). Symbols that are
  text by default (♥, ✓) take a text font when the fallback would draw them as color emoji, so the text's color applies.
- **Selectable views**: a view with `ViewProps::selectable_view` (`<View selectable>` of `nsh`, a selectable
  `TextView`; set by components with `Element::selectable`, the internal host prop `Prop::SelectableView`) makes
  its texts select together, as a browser page's do: one selection from a place in one text to a place in another, in
  document order (the area's subtree, depth first), across paragraphs, views and `TextView`s. The model is
  platform-independent (`nsh_core::selection`): a backend lists the area's texts (`SelectionTexts`: content, content
  boxes in the area's coordinates with scroll offsets applied, its text engine's hit test), feeds `SelectionModel` its
  gestures (press with the click count and Shift, drag, long press, a handle's drag, select all) and draws what
  `ranges` says with its own highlight (each text's `selectionColor`), handles and menu; Copy takes `text` (attachments
  as their copy texts or left out, texts on one row joined by a tab, the others by a line break, a text that continues the one before it by
  nothing). A component that lays one line out as several texts (a code view's soft-wrapped line: `DiffView`) marks
  the later parts with `Element::continues_text` (`ViewProps::continues_text`, the internal `Prop::ContinuesText`;
  `SelectionTexts::continues` reads it): a copy gives the line whole, a triple click selects the whole line, and a
  double click takes a word the wrap cut across its parts. Every backend reads it from its text views' props (Android
  passes it to the model with the texts, `nativeSetTexts`); the web's copy joins such texts by nothing (the browser's
  own selection takes the clicks). Positions are (text index, UTF-16 offset),
  never inside a surrogate pair. A point outside every text is hit-tested in reading order: when it sits below a text
  in a closer, horizontally disjoint column than any text whose row contains it, it stays in that column (clamping to
  the vertically nearer text above or below in the column, but never a text below the end of the point's row, as
  the next row of a table whose wrapped cell makes this one taller); otherwise the horizontally nearest text on its row, above
  every text the first text's start, and between rows or below a column the vertically nearer edge in the point's
  column (falling back to document order when no column has width). Words are runs of letters, digits and `_`
  with the apostrophes inside them (`don't`), runs of spaces, or single other characters (each CJK ideograph, kana, emoji or punctuation mark); a triple click selects
  a whole text. Desktops select as their single texts do (drag, double click words, triple click paragraphs, drags go
  on by them, Shift+click extends; Ctrl / Cmd+A, Ctrl / Cmd+C, Escape; a press elsewhere clears, unless it is on a
  link or a control that selects no text itself (`nsh_core::input::keeps_selection`), whose action may be about the
  selected text, as native buttons leave it; an `Editor`, pressed or focused by the app, ends it; a dialog over the
  selection has the keys; other text put where an end is clears it (`SelectionModel::texts_changed`); keys extend the
  selection's focus with `SelectionModel::extend` by a `Movement` (a character cluster, a word, a line at a kept x, a
  line's or paragraph's edge, the document's) and the backend reveals `focus_caret`: macOS so far), touch screens with a
  long press (a word) and then the platform's handles and edit menu (Copy, Select All). Texts with `userSelect: "none"`
  stay out; an area inside another is part of the outer one (only the outermost area keeps a model); texts outside
  areas select alone, as above. Views without the flag change nothing (no extra mount items). iOS
  (`selectable_view.rs`): `UITextInteraction` selects within one `UITextInput` view, so an area has its own
  `AreaResponder`, a zero-sized subview at the area's origin (its coordinates are the area's) that owns the model and
  is the first responder its Copy and Select All (and the hardware keyboard's ⌘C / ⌘A) go to. On the area: a long
  press (fingers, the Pencil) selects a word and its drag goes on by words; two handles (a stem and a round knob in
  the tint, subviews of the area kept in front, with enlarged touch targets; scroll views wait for their drag to
  fail) move the ends and hide where a clipping scroll view cuts their caret off; a tap off the highlight clears, on
  it toggles the edit menu (`UIEditMenuInteraction` from iOS 16, `UIMenuController` before: Copy, Select All).
  Touch selection plays a medium impact when the long press selects (the weight of a long press opening a menu) and a
  selection tick as a drag moves an end, as text views do. Pointers (Mac Catalyst's mouse, iPad trackpads) select as
  on the desktops, without handles. The texts are the area's `TextView`s (key: their node), listed again when a
  gesture starts and, while something is selected, after every batch and scroll; each draws its part of the highlight
  behind its glyphs (`selectionColor`, else the tint, an opaque one at 20%), and texts in an area drop their own `UITextInteraction`
  (`TextView::in_selectable_view`). Resigning first responder clears, so a surface shows one selection. Android
  (`selectable_view.rs`, `SelectableView.java`): the shared Rust model runs on the UI thread over JNI, hit-testing
  through a Java callback; a long press selects a word (the long press haptic), then handles (the text handles' tick
  as an end moves) and a floating `ActionMode` (Copy, Select all, Share). Its items' Ctrl+C and Ctrl+A work for
  areas and single texts alike (`Mounter.selectionShortcut`): from the root when a view has the focus and leaves the
  key, and from the unhandled-key listener when none has, as after a touch. The box around the highlight places that
  toolbar and is `onSelectionChange`'s `bounds` (`selectedBox`); while something is selected it is looked at before
  each frame, so scrolling and layout report it again.
- **Lines that are not mounted**: a component that mounts only the lines in view (`DiffView`) gives its selectable view
  every line (`ViewProps::selection_document`, `nsh_core::selection::document`) and each mounted text the one it shows
  (`ViewProps::document_line`). `SelectionModel` then keeps the selection in that document, and its own ends are where
  the selection meets the mounted texts, which is all a backend draws and hit-tests: Select All, a copy and an end that
  scrolled away cover the rest. A backend hands both props over (`SelectionTexts::document`, `document_line`)
  and tells the model of a new document (`texts_changed`) even when no mounted text changed: a change far from the rows
  in view can take a selection's end away.
- **Ends in list items**: `onSelectionChange`'s `anchor` and `focus` name the list item each end of a selectable
  view's selection is in (`{ key, offset }`). Backends report each end as its text's node and the offset in it
  (`SelectionModel::ends`, `selection::end_fields`) and keep the rows of the ends rendered (`KeptRows`). The engine
  has the core name them (`Core::name_selection_ends`, `core/selection_ends.rs`): from the innermost list cell around
  the text out, the runtime says what it calls each row (`selection::ListItemKey`, `nsh-js` `list::row_key`, the same
  naming as `onViewableItemsChange`). The first row it names gives the key, and the offset is in the copy of that
  row's item; a row it cannot name leaves the end out; rows of lists it does not hold (a Rust component's) go by the
  innermost one's index. The core lists a cell's texts with `selection::list_texts`, which macOS and the headless
  backend also use for an area; the other backends still walk their views themselves. An end outside a list item
  leaves its field out. The web does not report them yet.
- **Selection menu**: `contextMenu` on a selectable view (Rust `Element::context_menu`; the host prop
  `Prop::ContextMenu`; `ViewProps::context_menu: Option<Arc<[MenuItem]>>`) replaces the platform's selection menu when
  set. Unset, each platform's own menu opens as it does today: macOS, Windows and GPUI build their secondary-click
  menu (`text::context_menu`, `chrome::menu`; Windows and GPUI `selectable_view::context_menu`), GTK opens the edit
  popover (`edit_menu`), iOS 16 and later shows the edit menu
  (`editMenuInteraction:menuForConfiguration:suggestedActions:`; iOS 15's `UIMenuController` shows the system's items
  alone), and Android opens the floating `ActionMode` with Copy, Select All, Share and `PROCESS_TEXT` actions
  (`SelectableView.showToolbar`). Set to `nsh/desktop`'s `MenuItem`s, the app's menu replaces the system menu entirely,
  with no automatic item merged: the core keeps plain items, separators and the Copy / Select All roles
  (`desktop::MenuItem::context_menu`: inline sections expanded; other roles, submenus, shortcuts and check marks left
  out; no leading, trailing or repeated separators). The roles keep the platform's labels and act on the selection.
  Each app action runs its `onSelect` (nsh-js keeps the functions by the view's id and frees them with it; Rust's live
  with the binding), reported as the root's `Menu` event with its id, as a menu's. An empty list shows no
  menu, for an app that draws its own bar of actions over the selection (from `onSelectionChange`'s `pageBounds`); the
  highlight, the handles, copying, `clearSelection()`, `selectAll()` and `onSelectionChange` stay. The outermost
  area's menu is the selection's. macOS builds the app-only menu with `chrome::popup_menu`, Windows and GPUI pass the
  app's items alone to their popup, GTK builds the popover from `app_menu` alone, iOS 16's `menu_with` uses the app's
  items alone (groups between separators are inline sections; iOS 15 shows no menu when `contextMenu` is set), and
  Android's `SelectableView.onCreateActionMode` adds only the app's items (`encode.rs` `context_menu`, a count of `-1`
  when unset; an empty menu hides the toolbar without clearing the selection), with their icons (`loadIcons`: the
  toolbar shows them in its overflow, for items of the group `android.R.id.textAssist` alone, so an item with an icon
  is in that group; ColorOS's leaves a gap for an item without one).
  The web shows the browser's menu alone: the browser's renderer drops the prop.
- **Color changes**: a text whose spans change only their colors (text, decoration and background) or which of them
  are hidden keeps its typesetting, measurements and layout where the platform draws colors from the text it mounts
  (`TextEngine::draws_colors_from_text`: macOS, Windows, Linux and GPUI, which also read `hidden` there): only the new
  text is mounted with the layout, so a word fading in, or shown after waiting hidden, costs one draw, not a new layout
  of its paragraph. macOS draws again only the lines of the characters drawn otherwise
  (`AttributedText::recolored_ranges`, `text::damage`). The other backends typeset it again; the terminal
  keeps its measurements then, as a span cut there never changes a width (`TextEngine::shapes_across_paint_spans`).
- **Span states**: a nested `<Text>` has no view to report its interaction states, so the core takes them from the
  events of its link. A span whose classes or state styles read `hover:` is a link hearing `MouseEnter` /
  `MouseLeave` (as a hinted one: no press, no stop of Tab, none inside a span taking presses), and a link reading
  `active:` also hears `PressDown` / `PressUp` (`Core::collect_text`); `Core::span_state` turns those events into the
  span's `HOVERED` / `PRESSED` before anything else handles them (a cancelled press's dropped release too), and the
  restyled span merges into its text again. The platforms only hit-test their links as they already do for hints
  and presses. A color change takes the path above; a decoration line typesets the paragraph again without laying
  out the views around it (`layout_eq`).
- **Where links go**: a link's span with an `href` (`ViewProps::href`, from the hidden builder `Link` sets its own
  with: `TextView` gives each of its links its URL) records it in its block's text (`AttributedText::link_hrefs`, by
  the link's index in `links`, `Core::collect_text`). It is metadata, as `test_ids`: a new one is mounted without
  typesetting again (`metadata_eq`), on a fitted text's drawn spans too (`set_metadata`). Platforms that make a
  link a hyperlink take it: the web draws the link's characters as an `a` (`docs/dev/web.md` "Links of text").
- **Span backgrounds**: `backgroundColor` / `borderRadius` on a nested `<Text>` (its view style, which spans otherwise
  ignore) become `ResolvedTextStyle::background` (`TextBackground`: color, radius and the span's node, so neighboring
  spans that look the same stay apart), inherited by the spans inside it; the block's own background stays its view's.
  Drawing only (not in `layout_eq`). Each backend lists a line's pieces in visual order (clusters, glyphs or runs, with
  their font's ascent and descent) and `BackgroundBox::join` joins the neighbors of one background into a box per
  line, cut to the line's ink (hanging whitespace is not painted); the box is the font's ascent to descent (CSS's
  inline box), rounded on every line (`box-decoration-break: clone`), drawn behind the selection and the glyphs. CoreText
  splits runs where the background's `NshBackground` attribute changes; the web emits the boxes as elements behind
  the runs.
- **Span padding**: horizontal padding on a nested `<Text>` takes room in the line as a zero-height attachment at each
  end of the span (`span_padding`; `TextContext::spacers` marks them, so they place no view), in the span's style so
  its background covers them. Each is glued to the span's characters by a U+2060 WORD JOINER on its inner side
  (`text::PADDING_GLUE`): `[U+FFFC][U+2060]text[U+2060][U+FFFC]`. UAX #14 keeps the characters on both sides of a
  word joiner together, and every engine breaks lines by UAX #14 (CoreText, ICU in `StaticLayout`, Pango,
  DirectWrite, the web's `wrap::glue`), so a line breaks before the leading padding and after the trailing one as
  around the span's characters, never between them and their padding: no orphan padding box at a line's start or end
  (Some engines use U+034F COMBINING GRAPHEME JOINER for this; a combining mark would join the grapheme cluster
  before it, the space before a padded span, so an engine that breaks only between clusters could not break after
  that space). The joiner is default ignorable: no engine draws it or gives it an advance. Both are synthetic:
  `TextGeometry` skips them in its offsets (the core adds the glue's offsets to the spacers), and copies, screen
  readers and `text_without_attachments` leave the glue out with the padding (`AttributedText::is_padding_glue`:
  a word joiner beside an empty attachment, which macOS's link elements also skip when they map VoiceOver's label
  offsets back into the text). The web isolates exactly these joiners as zero-width atoms and leaves them out of its
  DOM runs (browser copy, search and selection therefore leave them out too) while hit offsets stay those of the
  laid-out text; its wide-word splitting counts the glued padding, and its last-resort cuts cross no attachment or
  U+2060.
- **Baseline shift**: `verticalAlign` on a nested `<Text>` moves its characters off its parent's baseline, as CSS
  shifts an inline box: `sub` and `super` (a fifth or a third of the parent's font size and a point, rounded down
  to whole points, Blink's and WebKit's offsets), a length in points (`4`, `"0.25rem"`, negative lowers) or a
  percentage of the span's own line height (`VerticalAlign::Percent`; 1.2 × its font size when it has none,
  `approx_line_height`). `collect_text` resolves it (`VerticalAlign::baseline_shift`) into
  `ResolvedTextStyle::baseline_shift`, added up through nested spans; `text-top`, `text-bottom` and `middle` shift no
  span. The shift is layout (`layout_eq`, `layout_hash`), and a change rebuilds the block (`verticalAlign` lives in
  `Rare`, so the per-node record keeps its size). An attachment with `sub`, `super` or a length, or one inside a
  shifted span, is stored as on the baseline with `AttachmentAlignments::shift`, which `AttachmentAlignments::ascent`
  adds, so every engine that places attachments by it (all but Android's `Attachment`, which reads the shift from
  its encoded attachment) raises it and grows its line; its placeholder's run carries no shift of its own.
  Engines: CoreText (macOS, iOS) sets `kCTBaselineOffsetAttributeName` on the run, which moves its glyph positions and
  grows its line; with a fixed `lineHeight`, `tallest_attachment_line` counts a shifted run as it counts an
  attachment, so the line grows only where the run reaches past the line height. Backgrounds and the decorations NSH
  draws itself follow the run's glyph position. The web engine draws the run that far up, joins its box into its line
  box (the line then as tall as its shifted boxes reach, as CSS's line box), and moves its background with it. Android
  gives the run a `TextLayouts.Shift` span: `TextPaint.baselineShift` moves the glyphs, and as the last
  `LineHeightSpan` of the paragraph it grows each line it is on to hold the run's font where it moved it; `TextBox`
  moves its background and decorations. DirectWrite (Windows) shifts each run's baseline in `WinLayout`, splits runs
  across differing shifts (keeping default shaping without `SetTypography`, so kerning stays identical across
  paragraphs), grows the line by the shifted font's extent (without shifting half-leading on fixed `lineHeight`), and
  keeps backgrounds, decorations, and `ink_y` aligned with `run.baseline`. Pango (Linux) places each shifted run's box
  with a rise and a line height (`shifted_box`, `natural_line_heights`), so the line grows to hold the run's line box, or
  with a fixed `lineHeight` only where its font reaches past that; `LinuxLayout` raises the run's baseline, which glyphs,
  backgrounds and decorations follow. GPUI and the terminal draw shifted runs on the baseline so far (their attachments
  shift). `TextView` sets `super` on `<sup>` and footnote
  references and `sub` on `<sub>` (keeping their smaller size); `RichEditor` marks take `align-super` / `align-sub`
  from the app's part classes.
- **Hidden spans**: `visibility: "hidden"` on a nested `<Text>` (`.invisible()`) marks its runs, and those of the
  spans inside it, `ResolvedTextStyle::hidden`. The core resolves them in `collect_text`: their characters stay in the
  text and lay out as visible ones (`hidden` is not part of `layout_eq`, so toggling it draws again without measuring,
  and where colors are drawn from the text without typesetting either), and they make no links; attachments inside them are hidden views (`Core::hide_attachments`). Each backend skips the
  hidden runs when it draws (glyphs, color emoji, decorations, shadows, animated colors), never relying on the
  transparent color alone; macOS, Windows, Linux and GPUI also leave them out of selection highlights
  (`AttributedText::visible_ranges`), while iOS and Android highlight a selection over them. What leaves
  the text through the user goes through `AttributedText::copied_text` (copies: hidden runs left out, attachments as
  their `copy_texts` or left out) and `visible_text` (screen readers, the test model's texts; macOS's accessibility
  reads `text_without_attachments`, the inline views being read on their own); selectable views copy through
  `SelectionTexts::copied`. Android marks the runs with a span of their own in the laid out text, which its drawing,
  copies and TalkBack read; the web gives the runs `visibility: hidden`.
- **Dashed decorations**: a `dashed` underline or line-through starts and ends with a whole dash, as browsers draw it:
  `nsh_core::DecorationDashes` lays out dashes of three thicknesses with the gaps nearest two thicknesses that fit
  (Chromium's choice; a line too short for two dashes is solid). Backends that draw a span's decorations a run at a
  time (macOS, iOS, Windows, Linux) join the runs of one span side by side on a line (its text in several fonts) with
  `nsh_core::decoration_strokes` and lay the dashes out over the whole line, each run drawing its part
  (`DecorationDashes::within`, or CoreGraphics's dash phase), so a font change neither restarts nor cuts them; GPUI
  strokes a span's run of boxes at once, Android each line of a span (`TextLayouts.Decoration.dashGap`, the Java
  copy of the rule). GPUI, Windows and Linux put dash edges on whole device pixels.
- **Inline attachments**: any other element inside a `<Text>` (also inside its spans) is an attachment: laid out as its own
  layout root in the text's content width (`update_attachments`, `attachment_space`), as CSS lays out an `inline-block`
  in its containing block: its percentages are of that width, it shrinks to fit it (its own max-content width when
  narrower, its min-content width at least) and takes its content's height. The width is that of the text's last final
  layout (`TextContext::attachment_width`), max-content before it has one: `flush_text` lays the attachments out again
  when the text's content box has another width (`fit_attachments`), and when one of them changes size it skips that
  final layout, builds the text again and lays it out in another round of the commit (`attachments_resized`), so the
  text is sent once, with its attachments' sizes. A text sized by its content whose attachment is sized by its width
  (a cyclic percentage) fits them once per commit (`attachments_fitted`) and keeps the width it then takes as theirs,
  so later layouts at that width do not fit them again and widen it again. Then it becomes an object replacement
  character (U+FFFC, `AttributedText::attachments`) that the engine sizes to it (CTRunDelegate; Android a `ReplacementSpan`), so
  it wraps with the text. Its style key `verticalAlign` (`VerticalAlign`, CSS `vertical-align` of a replaced inline
  box, `align-*` classes; kept in the node's `Rare`, a change rebuilds the block) places it in its line:
  `AttachmentAlignments` keeps alignment separately from the legacy `TextAttachment` and
  `AttributedText` structs; `TextEngine::prepare_aligned` accepts it, with a default that calls `prepare` for existing
  engines. On the baseline, a view that holds text stands on the line by the baseline of the first line of
  text in it, as CSS stands an `inline-block` / `inline-flex` box; one without text (an image, a box) stands on its
  bottom edge, as a replaced box. The core finds that text in the attachment's layout
  (`attachment_baselines`, `TextEngine::first_baseline`, which every engine answers) and
  `AttachmentAlignments::baseline` carries how far below the attachment's top it is; every engine places an
  attachment by `AttachmentAlignments::ascent` and `extent`, so the line reserves what is above and below it.
  `TextAttachment::ascent(font, align)` is how far its top is above the baseline (`baseline` the height, the default and the only
  value before; `text-top` the font's ascent, `text-bottom` the height minus the descent, `middle` half the height
  plus the x height), `extent` what the line reserves above and below (each at least 0), both from the
  `FontExtent` of the placeholder's font, the only platform part. Every engine gives the placeholder that extent
  (CoreText's delegate ascent / descent; Android's `Attachment` span fills `FontMetricsInt`, the same rule ported to
  Java with `Paint.getFontMetrics` and the bounds of `x`; Pango a shape whose logical rectangle is the extent and ink
  the box; DirectWrite and GPUI their line boxes; the web its line box, taking the extents only when an attachment
  reaches below the baseline so baseline-only lines keep their height) and places its top `ascent` above the
  baseline, so a line grows where an attachment reaches past the font, as Android's `ImageSpan` grows it. With a fixed
  `lineHeight` a line holding an attachment is at least as tall as its text's lines (the font with the line height
  spread around it, CSS's strut) and grows only where the attachment reaches past that box, on every engine: the
  line height is never a cap that cuts an attachment to the line. The strut is the root `<Text>`'s, carried on
  `AttributedText` as the hidden `paragraph_strut` `ResolvedTextStyle` (only its font size, weight, family, italic,
  font variant and resolved line height count): a smaller nested span never lowers the paragraph or moves its baseline.
  The core always sets it; a directly constructed text without one keeps the engines' historic first-span fallback
  (`AttributedText::paragraph_strut_or_first`). Windows, Linux and GPUI put that box into every custom line;
  CoreText uses it for the paragraph height and returns smaller-span-only lines to the strut baseline (a line cut
  with an ellipsis too, by the metrics of the line it replaces, which CoreText placed); Android gives
  a line with no larger run or attachment the strut's box (`TextLayouts.Strut`). CSS's
  `top` / `bottom` (the line box's) and `sub` / `super` / lengths are not offered: the engines size placeholders
  before lines exist. The headless engine's natural font is 1.2 em (ascent 1.2 em, descent 0, x height 0.5 em), with explicit `lineHeight` spread around that ascent by half-leading. After the final layout the core places its native view, a child of the text view (Android's
  `TextBox` is a ViewGroup for this), on the placeholder (`TextEngine::attachments`); attachments cut off by the line limit or
  an ellipsis move out of sight. Their own children are normal layout children, made with the attachment: a scroll
  view around the text never culls them (`Core::cull_scope`), as its walk does not reach inside texts, though past
  a turn's budget they may wait for the next turns as other views do (`pace.rs`); a text inside them built after the block
  resizes them and builds the block again (`check_attachments`). They take presses of their own; copying gives an
  attachment's `copyText` in its place (`AttributedText::copy_texts`: the text's metadata, as `test_ids`, so a new one
  is mounted without typesetting again; a render's placeholder takes its content's) and leaves the other
  placeholders out. Text inside an attachment takes the color of the text around it (the nearest color set on its
  spans, its block or the views around, as CSS's `color` reaches an inline block and `currentColor` reaches the
  attachment's view), unless it sets its own; the rest of its text style (font, size, line height) is not passed in,
  so the attachment's box is sized by its own content (`Core::inherited_text_style`). A color change on the text
  rebuilds the texts inside its attachments.

- **Rust components** nest texts the same way: `text("a ").child(text("b").underline().on_press(..)).child(view())` is
  one block; a plain string child is a raw text node (as JS's strings), a text's own content its first piece
  (`core/components.rs`, `Part::Raw`).

See also the text pitfalls in [pitfalls.md](pitfalls.md) and the engines in `crates/nsh-platform-ios/src/text.rs` /
`crates/nsh-platform-android/src/text.rs`.

On macOS, inline link accessibility elements interleave with the paragraph's
static text. Headings and app-labelled text keep their name and expose only
link children. Selectable text whose accessibility value is its drawn text,
and its link elements, expose `AXSelectedTextRange` and `AXSelectedText`.
Selecting a range in an element's displayed text uses the enclosing
selectable view's selection, including its copy behavior and `onSelectionChange`.
`SelectionModel::select_range` sets UTF-16 positions directly for this path and
clamps offsets out of surrogate pairs.
