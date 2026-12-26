# Components

Rust components are written in Rust and run by the core on the engine thread. JS only describes the UI: a component is
one node in the JSX tree, its props go to Rust, its events come back. One implementation draws the same on every
platform, is laid out in the same Taffy pass as everything else (no measuring round trip) and keeps its interaction
native.

NSH is layered as GPUI Kit is (`architecture.md` "Layers"): `nsh-core` is its `gpui`, `nsh-base` its `gpui-base`, and
the styled layer, GPUI Kit's `gpui-component`, is never part of NSH. The look of an app is the app's. Rust components
come from two places. `nsh/base` also provides `Avatar` and `AvatarGroup`:
images whose load state drives their fallback natively, and a row that
places its first `limit` avatars.

- **`nsh/base`**: unstyled base components of `gpui-base`'s scope, the crate `nsh-base` (`crates/nsh-base`,
  `nsh_base::registry()`): `Button`, `Link` (a press target that opens its `href`: through the core's `openUrl` flow, or the app's `onOpen` with `openWith="app"`), `Carousel` with `CarouselContent`, `CarouselItem`, `CarouselPrevious`, `CarouselNext`, `CarouselPagination` and `CarouselPaginationItem` (slides on a native scroll view: "Carousels" below), `Checkbox`, `Radio`, `RadioGroup`, `Switch`, `Tab`, `Tabs`, `Toggle`, `ToggleGroup`, `Toolbar`, `ToolbarGroup`, `ToolbarSeparator`, `TitleBar` (a window's own title bar row: it moves the window and pads only the part of it that overlaps the window controls of the window it renders in, measured where it is, against its window's laid out width, in the batch that puts it there (`watch_measure`): `title_bar_insets`), `Select` (one value from a list: "Popups" below), `Combobox` (one value or several from the same list), `Calendar` (a date or a range from months of days), `TimeField` (a time of day by segments), `DatePicker` (a calendar and a time field in a popup: "Popups" below), `Collapsible`, `Accordion` with `AccordionItem`, `AccordionHeader`, `AccordionTrigger` and `AccordionPanel`, `Progress`, `Slider`, `Scrollbar` ("Scroll bars" below), `ColorPicker` with `ColorArea`, `ColorSlider`, `ColorField`, `ColorSwatch` and `ColorEyeDropper` (a color in RGB, HSL, HSB or OKLCH, its parts laid out by the app), `NumberInput`, `OtpInput`, `Pagination` (the pages of a set: Previous, the pages around the current one, ellipses, Next; its places made once, a page change changing what they show), `Tree` (items that hold items, virtualized: the expanded items' rows only, the selection and expansion the app's, one Tab stop whose arrows move the selection), `Command` (a command palette: a search field over the app's commands filtered natively by label and keywords, in a virtualized list under their sections' headers; the highlight projected `focus:` while the field keeps the keyboard focus, `onSelect({ id })`), `EmojiPicker` (a search field over every emoji: "Emoji pickers" below), `Table` with `TableHeader`, `TableBody`, `TableFooter`, `TableRow`, `TableHead`, `TableCell` and `TableCaption` (a table's accessibility roles around the app's rows), `TextView` (`text-view.md`), `ResizablePanelGroup` and `ResizablePanel`, `DockArea`
  (`dock.md`), `Editor` (a code editor, `editor.md`), `DiffView` (the changes between two texts, `diff.md`), `DataTable` (a table over any number of rows and columns, `data-table.md`), the popups on the core's overlays (`Popover`,
  `HoverCard`, `Menu` with `MenuItem`, `MenuSeparator` and `Submenu`, `ContextMenu`, `Tooltip`, `Sheet`: "Popups" below), toasts
  (`Toast`, `ToastStack` and the class `ToastManager`: "Toasts" below) and the
  module `AlertDialog`, beside the navigation `nsh-js` makes for it (`NavStack`, `NavPage`, `Dialog`, `createNavStack`); controls
  (toggles, sliders, selects, popovers, sheets, ...) join as their behavior is written. It is a UI set
  (`Registry::ui_set("nsh/base")`), with the charts' parts `Plot`, `Line`, `Area`, `Bar`, `Grid`, `Pie`, `Arc`, `RadialLine`, `RadialGrid`, `Sankey`, `Treemap`, `PlotAxis`, `PlotLabel` and `PlotAppearScope` in its submodule `nsh/base/plot` (`Registry::submodule`, `js-modules.md`), every host serves by default (`set_ui_sets`' default; embedders with a list of their
  own add `nsh_base::registry()` to it). `nsh_base::registry_of` makes it of some of its parts only
  (`nsh_base::parts`: `core`, the controls, popups, toasts and alerts every app has, and one part per larger
  component, `text_view`, `editor`, `diff`, `rich_editor`, `data_table`, `table`, `dock`, `resizable`, `plot`): a
  runtime that registers fewer parts leaves the others' code out of its binary, as nothing else reaches it (Rust
  builders make a component's instance without the registry). Rust apps use `nsh_base::{button, …}`, make navigation and
  dialogs with `nsh_base::{nav_stack, nav_page, dialog}` (on the core's `Stack`, `Screen` and `Modal` host
  elements, whose builders are hidden building blocks of these), and show system alerts with
  `nsh_base::alert_dialog()`. What goes in is behavior:
  - it owns behavior, state, focus, keyboard handling and accessibility (roles, states, actions), or tells the
    platform (insets, the keyboard's height, the status bar's setting, a system dialog);
  - it has no look: no colors, paddings, radii, fonts or variants of its own; it takes the app's `class` / `style`
    (and styles per state) and children (the exceptions are `TextView`'s default reading typography and the default looks of `Editor` and `DiffView`, colored
    with the theme's tokens and overridable part by part: `docs/dev/text-view.md`, `docs/dev/editor.md`, `docs/dev/diff.md`);
  - its state is controlled: it reports changes (`onChange`, `onOpenChange`, ...), the app owns the value;
  - it exposes its parts (a trigger, a thumb, an item, as slots or child components) instead of fixed markup, so an
    app arranges and styles each.
- **An app's own crate**: its UI set, `#[native_module("app/native")]` (`nsh.json` `"rust"`, `docs/dev/tooling.md`),
  imported by the app's TSX by that specifier. This is the styled layer: an app's own component library (buttons,
  cards, list rows with its look), or a community library a third party publishes as a crate, built on `nsh-base`'s
  behavior and the primitives. `examples/gallery-rs` is one (`gallery/native`), and so is the crate
  `nsh init --template rust` / `mixed` writes (`app/native`).
  What such a crate keeps per engine (the languages and highlighters its editors know,
  `nsh_base::editor::register_language`; a value of `nsh_core::element::global`) it sets up in `Registry::setup`, a
  function each engine serving the set runs once in its runtime before the app's first op (`Core::set_components`).

The TSX gallery and website demos share the repository's internal `examples/nsh-gallery-ui` source layer: design
tokens, finishes, buttons, cards, switches, segmented controls, icons and table part classes. The gallery's
`ui.tsx` keeps navigation and shell state, and the website's `palette.ts` adapts the shared layer to demo layouts.
Visual rules are changed in the shared layer; `nsh-base` supplies the components' structure and behavior.

| Where | What |
|---|---|
| `crates/nsh-core/src/element/` | The API (`nsh_core::element`, `prelude`): `Component`, `Module`, `Class` (`class.rs`, `callback.rs`; direct JS values: `js.rs`), elements, `Styled`, `Theme`, `Registry`, the status bar's layers (`status_bar.rs`), the declarations generator `typescript` |
| `crates/nsh-macros` | `#[component]`, `#[derive(Props)]`, `#[derive(PropEnum)]`, `#[derive(Event)]`, `#[derive(JsObject)]`; `#[methods]`, `#[module]`, `#[class]`; `#[native_module("…")]` (an app crate's set: `docs/dev/tooling.md`); `#[native_components(<platform>)]` (an app crate's native components on Windows, macOS, Linux, iOS or Android: `docs/dev/tooling.md`); `style_helpers!` (the spacing methods of `Styled`) |
| `crates/nsh-core/src/core/components.rs` | The core side: instances, children and slots, events; `core/views.rs`: views, their bindings' patches and regions |
| `crates/nsh-base/` | `nsh/base`'s components and modules, one file each (`accordion.rs`, its parts on `collapsible.rs`'s reveal, `alert_dialog.rs`, `button.rs`, `checkbox.rs`, `number_input.rs`, `radio.rs`, `slider.rs`, `switch.rs`, `tabs.rs`, `select.rs` on `listbox.rs`; `command.rs`, its items indexed once and filtered natively per query, its moves of the highlight `listbox.rs`'s; `emoji_picker/`, the emoji's data and the picker on `command.rs`'s model; `tree.rs`, its items flattened natively into the rows the expanded items show; `color_picker/`, `ColorPicker` and its parts over a color as each space's channels hold it (`model.rs`: the conversions, OKLCH's gamut mapping, the CSS forms it reads and writes); `numeric.rs`, the rules of a number in a range with a step that `Slider` follows and of a number typed as text that `NumberInput` follows; `keys.rs`, the keys a focused control binds; `TextView`, `ResizablePanelGroup`, `DockArea`, `Editor` and `DiffView` directories, `text_view/`, `resizable/`, `dock/`, `editor/`, `diff/`; `rich_editor/`, `RichEditor`'s headless kernel, `docs/dev/rich-editor.md`; `syntax.rs`, the syntax highlighting `TextView` and `Editor` share), one `Registry` (`lib.rs`) |
| `crates/nsh-base/` | `nsh/base`'s components and modules, one file each (`accordion.rs`, its parts on `collapsible.rs`'s reveal, `alert_dialog.rs`, `button.rs`, `carousel.rs`, `avatar.rs`, `checkbox.rs`, `number_input.rs`, `radio.rs`, `slider.rs`, `switch.rs`, `tabs.rs`, `select.rs` on `listbox.rs`; `command.rs`, its items indexed once and filtered natively per query, its moves of the highlight `listbox.rs`'s; `emoji_picker/`, the emoji's data and the picker on `command.rs`'s model; `tree.rs`, its items flattened natively into the rows the expanded items show; `color_picker/`, `ColorPicker` and its parts over a color as each space's channels hold it (`model.rs`: the conversions, OKLCH's gamut mapping, the CSS forms it reads and writes); `numeric.rs`, the rules of a number in a range with a step that `Slider` follows and of a number typed as text that `NumberInput` follows; `keys.rs`, the keys a focused control binds; `TextView`, `ResizablePanelGroup`, `DockArea`, `Editor` and `DiffView` directories, `text_view/`, `resizable/`, `dock/`, `editor/`, `diff/`; `rich_editor/`, `RichEditor`'s headless kernel, `docs/dev/rich-editor.md`; `syntax.rs`, the syntax highlighting `TextView` and `Editor` share), one `Registry` (`lib.rs`) |
| `crates/nsh-core/src/runtime/` | The runtime's Rust modules (`nsh`'s `Keyboard` and `Image` functions, with its environment, accessibility, clipboard, picker, storage and host modules, `nsh/mobile`, `nsh/desktop`), one `Registry` per JS module (`mod.rs`) |
| `crates/nsh-js/src/components.rs` | The JS face of components and modules, made from their specs when a bundle imports the module; `classes.rs`: classes' (on the web classes' machinery), synchronous functions', callbacks |
| `crates/nsh-js/src/declarations.rs` | `nsh/base.d.ts`, `app/native.d.ts`, ...: the declarations generated from each registry (`nsh_core::element::declarations`) with the re-exports and the navigation |
| `nsh_engine::EngineConfig::ui_sets` | The UI sets a surface serves besides the runtime's modules (the platforms' `set_ui_sets`; `nsh_base::registry()` by default; an app's own set: `docs/dev/tooling.md`) |

## Writing a component

- **One file per component**, registered in the crate's `#[native_module]` function (an app's) or in its crate's
  registry (`nsh_base::registry()`, `nsh/base`'s). Start with `use nsh_core::prelude::*;`. The JS export is the
  type's name (`#[component] pub fn Chip` is `Chip`): no name is written by hand. `nsh/base`'s exports are pinned
  by `nsh-base`'s `tests::the_exports_are_pinned`.
- **Props are a struct** (`#[derive(Clone, Copy, PartialEq, Props)]`, its fields `Prop<T>`), **events an enum**
  (`#[derive(Event)]`, or `NoEvent`), choices an enum (`#[derive(PropEnum)]`). The module's export and its
  TypeScript declarations are generated from them, doc comments included, so apps write `<Chip label="New"
  onPress={open} />` with full types; there is no hand-written glue. The props struct's doc comment documents the
  component in TypeScript.
- **A component runs once** and makes its view with `view()`, `text()`, `image()` and other components
  (`text_view()`, `chip().label("New")`), styled with GPUI-style methods (`.px_4()`, `.rounded(px(16.0))`, `.active(|s|
  s.bg(..))`). What changes is a **binding**: a closure or a signal where the value goes (`text(props.label)`,
  `.bg(move || theme().primary)`, `.style_when(props.disabled, |s| ..)`); when what it read changes, only that part
  is updated. A prop is read with `props.x.get()` in a binding and `get_untracked()` in a listener. The root can be
  any element; the app's `class` (merged last, it wins) and `style` apply to it.
- **Colors come from the theme** (`nsh_base::theme()`: shadcn/ui's tokens, a light and a dark value each),
  not literals, so the app's `nsh.json` theme restyles its components and dark appearance switches natively. Read
  `theme()` inside the bindings that use it, so a new theme reaches them.
- **What never changes is plain Rust** (`.when(cond, |v| ..)`, `match` at build time); interaction states are
  variants (`.active(..)`, `.hover(..)`, `.focus(..)`). **What comes and goes is a region**: `when(cond, ||
  el).otherwise(|| el)`, `dynamic(move || ..)`, `each(items, key, |item, index| row)`.
- **The app's content is props, placed by closures**: `header: Prop<Option<Slot>>`, `children: Children`,
  `items: Items` for virtualized rows (in JS `each` and a row renderer, like `List`); `#[prop(lazy)]` on `children`
  has JS make them only while the view places them (below).
- **State is signals** made in the body (`signal(v)`, `computed(..)`, `stored(v)`); listeners are closures that
  write them and emit with `cx.emit(..)`; timers and async work are tasks owned by the component (`set_interval(..)`,
  `spawn(async move { .. })`) and end with it. Methods a ref calls in JS are an API type (`#[methods]`, below).
- **The surface is free functions** whose reads subscribe: `window()`, `safe_area()`, `keyboard_height()`, `dark()`,
  `font_scale()`, `locale()`, `cx.insets()`, `global::<G>()`, `provide_context(v)` / `use_context::<T>()`.
- **Modules are functions without a component**: `#[module] impl AlertDialog { pub async fn show(options:
  AlertDialogOptions) -> Result<AlertDialogResult, String> }` is `await AlertDialog.show({ … })` in JS (`nsh-base`
  `alert_dialog.rs`). A module named like a component adds static functions to it.
- **System UI**: `nsh_base::alert_dialog().title(..).cancel(..).destructive(..).show()` (TSX's `AlertDialog.show({ … })`:
  await an `AlertDialogResult`, whose `action` is the chosen action's id, `None` when closed without one, and `value`
  the text of an alert's `.input(..)`: the system's own text field where the platform's alert has one, iOS, Android,
  macOS, Windows and the web; elsewhere the alert shows without it), `dismiss_keyboard()`, a screen's
  or modal's `.status_bar(..)` (as a view controller's `preferredStatusBarStyle`; a `StatusBarStyle` alone, a
  `StatusBarSetting` or a closure of one), `ModuleCx::set_status_bar(patch)`
  for the default under them; `.inset_padding(..)` / `.inset_margin(..)` on an element; the safe area and the keyboard as styles: `.pt_safe_area()`, `.pb_keyboard()` (`styles.md` "Environment variables").
- **Platform-only props** are an `android` / `ios` / `web` prop of a `JsObject` struct (an app's `ChartWeb { … }`).
- Changing an app's component rebuilds the app's hosts and runners (`rust_app.rs`; `nsh run` does it on save), a
  component of `nsh/base` the dev hosts, `nsh-ios-app` and the Android runtime; TSX using it reloads as usual.

An app's crate exports components, modules and classes of its own the same way (`#[native_module("…")]`,
`docs/dev/tooling.md`): `examples/rust-exports` exports one of each to TSX, each kind of prop, event, function and
member once, with headless tests of its TSX entry.

## The API

```rust
/// A tag with a label.                   // the TypeScript doc of `Chip`
#[derive(Clone, Copy, PartialEq, Props)]
pub struct ChipProps {
    /// The label.
    pub label: Prop<SharedString>,        // required in TS
    #[prop(default)]
    pub tone: Prop<Tone>,                 // #[derive(PropEnum)]: "neutral" | "accent" | ...
    pub accessibility_label: Prop<Option<SharedString>>,   // `accessibilityLabel?`
}

#[derive(Event)]
pub enum ChipEvent {
    /// The chip was pressed.
    Press,                                // `onPress?: () => void`; in Rust `.on_press(..)`
}

#[component]                              // JS export: `Chip`, the function's name
pub fn Chip(props: ChipProps, cx: Scope<ChipEvent>) -> impl IntoElement {
    view()
        .px_3()
        .py_1()
        .rounded(move || theme().radius)
        .bg(move || theme().muted)
        .active(|s| s.bg(move || theme().border))
        .on_press(move || cx.emit(ChipEvent::Press))
        .child(text(props.label).text_color(move || theme().foreground))
}
```

A component is a function that **runs once** (`Component::view`; `#[component]` makes the unit struct named after
the function and its `Component` impl): it makes signals and effects, then its view, under an owner of its own (the
reactive graph of `crate::reactive`, instantiated for Rust in `element/reactive.rs`). What changes is bound: a setter, a
style or a text given a closure, a signal, a memo or a `Prop` (anything `IntoReactive<T>`) is a binding, run again
when what it read changes, and the core applies only what that one binding produced. Nothing renders again and
nothing is diffed. Releasing the host disposes the owner: its bindings, effects, tasks, timers, back listeners and
child components go with it. What leaves goes as one `Delete` per view the core made, as a plain element's does
(every platform takes a deleted view out of its parent), with no `Remove` before it, also for content that leaves
another component's children; only JS's children placed in a component are removed and kept. The design and its
reasons: `reactive-components.md`.

- **Names come from the type**: `Registry::register::<Chip>()` registers it under `std::any::type_name`
  (`my_app::chip::Chip` in the crate `nsh init my-app --template rust` makes: the key the JS face sets as the host's
  `component` prop and the core finds it by, only compared within one binary) and exports it as the type's own name
  (`Chip`; a generic type's without its arguments). A second registration of a type, two types of the same name (two
  versions of a crate) or two components of one set with the same export panic at registration (`Registry::merged`
  likewise for the sets a host serves, the runtime's included, also for modules of the same name); components of
  different sets may share an export. A test pins the runtime's exports (`runtime` `the_exports_are_pinned`). A
  module's JS name is its type's too (`#[module] impl AlertDialog`: `AlertDialog`).
- **Props** are a struct, **events** an enum; the derives produce a decoder per prop (`PropSpec::decode`: the JS
  value into the field's Rust type, when JS sets it), the conversion of an event's data to JS (`Event::data_js`),
  defaults, and the TypeScript types (doc comments included: the fields' and variants', while the component's is
  its `#[component] fn`'s, `Component::DOC`; the props struct's and the event enum's own stay Rust's, and so does
  any part of a doc comment from its first heading on, `# Rust` for notes meant for Rust callers). Field and variant names become camel case in JS. An
  event handler gets one object (`docs/dev/api-naming.md` "Payloads"): a variant with named fields an object of
  them; a variant of one unnamed field an object with that value as `value`, which `#[args(index)]` on the variant
  renames (`onSelect?: (event: { index: number }) => void`); a variant of several unnamed fields names each
  (`#[args(open, reason)] OpenChange(bool, OpenChangeReason)`:
  `onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void`). `#[args(event)]` on a variant of one
  field says its value is the event object itself, passed as it is (`#[args(event)] RowPress(DataTablePress)`); a
  unit variant passes nothing. Value types
  implement `JsValue` (numbers, `bool`, strings, `Hsla` (a CSS color string, as `Color`), `EdgeInsets` (`number |
  Partial<Edges>`, as the host prop `hitSlop` takes it), `Option`, `Vec`, `JsonValue`, `element::Style` (an inline
  `StyleProp<ViewStyle>`, decoded as a host element's `style` is: transforms, shadow offsets and native animated
  values included; Rust builds one with `Style::from_decls` / `with`; a component merges its parts' styles with
  `Style::then`, which keeps their typed styles where `from_decls` over `decls()` drops them (in `nsh-base`,
  `text_view::merge_styles`, which gathers declarations alone in one pass): later ones win among declarations and,
  at equal variant rank, among typed styles of one kind, static or bound, while an element applies its declarations
  after its typed styles and its bound typed styles after its static ones, so a component applies an app's part
  style after its own bound styles; a bound style follows typed styles only when it has some as the element is made,
  so the style of parts a component picks by its own state (a selected row, a focused block, a reused row's
  decorations) goes through `text_view::state_part_style`, which binds it with `state_inline_style` when the styles
  the element can pick are typed; an element that keeps one part all its life needs no such binding),
  `PropEnum`s, `JsObject` structs). A field that can change is a `Prop<T>` (`Copy`): in the
  instance each is a memo of its own, so a new value from JS or from a parent reaches only what read it
  (`props.title.get()` in a binding, `get_untracked()` in a listener). A plain field is read once. The JS face
  decodes a prop when JS sets it and sends the typed value (`Prop::RustProp`, an `AnyValue`); one of the wrong type
  is a warning, as a host element's bad value is (``Gauge.level: expected an integer that fits u32, got 1.5``,
  through the VM's warnings and the dev overlay), and the prop keeps its value (its default in the first render)
  while every other prop is set (one effect reads them all, so each stays tracked); clearing a prop (`undefined`)
  restores its default. Only a decoder's panic or a getter's exception throws, as a render effect's error: by the
  assignment that ran it, or by `mount` in the first render. A Rust parent passes a value
  (`3.into()`), a signal (`n.into()`) or a closure (`Prop::bind(move || ..)`). Platform-only props are an `android` /
  `ios` prop of a `JsObject` struct (an app's `ChartWeb { … }`), as for host elements.
- **`Scope<E>`** (`Copy`) is what the component has of its own: `cx.emit(event)` (to the app's `on<Event>`, or to the
  parent's listener method, `.on_press(..)`), `cx.insets()` (its screen's or modal's insets, reading subscribes) and
  `cx.methods(api)` (below). Everything else is a free function of `nsh_core::prelude`.
- **The app's content is props too, placed by closures**: the component never creates or touches the app's elements,
  it only lays them out.
  - `header: Prop<Option<Slot>>` is `Some` while the app passes non-empty JSX for it: `props.header.place(|h|
    h.px_4())` places it (a region; the closure styles the slot's own node and may give it props, listeners and a
    ref: `|t| t.accessibility_state(move || ..).on_press(..)`; bindings there are live, as on the view's own nodes;
    in a TSX app they go to the app's element in the slot, "Children, slots and rows" below).
  - `children: Prop<Children>`: `.child(props.children)` puts them all at one place among the view's own children;
    `.children_each(props.children, |child, at| view().py_3().child(child))` wraps each one (an `Each` keyed by
    the child's node: a child that stays keeps its wrapper; `at` is a `Position`: `index()`, `count()`,
    `is_first()`, `is_last()`, signals read in bindings). `child.is_text()` says whether it is text (a string or a
    `Text`), so a view can wrap only those in a text of its own and place an icon as it is.
  - `render_code: Prop<Option<Renderer<CodeBlock>>>`: a render function, `renderCode?: (value: CodeBlock) =>
    JSX.Element` in TS (optional; `T`'s TS type, its named types declared), for content the app draws for values the
    view has (a code block of a document, a mention). A renderer of `InContext<A, B>` (a value and what surrounds it) is `(value: A, context:
    B) => JSX.Element`: JS spreads it into two arguments (`JsValue::RENDER_SPREAD`), for a value and what
    surrounds it (`TextView`'s `renderImage(image, { link })`); a Rust closure takes `|InContext(value, context)| ..`. In a binding or region the view calls
    `props.render_code.get().map(|r| r.render(key, value))`: a `Rendered`, a view to style and place as any (in a
    `text(..)` an inline view), whose child is the content. A Rust parent passes `Renderer::new(|v| el)`, a closure
    called on the spot. The app's JS function is called by JS: the element is a placeholder (a view of the core's,
    `Attrs::render`), and after each commit the core sends `JsEvent::Render { host, prop, key, value }` for each
    (prop, key) placed with a value JS has not rendered (the value compared with the one sent last, so an equal one
    sends nothing) and `JsEvent::Unrender` once none of a (prop, key) is placed any more (its region left, the view
    went, another key took its place). The JS face (`$render` / `$unrender`, the host's native-event handler) calls
    the app's function in a root of its own under the component's owner (so context reaches it), inserts what it
    returns into a holder view (`componentRender`: the prop, U+001F, the key) and the holder into the host, replacing
    the key's previous one; the core places the holder as the only child of the key's placeholder (the last one placed
    when a view places a key twice; a list shows each row in one cell at most, so a row's key is placed once;
    none placed: it waits out of the tree for the `Unrender`). Until its holder
    arrives a placeholder is empty, so a list cell holding one is not measured (`Core::cells_awaiting_renders`): its
    row keeps its estimate (or its last size) and stays in the window, and is measured in the commit the holder
    comes in; measured empty, a list in a view sized by its content would shrink that view's viewport to nothing
    and render no row. The roots go with their holder or with the component (`core/renders.rs`; `nsh-js`
    `components.rs`). The decoded prop names its host, so a view may pass it on to a nested component's prop. Keys
    are unique among a component's renders of one prop.
  - `data: Prop<Rows>`: rows of data the component reads by key, `data: T[]` in TS with `#[props(generic)]` on the
    props (the props generic over `T = any`, as a component with rows is, the default for a component given no rows
    of its own). `Rows` reads each row's number and string fields once, when JS sets the prop, into a column per
    key (`Rows::column(key)`, `NaN` where a row has no number), so the component scales and draws them without calling
    into JS again (`nsh/base/plot`). A `RowAccessor` prop reads a value of each row: a field name TS checks against
    the rows' type (`Extract<keyof T, string>`), read natively, or the app's function `(d: T, index) => number`,
    which `RowAccessor::values` calls once per row in the next JS turn whenever the rows or the function change
    (`Rows` keeps the JS array for it, `JsHost::retain`; each call gets the app's own row object, `RowRef`), never
    while the component draws; Rust passes `RowAccessor::key` or `RowAccessor::from_fn`. A `RowText` prop reads a
    text of each row the same way, for what the component shows as text (a value beside a bar) or reads as a
    category (a plot's `colorScale`): a field name, its strings as they are and its numbers written as JS's
    `String(n)` writes them, or the app's function `(d: T, index) => string` for text the app formats
    (`RowText::texts`).
  - `items: Items`: virtualized rows. In JS the component takes `List`'s data props (`each`, the row renderer as
    children, `keyExtractor`, `onLoadMore`, `header`, ... : `ListItemsProps<T>`, so the component is
    generic over the row type). `.list(props.items, |l| l.flex_1().estimated_item_size(px(48.0)), |row, at|
    view().px_4().style_when(move || at.is_last(), |v| v.rounded_b(px(16.0))).child(row))` places the list, lays it
    out (size, columns, padding, gaps, direction; bound layout values update it in place) and wraps each row; only
    rows near the viewport exist and cells are recycled as with `List`.
- **Elements** are `view()`, `text(..)` (its `.child(..)`ren are spans, as nested `<Text>`s: texts with styles and
  presses of their own, strings, inline views and images, regions; the core merges them into one paragraph),
  `image(..)`, the other host elements (`input()`, `scroll()`, `nsh_base`'s `nav_stack()` of `nav_page()`s and
  `dialog()`, `canvas(painter)`, `svg(src)` (an SVG drawn as authored, from an `ImageSrc` as `image`'s or `ImageSrc::svg_markup(text)`: `docs/dev/canvas.md` "SVGs"), `web_view(url)` / `web_view_html(html, base_url)`, `video(url)`,
  `input_accessory_view(native_id)` (iOS's bar over the keyboard; empty off iOS), `native(name)` for the
  embedder's components; `element/host.rs`), strings (as texts) and other components, made as primitives are
  (`chip().label("New").on_press(move || ..)`, below). `.child(..)` (an element, or
  an `Option`, a `Vec`, an array or an iterator of them: `IntoChild<M>`, its marker telling an element from what holds
  elements) / `.children(..)`
  pass it content and a slot's setter (`.header(..)`) fills the slot, as JSX children and slot props do: the content is nodes of
  this view, placed where the nested component's view places the app's; regions in it join its children in place).
  Their abilities are traits: `Styled`, `Accessible`, `Interactive` (`active` / `hover` / `focus` styles, `disabled`,
  `hit_slop`, and the typed events every element has: `on_press` / `on_long_press` / `on_press_down` / `on_press_up` (`move || ..` or `move |e: &PressEvent| ..`: position, modifiers, clicks), `on_layout(Bounds<Points>)`,
  `on_touch(TouchEvent)`, `on_pan_start`, ..., the touch responder: below), `ParentElement`, `FluentBuilder` (`when`,
  `when_some`, `map`: decided once, when the view is made). Each host element has its own props and typed events
  (every option takes a value, a signal or a closure, `impl IntoReactive<T>`, as TSX's props take a value or an
  accessor; an image's `blur_radius` alone takes a value)
  (`input().value(move || name.get()).on_change_text(move |text: &str| ..)`, `scroll().on_scroll(..)`,
  `dialog().on_cancel(..)`; how scroll views and lists scroll is `Scrollable`, shared by `scroll()`,
  `list(..)` and a placed `ListElement`: snapping, `scrollable`, `keyboard_dismiss_mode`,
  `scroll_value(&v)`, refresh, the scroll events); `on(kind, listener)` takes any native event with its raw
  payload. Host props are the core's `Prop`s, kept one per property and diffed by kind against what the binding
  applied last. A listener is a closure (`Listener<E>`: `impl Fn(&E)`) that writes the signals it captured; listener
  methods take `impl IntoListener<E, M>`: a closure of the event, for an event without data also one without
  arguments (`move || ..`), or a `Listener` (a type may implement `Fn()` and `Fn(&())`, so one `From` could not take
  both: the marker `M`, inferred, tells them apart; a helper passing a listener on takes `impl IntoListener<E, M>`
  too). It runs
  under the owner current when it was made (the component, the run of a region or the row whose view made it:
  `Owner::scope`, no batch, so writes notify as they happen), so the signals, animated values, refs and tasks it
  makes are that owner's and go with it rather than living as long as the surface. Once that owner is disposed the
  listener no longer runs (its view is gone), events already queued for its node included: a region that runs again
  disposes its last run's owner at once, while the core drops that run's handlers at the end of the binding batch,
  before the next event round in the commit. A node made again that goes on listening to its layout reports its frame to the new run's listener,
  as a listener added after layout learns it. This initialization targets the new run's listeners alone; listeners
  retained from outside the region and JS handlers keep receiving frame changes. The same rule applies to a
  placed slot: initialization uses the app element that receives the slot's handlers, while retained listeners stay installed. When the owner is disposed while a listener or task runs under it (a
  press closing the view it is in, then going on), the graph's current owner becomes `reactive::DISPOSED` rather than
  the freed slot's id, and
  what is made from then on goes at once: signals and memos are disposed (using them panics, as with any disposed
  signal), effects never run, cleanups run at once (a task spawned there is cancelled), animated values and refs do
  nothing. An owner put back after a nested run that was disposed meanwhile is `DISPOSED` too
  (`Graph::enter_owner` / `leave_owner` keep its generation).
- **What comes and goes is a region** (`element/flow.rs`): `when(cond, || el).otherwise(|| el)` (TSX `<If when={..} else={..}>`) makes a branch when the condition flips to it and drops the other; `dynamic(move || ..)` (an element, an `Option`, a `Vec` or an array) is made
  again whenever what it read changes (a component in it is a new one: it runs once per element made, as in TSX);
  `each(items, |item| key, |item, index| row)` makes a row when its key comes and keeps it, its `item` and
  `index` signals updated, while the key stays; `catch_error(|| view, |error,
  reset| fallback)` shows the fallback once something under it panicked (a binding, a listener, an effect, a
  component's view: the failed part is disposed; `reset.reset()` makes the view again; unhandled errors are logged,
  `js` target). A modal is presented while it is in the view (a `when` of it), a screen pushed while it is in its
  stack (an `Each` of the routes: the screens below keep their state; `on_dismiss` reports a native pop). The root
  can be any element: the host becomes it (a screen, a modal, a text, a list); a component as the root is made on
  the host itself (no view of its own); a region as the root goes in the host view.
  An update of an `each` passes its rows in order and keeps each one while the key in its place is its own: no map
  of the rows, and nothing written for a row whose item is equal. Only from the first place whose key is another
  are the rows left looked up by key (`Rows::update`, `element/flow.rs`; with a key twice among the rows the map
  of them all decides, as before). The core likewise leaves the elements a run starts with, kept in their places,
  as they are while their item bindings update the content, and matches only what follows them
  (`reconcile_region`, `core/views.rs`). Region placement checks the actual child order before moving nodes
  (`core/views.rs`), after updating anchors and slots. A slot's content that moves between two placements in one
  commit is inserted at its new place as the placement is reconciled. Placements are versioned and each placeholder
  remembers the version it applied: an older placeholder leaving after a newer one cannot unplace the content. This
  holds for both a Rust `.fill(..)` (`Part::Filled`) and a slot JS passes (`Part::Slot`, `componentSlot`).
  Regions that only populate or retain
  nodes skip listener and binding cleanup. When nodes leave, affected views are cleaned once per binding batch;
  recycled list cells use the same boundary when their static children leave.
- **Canvases** draw what a `Painter` recorded (the Canvas 2D operations: `.fill_style(..)` / `.stroke_style(..)` take
  colors, `CanvasGradient::linear` / `radial` / `conic` and animated values; `.stroke_path(&canvas::svg_path(d))`;
  `measure_text(font, text)` is `measureText`; `.fill_style_from_view(initial)`, `.stroke_style_from_view(initial)`,
  `.line_width_from_view()` and `.line_dash_from_view()` paint with the canvas view's `fill` / `stroke` /
  `strokeWidth` / `strokeDasharray` (inherited as CSS inherits them, `currentColor` its text color), which the core
  sets before the platform gets the drawing (`Drawing::view_paints`), so a component's shapes take the app's
  `fill-*` / `stroke-*` classes and follow them and the appearance without being drawn again;
  `.fill_background_from_view(area)` fills the current path with the canvas view's background (`bg-*`,
  `bg-linear-*`: a gradient under a chart's line), which the view then draws only there; operations built by hand take `painter.num(&v)` / `.paint(..)` and go
  in with `.op(..)`; `isPointInPath` / `isPointInStroke` are `painter.is_point_in_path(point, rule)` /
  `.is_point_in_stroke(point)` and, with a `Path2D`, `.path_contains(&path, point, rule)` /
  `.stroke_contains(&path, point)`, on a painter made by a function the drawing and the press handler both call, to
  find the shape under a tap). Its geometry is typed as GPUI's painting is: points and rectangles are `Point<Points>`
  and `Bounds<Points>`, lengths `Points`, angles `Radians`, color stops `Percentage`s; the methods that take
  animated values take `f32`, `Points` or `Radians` too.
  `canvas(move || draw(..))` draws in a binding: again when what it read changes (a size kept from `on_layout`, the
  appearance through `color(..)`); a new drawing replaces the old one. Props that take a plain color (an input's
  placeholder color) take `move || color(theme().muted_foreground)`: the theme color for the appearance now.
- **What TS does, in Rust**:

  | TS | Rust component |
  |---|---|
  | the component's body (runs once) | the function's body |
  | `signal(v)`, `memo(f)`, `effect(f)`, `untracked`, `batch` | `signal(v)` (`PartialEq`: equal writes are skipped; `signal_with(v, SignalEquals::Never)` without), `computed(f)`, `effect(f)`, `untracked(f)`, `batch(f)`; `stored(v)` for state nothing displays (`.get()`, `.with(\|v\| ..)`, `.replace(v)`, none subscribing); all `Copy` handles owned by the current owner |
  | event handlers | closures (`move \|e: &E\| ..`) that write signals; `cx.emit(..)` |
  | `setTimeout` / `setInterval`, `clear*` | `set_timeout(d, f)` / `set_interval(d, f)` return a `Spawned`; `.cancel()` clears it; it ends with the component either way |
  | async work | `spawn(async move { timer(d).await; value.set(..) })` on the engine thread, tokio inside; `background(fut)` / `blocking(f)` for `Send` work on the runtime's threads (not in WebAssembly) |
  | `registerFont(source)` | `register_font(data).await` in a task: the font's family name (`nsh_core::font_family`) or why the data is no font; `Action::RegisterFont`, applied by the core (`nsh_core::font_family`, then `Core::register_font`: WOFF / WOFF2 decompressed, the text engine's `register_font`, text measured again; on the web a WOFF font may wait for the decoder's side module and is answered once it is registered). TS's is the core runtime module `fonts.rs`, which fetches a URL first (a refusal, of the URL or a redirect, rejects with `ERR_ACCESS_DENIED`: `Fetch::detailed`, `Core::fetch_refused`) and resolves `{ family }` |
  | `fetch(url)` | `fetch(url).await` / `fetch(HttpRequest::post(url, body).header(..)).await` in a task: an `HttpResponse` (`status()`, `ok()`, `header(..)`, `text()`, `body`) or the error; the engine's network stack and capability checks, as JS's, so it works on the web too; the request is cancelled with its task. `asset:/` URLs (`FileAsset::uri`, `assets!()`), from both, are the app's bundled files, the scheme in any case: the engine's `Net` answers them from `EngineConfig::assets` on the runtime's blocking pool (in WebAssembly in the turn), with no capability, and downloads what the host serves at `Assets::url` (the web page's files it did not preload); hosts are asked for the file by its path alone, `asset:/<path>` with the scheme in lower case and no query or fragment (`asset_file`: one file on every host, as a web server serves it); either way the response answers at the URL asked for, its scheme in lower case and without its fragment (`asset_response_url`), with the type its extension gives (`nsh_core::platform::content_type`, which the dev server serves files with too); a file the host does not have fails as a network error, and so do a path that would leave the host's directory (an empty, `.` or `..` segment, encoded or not, a backslash, a NUL or a colon: `is_inside_assets`; hosts join the path to their directory as it comes) and a method other than `GET` or `HEAD`, refused in `Net::asset` before any host reads the file or is asked where it serves it |
  | `cleanup` | `cleanup(f)` (runs before the owner runs again or goes) |
  | `windowSize()`, `safeArea()`, `keyboardFrame()`, `colorScheme()`, `accentColor()`, `localeSettings()`, `lifecycle()`, ... | `window()`, `safe_area()`, `keyboard_height()`, `dark()`, `accent_color()`, `font_scale()`, `locale_settings()`, `lifecycle()`, `reduce_motion()`, `screen_reader()`: reading subscribes (`layout_rtl()`, the surface's direction, is a hidden accessor for `nsh-base`'s controls only, which trade Left and Right by it: Rust's `rtl()` is dropped, apps set a view's `direction`) |
  | `<Window>`, `Window.open`, `currentWindow()`, `WindowRef`'s `set({ title, titleBar, … })`, `setMode`, `setBounds`, `setPlacement`, `close()`, `on(..)`, `titleBar()`, `windowState()`, `displays()`, `Menu.setMenuBar`, `Application.quit()`, `Application.restart()`, `Application.launchAtLogin()`, `Application.setLaunchAtLogin(enabled)` (`nsh/desktop`) | `element::desktop::window()` (a builder: `.id()`, `.kind()`, `.title()`, `.attributes(..)`, `.open(..)`, `.on_open_change(..)`, `.content(..)`), `current_window()` / `main_window()` (a `WindowRef`: `set(WindowAttributes)`, `set_mode(..)`, `set_bounds(..)`, `set_placement(..)`, `close()`, `state()`, `on_close_press(..)`, `on_focus_change(..)`, …), `title_bar()`, `displays()`, `set_menu_bar(..)`, `quit()`, `restart()`, `launch_at_login().await` (a `bool`) / `set_launch_at_login(true).await` (a `Result<(), LaunchAtLoginError>`) in a task (`Action::LoginItem` and the core's backend thread, as JS's); the same window commands and native controls, with title-bar insets forwarded through `element::Environment`; `.window_drag(bool)`, `.window_control(..)` and `.window_resize(..)` on any interactive element mark native title bar regions |
  | `Menu.setApplicationMenu(items)`, `Menu.popup(items, at)` (`nsh/desktop`) | `element::desktop::set_application_menu(vec![MenuItem::submenu(..)])` (`None`: the default menu), `popup_menu(items)` / `popup_menu_at(items, at)` (an `Answer<()>` once it closes); `MenuItem::new(label).shortcut("mod+n").icon(asset!("new.svg")).on_select(f)`, `::role(..)`, `::separator()`, `::submenu(..)`. The same `DesktopCommand`s as JS's; a view's item ids start at 2^31, above JS's, and the core runs a view's handler (under the owner that set the menu, while it lives) when the root's `Menu` event reports it; a context menu closing goes to both sides (`element/menus.rs`) |
  | `pixelRatio()`, `Math.round(x * pixelRatio()) / pixelRatio()`, `platform.os` / `version` / `idiom` / `desktop` / `catalyst` | `pixel_ratio()`, `round_to_nearest_pixel(v)`, `os()`, `os_version()`, `idiom()`, `is_desktop()`, `is_catalyst()` |
  | `Intl.NumberFormat()`, `toLocaleString()` (the user's locale) | `locale()` (a `Locale`: `de-DE`; reading subscribes), formatted with a Rust crate: `Intl` and the locale-aware `toLocale*String`s are JS globals of TS apps |
  | `requestAnimationFrame(cb)`, `cancelAnimationFrame` | `request_animation_frame(\|at\| ..)` returns a `Spawned`; in a task `next_frame().await` (an `Instant`), once per frame in a loop |
  | a view's `direction` style | `.direction(LayoutDirection::Rtl)` (`Styled`); the surface's direction follows the user's language |
  | `import logo from "./logo@2x.png"`, `import font from "./a.ttf"` | `const LOGO: ImageAsset = asset!("logo@2x.png");` (`image(LOGO)` lays out at its natural size), `const A: FontAsset = asset!("a.ttf");` (`.font_family(A.family)`), with `registry.assets(assets!())` (below) |
  | `Image.getSize(src)`, `Image.prefetch(src)` | `image_size(src)` / `prefetch_image(src)`: answers to await in a task |
  | `Clipboard.writeText(text)`, `Clipboard.write({ text, html })`, `await Clipboard.readText()` / `hasText()`, `writeImage(src)`, `readImage()` / `hasImage()`, `readFiles()` (`nsh`'s `Clipboard`) | `set_clipboard_text(text)`, `set_clipboard_item(item)` (a `ClipboardItem`: one item as a plain object of its formats, `text` and `html`, named as GPUI's and the DOM's), `clipboard_text()` / `clipboard_has_text()`, `set_clipboard_image(uri)`, `clipboard_image()` (an `Option<ClipboardImage>`) / `clipboard_has_image()`, `clipboard_files()`: answers to await in a task (the app's `capabilities.clipboard` applies as for JS) |
  | `await Storage.getItem(k)`, `setItem(k, v)`, `removeItem(k)`, `keys()`, `clear()` (`nsh`'s `Storage`) | `nsh_core::storage::Storage::get_item(k)`, `set_item(k, v)` (`Err(StorageFull)` past the quota), `remove_item(k)`, `get_all_keys()`, `clear()`: synchronous (the entries are in memory on the engine thread; TS promises settle once `StorageBackend::flush` says the change is on disk, Rust's calls return before and an error is logged), and the same entries the app's JS uses, so a TSX entry and a Rust entry of one app read each other's data |
  | `Storage.on("change", listener)` (`nsh`'s `Storage`) | `nsh_core::storage::Storage::on_change(f)`: the changes another window, view or (web) tab made, under the current owner; this engine's own changes do not come |
  | `announce(message)`, `setAccessibilityFocus(ref)` (`nsh`'s accessibility API) | `announce_for_accessibility(msg)`, `note.set_accessibility_focus()` (an `ElementRef`) |
  | `safeAreaInsets()` | `cx.insets()`: the insets where the component is (the nearest screen's or modal's, else the surface's safe area) |
  | a signal or store at module level | `global::<G>()`: a `Signal<G>` of the surface, made with `Default` (shared by its components and modules) |
  | `context(default)` / `<Ctx.Provider value>` / `Ctx()` | `provide_context(value)` in the body; `use_context::<T>()` below it (through the app's elements too: a component passed as another's children or slot content, from JS or a Rust view, reads the context where that one places it); provide a signal to change what readers see |
  | `createAnimatedValue`, `Animated.spring`, `interpolate` | `animated_value(0.0)` (`Copy`, kept by the current owner); `.bind_translate_y(&v)` / `.bind_opacity(..)` / `.bind_background(..)` / `.bind_border_color(..)` / `.bind_color(..)` / `.bind_scale(..)` / `.bind_rotate(..)`, `.pan_values(..)` (drags move it natively), `.pinch_value(&scale)` / `.rotation_value(&angle)` (TS `pinch={{ scale }}`, `rotation={{ angle }}`), `scroll().scroll_value(&v)`, canvas arguments (`Painter::new().fill_rect(0.0, 0.0, &v, 4.0)`); `v.spring(to, Spring::default())` / `.timing(to, ms, easing)` / `.timing_with(to, Timing { delay_ms, .. })` / `.decay(..)` / `.decay_within(.., (min, max), bounce)` return an `AnimationEnd` to await; `v.value()` (`getValue()`; after `v.stop()`, the `{ value }` of `stop()`'s promise) an `Answer<f32>`; `v.set_offset(..)` / `.flatten_offset()` / `.extract_offset()`; `element::sample_easing` / `sample_spring` / `sample_decay` (`Easing.sample`, `Animated.sampleSpring` / `sampleDecay`) the curves, to draw them; `v.interpolate(..)`, `.interpolate_with(.., Interpolation { extrapolate_left, extrapolate_right, easing })`, `.add(..)`, `.diff_clamp(..)` derive nodes |
  | `Animated.sequence / parallel / stagger / delay / loop`, `.start(cb)` / `.stop()` / `.reset()` | `Animation::sequence([Animation::timing(&v, to, Timing::new(ms, easing)), Animation::delay(ms), Animation::spring(..)])`, `::parallel(..)` (`.stop_together(false)`), `::stagger(ms, ..)`, `.looped(iterations)` (`.reset_before_iteration(false)`); `a.start()` returns an `AnimationEnd`, `a.stop()`, `a.reset()` |
  | `keymap.bind("mod+k", f, { scope, when, repeat, passThrough, forFocus, overFocused })`, `keymap.label("mod+k")` (`nsh`'s `keymap`) | `on_key("mod+k", \|keystroke\| ..)` / `on_key_with(k, KeyOptions { scope, when, repeat, pass_through, for_focus, over_focused }, f)`, bound while the current owner lives and only in the window bound in (`current_window`, or, for a component JS places in a `Window`, the window its view is in: a binding fires only for keys pressed in that window, `KeyBinding::window`; JS bindings made inside a `<Window>` are that window's, and app-root ones are app-wide, as `KeyScope` says; a `forFocus` one made in an event handler, which has no owner, or in the implicit first window is of that view's window on the desktops, `window::focus_window`); `key_label("mod+k")` (`⌘K`, `Ctrl+K`). The core joins the views' bindings to JS's in the root's one table (a view's after JS's: it wins on the same keystroke; bindings `OverFocused::Always` (`overFocused: true`), JS's or a view's, come after both, so the app takes a key a focused component binds, and the overlays' Escape, one per window, stays last) and runs a view's handler itself when the root's `KeyCommand` reports it; their ids start at 2^31, above JS's (`element/keys.rs`); `on_key_char(KeyOptions, \|text\| ..)` (Rust only) takes the characters a key types on the layout in use, in their case, while no text input edits (with `When::Always`, while one does too: a menu the pointer opened over a field) or input method composes (a list's typeahead: Shift capitals, `é`, `ж`), which the platform matches with `Keymap::find_typed` after the keystroke bindings and reports with the binding's id and the text |
  | (none: a JS app's scroll view or list is its own; Rust views watch one they did not make) | `watch_scroll(target, \|e: &ScrollEvent\| ..)` (offset, content size and viewport, when first found and on every change, whoever listens to its `on_scroll`), while the current owner lives; `target` (`\|\| r.node()`) is resolved again in every commit, so a ref set later in the render is found; `NodeRef(id).scroll_to(offset, animated)` scrolls a node such a target names. The core runs a scroll watch at the end of the commit round that changed what it reports, and another round sends what it changed; a hover watch has the node listen to the pointer, as a hint's anchor (`element/watch.rs`, `core/watch.rs`; `nsh_base::Scrollbar`) |
  | (none: JS's elements are in the order JS makes them) | `nsh_core::element::watch_order(\|\| refs, \|order: &[usize]\| ..)` (`#[doc(hidden)]`, for `nsh-base`'s roving focus; not in the prelude), while the current owner lives: the order the tree has the elements in, as indices into the list `refs` gives (those no node in the tree carries last), heard only when it differs from the list's; the core looks at the end of the commit round the watch is made in, of one after the returned `OrderWatch` is `invalidate()`d (an item came) and of one that moved a node inside the subtree the elements share (`Core::insert` of a node with a parent notes the parents it left and joined; a watch looks again when its elements' nearest common ancestor at its last look is one of them or above one: an app's keyed reorder of its elements, never a list of rows each with a group of its own reordered), and another round sends what the handler changed. A round that moved nothing there and invalidated nothing costs nothing (`element/watch.rs`, `core/watch.rs`). `watch_placement` also hears which elements are on a node out of the tree, looking again after a round that took a node out of that subtree, and while an element is away after any that put a node in or took one out |
  | Local layout direction | `ElementRef::layout_rtl()` (`#[doc(hidden)]`, used by `Slider` and roving focus) returns a read-only signal with the direction of the element carrying the ref, or `None` while it has no element. The core refreshes the signal when the ref changes its target or the layout direction changes. Updating the signal requests another commit round, which applies dependent bindings before the mount batch is sent. |
  | (none: JS measures with `ref.measure()`) | `nsh_core::element::watch_measure(\|\| r.node(), \|m: &Measurement, root: Size<Points>\| ..)` (`#[doc(hidden)]`, for `nsh-base`'s `TitleBar`; not in the prelude), while the current owner lives: what `ref.measure()` would answer (the frame in its parent and the place in its root view) and the size of that root view (a window's content, a modal, the surface) from the same layout, when the element is first laid out and whenever any of them changes, also when only an ancestor moved it, which its own `on_layout` does not hear; the core measures each watch's element (`Core::measure_in_root`, a walk up its ancestors) at the end of every commit round into a buffer it keeps, skips a watch an earlier handler of the round removed before asking its target, runs the handler there and another round sends what it changed, so a view placed by where it is is placed in the batch that moves it, where a `measure()` started from `on_layout` answers after the batch went out. Rounds that run out (`MAX_VIRTUAL_ROUNDS`) while a handler keeps moving its own element (it ran in the last round and an earlier one of the commit) leave those watches with the last layout as seen, so later commits do not run them again; an overlay's root view is the one hosting it (`element/watch.rs`, `core/watch.rs`) |
  | `BackHandler.on("press", f)`, the function it returns | `on_back_press(\|\| -> bool)`: registered while the current owner lives (only while a signal holds: inside an `effect`). After modals and before stacks, the views' listeners run newest first, then JS's; when none returns true the core sends `Command::Back`: the top stack pops, else the app exits (`element/back.rs`) |
  | `BackHandler.on("progress", f)`, the function it returns | `on_back_progress(\|e: &BackProgressEvent\| ..)`: registered while the current owner lives; every listener hears every step of a gesture the app follows, the views' newest first, then JS's (`element/back.rs`) |
  | `<ErrorBoundary fallback>` | `catch_error(\|\| view, \|error, reset\| fallback)` |
  | a class TS uses (`new Tally(3)`, `tally.add(2)`, `tally.count`, `await tally.save(p)`) | `#[class]` on the struct and its `impl`, `registry.class::<Tally>()`: synchronous members run in the call, `async fn`s return promises |
  | a function returning its value (`checksum(bytes)`) | a `#[module]` function without `cx` (not `async`): it runs in the call |
  | a callback TS passes (`items.sort((a, b) => ..)`, a listener) | a `Callback<A, R>` parameter: `call(args)` inside a synchronous call, `post(args)` / `call_async(args).await` from tasks; kept in a class's field, it is collected with a cycle through the object |
  | `<Overlay anchor={ref} placement="bottom" onPressOutside onCancel>` (`nsh`) | `overlay().anchor(&r).placement(Placement::Bottom).on_press_outside(\|p: &Point<Points>\| ..).on_cancel(..)` (`.anchor_point(p)` for a point, `.align`, `.offset`, `.margin`, `.on_position(\|p: &OverlayPosition\| ..)`): on top of the root view, outside the parent's layout and clipping (`elements.md` "Overlays"); a whole-window layer is `.inset_0()`, a dialog `nsh_base::dialog()` |
  | `ref={el}`, `el.focus()`, `await el.measure()` | `element_ref()`, `.element_ref(&r)` on the element, `r.focus()` / `.scroll_to(..)` / `.seek(..)` / `.command(..)` from listeners and tasks; `r.measure()` is an `Answer<Option<Measurement>>` (`frame: Bounds<Points>`, `page: Point<Points>`) to await in a task |
  | `onStartShouldSetResponder`, `onMoveShouldSetResponder(Capture)`, `PanResponder.create` | `.claim_touches(TouchClaim::on_start())` (`::on_move()`, `.capture()`, `.ask(\|request: &ClaimRequest\| request.claim())` to decide with state and the gesture, `.block_native(false)`; `TouchClaim::on_pan(PanActivation::horizontal(px(10.0), px(10.0)))` (`panActivation`) claims when the platform activates a pan, deciding on the main thread, `elements.md`), `.keep_touches(true)` (`onResponderTerminationRequest` → false); `.on_responder_grant` / `_move` / `_release` / `_terminate` / `_start` / `_end` / `_reject` get a `ResponderEvent` (the finger's `location` and `page`, `Point<Points>`, and `gesture: PanGesture`: `delta`, `vx`, `vy`, the centroid's `position` and `origin`; `PanGesture::begin` / `update` follow one from `on_touch`) |
  | a ref to a component, `await counter.value()`, `counter.setValue(5)` | `component_ref::<Counter>()`, `counter().component_ref(&r)`, `r.api::<CounterApi>()`: the API its view registered, its methods called directly |
  | `<List header footer empty separator stickyHeaderIndices stickyHeaderOffset viewabilityConfig onViewableItemsChange loadMoreThreshold initialScrollIndex initialScrollAtEnd>` | `list(count, row).header(..).footer(..).empty(..).separator(\|\| ..).sticky_header_indices(..).sticky_header_offset(..).viewability(..).minimum_view_time(..).on_viewable_items_change(..).load_more_threshold(..).initial_scroll_index(..)` (or `.initial_scroll_at_end()`): the header, footer and empty view are part of the view, never recycled |
  | `<List maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 40 }}>` | `.follow_end(px(40.0))` (`ListLayout`: on `list(..)` and on a placed `ListElement`) |
| `<List maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 40, animated: true }}>` | `.follow_end(px(40.0)).follow_end_animated(true)` |
| `<List viewport="parent">` (in a `Scroll` with the rest of the page) | `.viewport(ListViewport::Parent)` (`ListLayout`): laid out at its full length, its rows follow the scroll view around it; fixed when the list is made |
  | `<Feed each={rows} keyExtractor header={Header}>{row}</Feed>` (a component with an `Items` prop) | `feed().items(list(n, row).keys(move \|\| ids).header(..))` (the `Items` field's setter) |
  | `<Text>a <Text style={link} onPress={f}>b</Text> <View/></Text>` | `text("a ").child(link("b").on_press(..)).child(" ").child(view())`: one paragraph, links and inline views |
  | `class="group"`, `group-active:`, `dark:`, `disabled:`, `selected:`, `checked:`, `focus-visible:`, `focus-within:`, `activeStyle` / `hoverStyle` / `focusStyle` / `focusVisibleStyle` / `focusWithinStyle` / `disabledStyle` | `.group()`, `.group_active(\|s\| ..)`, `.dark(\|s\| ..)`, `.disabled_style(\|s\| ..)`, `.selected(\|s\| ..)`, `.checked(\|s\| ..)`, `.focus_visible(\|s\| ..)`, `.focus_within(\|s\| ..)` (native, no binding) |
  | `<Button disabled={saving()} onPress={save} class="px-4 active:opacity-60"><Text>Save</Text></Button>` | `button().disabled(move \|\| saving.get()).on_press(move \|\| save()).px_4().active(\|s\| s.opacity(0.6)).child(text("Save"))`: a setter per prop, a listener method per event |
  | `<Button class="bg-blue-500 active:opacity-70 selected:bg-green-500">` (state styles on a component) | `button().bg(..).active(\|s\| s.opacity(0.7))`: `ComponentBuilder`'s `active` / `hover` / `focus` / `disabled_style` and `Styled`'s `selected` / `checked`, on the component's root (`Styled::selected(el, \|s\| ..)` where a `selected` prop's setter comes first) |
  | `<NavPage headerClass="bg-white text-black tint-blue-500">` | `nav_page().header_style_with(\|s\| s.bg(..).text_color(..).tint_color(..))` (theme colors follow the appearance natively; `header_style(Style)`, TS `headerStyle`, wins key by key) |
  | `bg-sky-500` (the palette) | `.bg(palette::SKY.shade(500))` |

- **A nested component is made as a primitive is**: `#[component] fn Chip` makes `chip()` (the function's name in
  snake case, of its visibility), which returns a `ChipElement` (a newtype of `ComponentElement<Chip>`, also made by
  the macro) with every prop at its default (`Props::initial`; a required prop too: its setter sets it). On it:
  - a **setter per prop**, named as the field (`.label(..)`, `.disabled(..)`): it takes what a primitive's setter
    takes, a value of a type that becomes the field's (`IntoProp<T, M>`: `U: Into<T>`), a signal, memo or `Prop` of
    it, a `Reactive`, or a closure returning one (a binding); a number field takes `IntoReactive<T>`, so a literal
    is of the field's type (`.index(1)`); an `Option<T>` field also takes a `T` (`From<T> for Option<T>`) and a text
    one a string (`.label("Save")`); a field that is not a `Prop` takes `Into<T>` (a number exactly its type); a
    slot's setter takes the content to fill it with (`.header(text(..))`), an `Items` field's a `List`
    (`.items(list(..))`); a style field's (`Prop<Style>` or `Style`: `Button`'s `selected_style`) the
    typed styles' closure, as the state styles take (`.selected_style(|s| s.bg(..).text_color(..))`), made into
    the field's `Style` (`From<StyleRefinement>`); a part that shows text takes a `TextPartStyle` (`Select`'s
    `item_style`, `OtpInput`'s `cell_style`), the same closure, typed `StyleProp<TextStyle>` in TypeScript so the
    app's `color` or `fontSize` check (the part's texts inherit them), and a part that edits text an `InputPartStyle`
    (`NumberInput`'s `input_style`, `Select`'s `search_style`), typed `StyleProp<InputStyle>` for `placeholderColor`,
    `caretColor` and `selectionColor` too; both are applied with `.inline_style(move || props.input_style.get())`; a render prop's (`Option<Renderer<T>>`: `TextView`'s
    `render_image`) the closure rendering a `&T` (`.render_code_block(|code| ..)`, made a `Renderer`); the children are
    the element's `.child(..)`ren;
  - a **listener method per event**, named as its TSX handler in snake case (`onPressDown` is
    `.on_press_down(..)`): a unit variant's takes `move || ..` (or `move |_: &()| ..`), a one-field variant's
    `move |value: &T| ..` (a `Listener<T>` too: `IntoListener`), a named-field variant's the event itself
    (`move |e: &ChipEvent| ..`, called for that variant only). Several listeners of one event all run, in order;
    they handle the events instead of the app;
  - what every element takes (`Styled`, `ParentElement`, `FluentBuilder`, the inline style, animated values, insets;
    below) and `ComponentBuilder`'s `.active(..)` / `.hover(..)` / `.focus(..)` / `.disabled_style(..)` (the root's
    states) and `.component_ref(&r)`. `ComponentBuilder` is in the prelude, so `use nsh_core::prelude::*;` and
    the constructor (`use nsh_base::button;`) are all a caller imports.

  A prop's setter is an inherent method, so it comes before a trait's method of the same name: `nsh_base`'s
  `Button`'s `selected` prop before `Styled::selected` (the `selected:` style, then `Styled::selected(button, |s|
  ..)`), a `size` prop before `Styled::size`. The setters and listener methods are made where their types are in
  scope: `#[derive(Props)]` and `#[derive(Event)]` implement `__private::PropField<I>` / `EventVariant<I>` (the
  field's type, the variant's data and how to pick it) and make a hidden `macro_rules!` of the type's name, imported
  with the type (the macro namespace), which the component's `#[component]` expands on its element with the paths
  its signature names; so a component's props and events are of its own crate. The constructor and the element
  type are items of the component's module: a function of the same name there is a conflict (`fn toggle()` beside
  `#[component] fn Toggle`), and a local variable of that name hides it.

  `Component::element(props)` (the props struct whole) and `ComponentElement::on_event` (every event, typed) remain
  for components implemented by hand (`impl Component for X`, which get no constructor) and code generic over
  components; Rust views use the constructors.
- **Platform services** are free functions (`element/ambient.rs`, exported from `element` and the prelude): `dialog(Dialog)` (deprecated for apps in favor of
  `nsh_base::alert_dialog()`, which calls it) shows an alert or action sheet and returns a future of the index
  chosen (-1: dismissed; the answer is the root's `Dialog` event, which the core resolves; JS never sees it); `dismiss_keyboard()`, `animate_layout(..)`, `announce_for_accessibility(..)`,
  `set_color_scheme(..)`, the clipboard (`set_clipboard_text`, `clipboard_text`,
  `clipboard_has_text`), the image information (`image_size`, `prefetch_image`), display frames
  (`request_animation_frame`, `next_frame`: the core keeps the waiting tasks' answers, the engine asks the platform
  for a frame while one waits, `MountSink::request_frame`, and delivers it at `EngineControl::frame`), and the status
  bar (below); they are actions the core applies in order with the view's other changes (`element/services.rs`,
  `core/services.rs`). They work wherever the core runs Rust code: a view's body, its bindings, listeners and tasks,
  and modules.
- **Animated values** (`element/animated.rs`) are nodes of the platform's animation graph with odd ids (JS's are even, like
  node ids: the graph indexes nodes by id, so both must stay dense; ids from 2^31 are the graph's own composite steps).
  `AnimatedValue` and `AnimatedNode` are `Copy` handles, as signals are: the owner current when one is made (the
  component, a region, a row; `reactive::Kept`, a slot of the graph holding the node's `Rc`) keeps the node and releases
  it when it is disposed, so closures share a value with no clone. Used after that, a handle does nothing (its
  animations end at once, unfinished; a derivation of it is no node; a drawing reads it as 0) and never panics. What
  binds a node holds it while bound (`LiveNode`: an element's bound styles, `pan_values` / `pinch_value` /
  `rotation_value` / `scroll_value`, a drawing's slots, a composite's values, a derived node's inputs), so a binding in
  a region that outlives the handle's owner goes on moving, and so does an animation running on it; the node is released
  when the last of these goes. Deriving the same node again gets the live one, through the handle the current owner
  keeps of it (made the first time: `Derived`), so a derivation run over and over adds no slot. Made with no owner at
  all (outside any component), a handle lives as long as the surface, as a signal made there does. Colors interpolated from theme colors (`v.interpolate_colors(&[0.0, 1.0], &[colors::TRACK,
  colors::ACCENT])`, any `AdaptiveColor`) follow the appearance: a binding of the view gives the node the other
  appearance's colors in place when it changes (`AnimationOp::SetOutput`), so nothing is made again and its bindings
  stay; such a node is derived again by both appearances' colors (`DerivedKey`), so interpolations that share their
  light colors, or a constant one and a theme one, are different nodes. Bound style properties go into the element's inline style, before the app's `style` on a host (the core keeps
  the app's and composes the two). The animations' ends come back through `Core::animations_finished` (the engine hands
  JS the rest). An `Animation` is sent whole as one `AnimationOp::StartComposite` and runs in the graph step after step;
  its composite key (odd, JS's even) is what `reset()` restores by, and dropping the last handle releases it (a run
  going on goes on).
- **Element refs** (`element/element_ref.rs`) hold the node of the element that carries them, set when the element is applied
  and cleared when it goes; their commands go out through the executor, and an event's handling applies them right after
  its own changes, so they keep their order. `ElementRef` and `ComponentRef` are `Copy` handles kept by the owner
  current when they are made, as animated values are; the element carrying one holds what it names (`RefTarget`) while
  it is mounted, so mounting and unmounting it never reach the ref's owner. Once that owner is gone, `node()` is `None`
  and commands do nothing, as with no element carrying it. A measurement (`measure()`) waits in the core for the layout
  of the commit it goes out with, as JS's `Command::Measure` does, and is answered there (`Core::measure`); none goes to
  the platform.
- **Element attributes for system UI**: `.inset_padding(insets)` / `.inset_margin(insets)` add to the padding /
  margin the styles resolve to (a dialog's or a component's system insets, so the app's own padding stays; `env()` terms add the same way),
  `.inline_style(props.style)` applies a `element::Style` prop (a value or a binding).
- **A `element::Style` holds JS's declarations, Rust's typed styles or both**: JS decodes a style object into declarations
  (`StylePatch`, applied as the prop it goes to: `selectedStyle`, the inline style); a Rust caller's closure gives typed
  styles, which the element that takes the style (`.selected_style(..)`, `.checked_style(..)`, `.inline_style(..)`) adds
  to its own in the state's variant, as `.selected(|s| ..)` would (theme colors follow the appearance natively, bound
  parts their signals; a bound `Style` adds them as a bound part when it has typed styles as the element is made, so a
  style prop left unset or set from JS costs nothing more), and a page's `.header_style(..)` as `header_style_with`'s.
- **What a view gives a nested component's element** (`chip()`) goes on the component's root, after
  the root's own, as its styles do: an inline style (`.inline_style(..)`), animated values (`.bind_opacity(&v)`,
  `.bind_translate_y(&v)`), insets (bound ones are a binding, applied again when they change), on a rooted
  component's host as on any (`Instance::given`, `RootContext`: the inner first, the outer last, then the app's style
  on the top host). Its state styles (`.active(|s| ..)`, `.hover(..)`, `.focus(..)`, `.disabled_style(..)`, and
  `Styled`'s `.selected(..)` / `.checked(..)`) are variants of those styles, so they follow the states of that root
  (pressed and hovered as reported by the platform when the root takes presses, disabled, selected and checked as its
  view sets them), as an app's `active:` classes on a TSX component do. Listeners and accessibility are not on it
  (a component's element is not `Interactive` or `Accessible`): a component says what it hears and is through its
  events and props.
- An app's own types become static values for setters with `nsh_core::static_reactive!(Tone: Tone);`. A closure
  returning a bare float literal for an `f32` setter needs its type: `move || if on { 0.5_f32 } else { 1.0 }`.

## Methods

The methods of a component's ref in JS are those of an API handle its view makes, holding the signals they read and
write: `#[methods] impl CounterApi { pub fn set_value(&self, v: f64) {..} pub fn value(&self) -> f64 {..} }`
implements `Api`, the view registers it with `cx.methods(CounterApi { .. })` for as long as it lives, and
`#[component(methods = CounterApi)]` (`Component::METHODS = Methods::of::<CounterApi>()`) names it in the spec, so the
JS face builds the ref (`CounterRef`: `node` and the methods, typed from the Rust signatures and docs) with no TS
written. A call converts its arguments in the JS call into a closure an op carries (`RustCall::Method`), so it runs
in order with the props JS set before it, with the API the view registered. JS gets the ref as the component is
made, before its view is (that waits for the commit, and for the host to be in the tree): a call made then, from
the ref callback, waits in the core for the view and runs right after it is made (one whose host goes first fails
with its host). Its return type decides what TS gets:
a method returning `()` gives `void`, with no reply (JS calls it and moves on, a wrong argument throws in the call);
one returning `Result<(), E>` gives `Promise<void>` (rejected with the `Err`'s message: the method runs at the
commit, after the JS call returned, so it cannot throw); one returning a value gives `Promise<T>` (a wrong argument
rejects it). Promises settle from the core's events (`JsEvent::Reply`, the boxed value converted then) in the same
frame's commit rounds. A command (a method returning `()`) given an id, a key or an index the component does not have
(`DockArea.selectTab`, `DiffView.goToHunk`, `Editor.fold`, `DataTable.scrollToRow`, ...) does nothing and logs a
`log::warn!` with the method and the value: it runs at the commit, so it cannot throw, and a silent no-op would hide
the app's bug. Rust calls the methods directly: `ComponentRef::api::<CounterApi>()`.

## Modules

Functions a registry exports without a component (`AlertDialog.show`, `Keyboard.dismiss`) are a
unit struct and its `impl` block, both `#[module]` (the struct's doc comment documents the module; a component of the
same name stands for the struct): `pub fn`s are the functions, typed from their signatures (`Option`
parameters at the end may be left out). The signature decides how a call runs (`FunctionCall`):

- **No context, not `async`** (`Sync`): it runs inside the JS call, as a class's method does (below), converting
  the arguments and the result directly; TS gets the value, an `Err` throws. It computes; the UI's free functions
  (signals, `dialog`, `theme()`) are not there (the reactive graph is not entered).
- **A last `cx: &mut ModuleCx`** (`Op`): the platform's services, applied in order right after the call (a dialog,
  the status bar, focus). Its arguments are converted in the JS call into a closure an op carries
  (`RustCall::Op`, in order with the ops before it), which the core runs in the reactive graph, as a listener: it
  may `spawn` a task (one of no owner, which runs to its end) and make signals. As for a method: returning `()`, it gives `void`, with no
  reply (a conversion error throws); returning `Result<(), E>`, `Promise<void>`; returning a value, `Promise<T>`,
  settled like a method's (a conversion error rejects it).
- **`async fn`** (`Async`): no context; it runs as a root task, reaching the platform with the same free functions
  views use (`AlertDialog.show` awaits `alert_dialog()`'s `show()`), sent as the op above; it gives a Promise of its value
  (`Promise<void>` for `()`), rejected with an `Err`'s message or a panic's.

Parameters are `Arg`s: the `JsValue` types, instances (`Instance<T>`) and `Callback`s; results are `Ret`s. In an op
or a task, instances and functions ride in its closure as they are (`docs/dev/rust-classes.md`, "How calls
cross"). A panic in an op rejects it (its actions dropped). `Registry::module::<M>()` registers it; `components.rs` builds
the object. A module with a component's name is merged into it (the component gets static
functions). `Registry::reexport` re-exports environment values (`safeArea`, `safeAreaInsets`, `keyboardFrame` in `nsh`:
`nsh-js` `env.rs`) under the registry's module, and `Registry::native_values` names the
values `nsh-js` makes for it (`nsh/base`'s `NavStack`, `NavPage`, `Dialog`, `createNavStack`: `navigation.rs`).

The runtime's Rust modules are written the same way (`crates/nsh-core/src/runtime/`,
`runtime::registries()`): one `Registry` per JS module (`Registry::runtime("nsh/mobile")`), always served, which the
core always serves (`Core::set_components` merges the UI sets after them); a call carries what it runs, so a
runtime module's functions never clash with an app set's of the same name. Runtime modules
use the same services as components (`cx.announce_for_accessibility`, `image_size`), and the core's
internal actions for the rest (exiting the app, a ref's accessibility focus).
`#[module(flat)]` exports functions one by one (top-level exports, not an object's). `#[module(name = "test")]` names a
module's object in JS (the type's name otherwise); a module named like a function a flat module of the set exports
is merged into it as into a component: its functions and constants are the function's properties (`test.skip(..)`,
`describe.only(..)`: `Registry::function_members`; TS declares a namespace of the function's name, and the module is
no export of its own). A function returning `Result` rejects
the promise with the error (throws, when it runs in the call); a `NodeRef` parameter is a `ViewRef` in TS (the node's
id, and its object again as a result); an `AnimatedRef` parameter is an `AnimatedValue` in TS (settable only, driven directly on the core via `set`/`stop`, and returning `AnimatedValue` from a `ModuleCx` or `async` call wraps a Rust animation node for JS).

## Classes

A Rust type TS uses with `new` (`docs/dev/rust-classes.md`): `#[class]` on the struct and on its `impl` block
implements `Class` (its `ClassDef`: name, doc, members) and `Registry::class::<C>()` exports it. In the block, `new`
is the constructor (without one TS cannot make it: `private constructor()`), `&self` / `&mut self` functions are
methods, `#[getter]` / `#[setter]` (`count`, `set_count`) the property `count`, functions without a receiver
statics, and `async fn`s (`this: Instance<Self>` first, for a method) members returning promises.

- **Instances live in Rust**, in an `Rc<RefCell<Option<C>>>` (`Instance<C>`), owned by their JS object: an object of
  the web classes' QuickJS class (`nsh-js` `web/mod.rs`) whose slot holds the `Rc` (`classes.rs`), so collection,
  `instanceof`, `new.target` (TS subclasses) and re-entrancy behave as for `URL`. The object being collected drops
  its handle; `dispose()` and `[Symbol.dispose]` drop the value at once, and any use after throws a `TypeError`. An
  instance has one object while both live (`classes.rs` remembers it by the `Rc`'s address): a member returning an
  instance Rust keeps gives the object it has.
- **Members that are not `async` run in the JS call** (`MemberCall::Sync`), outside the core: `nsh-js`'s `CallHost`
  implements `JsHost`, and the generated code converts the arguments and the result directly
  (`JsValue::from_js` / `to_js`, no JSON: the derives implement them too), borrows its instance for the call (a
  re-entrant use throws "used re-entrantly") and catches a panic as an `Error` (where Rust unwinds: the web runtime
  aborts on a panic). A wrong argument is a `TypeError`
  naming the member and the parameter (``Tally.add: `by`: expected a number, got "x"``). `&Other` / `&mut Other`
  parameters borrow another instance for the call, `Instance<Other>` keeps one; results `Self`, `Other` and
  `Instance<Other>` are objects. Another class's object is refused.
- **`async` members are ops** (`MemberCall::Async`): `this` and the arguments are converted in the JS call into
  the start of a task an op carries (`RustCall::Task`), which the core runs as a root task like an async
  function's; the instances ride in it, so a task keeps its instance after the object goes, and the instance it
  resolves with is converted to its object when the promise settles. Ops the engine drops (the VM stopped) reject
  their promises (`Core::discard_ops`).
- **Callbacks** (`callback.rs`): a `Callback<A, R>` parameter is a JS function (`A` one value, `()` or a tuple;
  `(a: string, b: number) => boolean`). `call` runs it on the spot, only inside a synchronous call from JS (it
  panics in a task, and rethrows an uncatchable interrupt when the call returns, and fails inside a collection);
  `post` and `call_async` queue a `JsCall` in `Posts`, one ordered queue the engine makes and hands to the script
  and the core (`HostOptions::posts`, `Core::set_posts`), which the engine runs (`Host::run_posted`) at each
  commit round before the core's events, so a task's posts reach JS before its result. A post made inside a
  synchronous call from JS is parked in its place until an op after the ops JS sent before it is applied
  (`RustCall::Post`: the op's place releases it whichever way the op goes), and what those ops post goes before it,
  so posts run in program order. `call_async` settles a
  promise the function returns; once the VM stops, queued and later calls are dropped and their replies say so.
  `nsh-js` keeps the functions in a table of the context (freed with it, so callbacks Rust keeps longer do
  nothing). `#[class]` on the struct implements the `unsafe trait Trace` from every field whose type implements it
  (chosen by type, so aliases count); the object's mark hook reports them when it is the instance's only owner, so
  a listener that captures its own object is collected; callbacks held elsewhere are roots. Before a collected
  object's value drops, its callbacks are released: its `Drop` calling one finds it gone.
- **A class a signature names is registered with it** (`Registry::module`, `class`, `register` follow the
  members' `ClassRefs`), so its objects have a class, an export and a declaration.

## The status bar

The status bar follows UIKit: the topmost view controller decides (`preferredStatusBarStyle`), Info.plist holds the
default. `element/status_bar.rs` layers the surface's settings (`StatusBarSetting`: style, hidden, animated, each optional),
one `StatusBars` per surface, owned by the core. At the bottom is the app's default: `nsh.json` `"statusBar"` (the
entry's `setup` sends `Command::SetStatusBar`; a Rust app's `Root::status_bar`) and `ModuleCx::set_status_bar(patch)`,
which patch it. Over it, each screen and modal with a `statusBar` (`ScreenProp::StatusBar`, pages and dialogs share
it) holds one entry while it is in the tree: the core keeps the few nodes that have one (`status_bar_nodes`, in the
order they got it); an insert or a removal with any of them in the tree only flags them, and the commit adds the
entries of the ones now in the tree and removes the others' (so a pushed page or a presented dialog is over the
pages below it, and popping or closing removes it). A changed value is set in place and keeps its place. The most
recently added wins, field by field. Each change only marks the layers; `commit` sends one `Command::StatusBar` with
the merged result when it differs from the last one sent.

## Tasks

`element/task.rs`: a small executor of the core runs futures on the engine thread, so they may hold signals and other
`!Send` handles. Each poll runs inside a tokio runtime's context (`Core::set_task_runtime`; the engine's
`EngineConfig::runtime`, else one runtime of two threads shared by the process), so the tokio ecosystem works in a
task: network and file IO, channels; `background(fut)` / `blocking(f)` run `Send` work on the runtime's threads. A
waker may fire on any thread: it sends the engine a `Wake` message, and the loop runs the woken tasks
(`Core::run_component_tasks`). Timers (`timer(d)`, `timer_until(at)`, and `set_timeout` / `set_interval` on them)
are the executor's own, not tokio's: the core fires them as they come due and the engine's loop waits for the
soonest (`Core::next_task_timer`), as it does for JS's, so they are as punctual as JS's on the engine thread (a
tokio timer wakes the engine from another thread, which the OS may run late), and they follow the engine's clock
(`nsh_core::time::now()`, a test's manual one: `architecture.md` "Time"); awaited off the engine thread (in
`background`), a `Delay` is tokio's. `run_on_main_thread(f)` (and `ModuleCx::run_on_main_thread`) queues `f` as a
`MainThreadTask` action; after each commit the engine hands the turn's tasks to its `MountSink::run_on_main_thread`
(`Core::take_main_thread_tasks`), which each platform sends down the channel its batches take, so `f` runs on the UI
thread after the batch of its turn (Android: one `NshView.runMainThreadTasks` post per task, which calls back into Rust). The
default runs it on the engine thread at the end of the commit: the web and headless tests, which have no other; on
the native platforms it runs later, while the engine goes on, so apps learn that it ran from the awaited result. The result comes back as a
future (`OnMainThread`) the platform's thread completes; a panic in `f` is caught there (`MainThreadError`; the web
runtime aborts on a panic), and a task dropped unrun (its surface went away) completes it too. `f` runs outside the
reactive graph and the executor, so it returns a value; the task that awaits it changes what it wants by writing
signals, inside the graph like any other Rust code of the view; the patches that makes go out with the next commit.
`spawn`, `set_timeout`, `set_interval` and `request_animation_frame` return a `Spawned`: the task belongs to the owner
current when it was made and ends with it (or at `.cancel()`), and is polled under it, so what it makes is that
owner's; awaiting a `Spawned` gives its output.

## Environment

The engine hands the core what views may read (`element::Environment`: window, safe area, keyboard height, appearance,
font scale, reduced motion, screen reader, direction, pixel ratio, OS, its version, idiom, locale). The core keeps
each part in a signal of the surface (`element/ambient.rs`), as it does the theme, the globals and each screen's or modal's
insets: `window()` and the like read them, so a binding that read a part runs again when it changes and nothing else
does. The surface's direction follows the user's language: its root's (`Prop::LayoutDirection`, which JS sets from
the language), else the platform's; in a Rust app the core sets the root's direction from the language from the start
and again when it changes. A view's `direction` style sets its subtree's, and each node's resolved direction is what
layout, text and overlay placement read.

## In a terminal

In the Terminal idiom (`idiom() == Idiom::Terminal`, the terminal backend) `nsh-base`'s controls show the terminal's
own form of themselves, as system UI keeps the platform's look elsewhere: text from the terminal's palette, laid out at
its natural size on the Cell grid, so the painter draws it as any text and never guesses a control from GUI geometry.
The app's indicator parts are not mounted there (their `*Class` / `*Style` / slot are ignored); the control's `class`,
`style`, every prop and event, and the app's children (labels) stay. The state the terminal marks natively (the
focused control, the selected or active row, the hovered item, a disabled control) is the painter's, from the roles and
accessibility states the components report (listbox, tree and tab rows their selected state, menu items their focus, checkable ones their checked state, every control its disabled one), never a reverse or dim of their own, so the bandless look of a terminal without known colors marks them too. The marks' colors (`terminal::Tone`): what is on in the accent (`terminal::ACCENT`, a saturated blue the terminal draws as its own palette's blue), what is off in the theme's muted foreground; every state also reads by shape alone, and a disabled control is the painter's to fade; a `Select`'s list, a `Combobox`'s popup and menus are anchored overlays, which the painter raises as popovers. The glyphs and the helpers that build them are in one place,
`crates/nsh-base/src/terminal.rs` (`nsh_base::terminal`), for the components, the painter and these docs.

| Component | Terminal form |
|---|---|
| `Checkbox` | `[✓]` (the `✓` in the accent), `[ ]` (muted) or `[–]` (the dash in the accent) and a space in place of the indicator, then the children in a view of their own beside it (a column: a choice card's title over its description) |
| `Radio` | `[●]` (the dot in the accent) or `[ ]` (muted), a checkbox's width, and a space before the children, in a row (an app's own dot among its children is the app's to leave out) |
| `Switch` | a checkbox's mark and a space in place of the track and thumb: on `[✓]`, off `[ ]`, as terminal apps show an on / off setting (a knob on a track would read as a slider); the role stays a switch for screen readers |
| `Slider` | one row of `─` as wide as the slider, `━` from `min` to the value (a range: between its thumbs) in the accent, the rest muted, a `●` view per thumb on its value's Cell (focus, keys, drags and screen readers as elsewhere; no `renderThumb` content); vertical: a column of `│` / `┃` |
| `Progress` | one row as wide as the bar: full Cells `█`, the partial Cell by eighths `▏▎▍▌▋▊▉`, then `░`, the filled Cells in the accent; indeterminate: a four-Cell segment moving one Cell every 120 ms (only while indeterminate; reduced motion: `░` only) |
| `ColorSlider` | one row of Cells over the slider's width, each filled with the channel's color at that point of the track (role `Image`, hidden from screen readers: the terminal paints it as the color itself, quantized at 256 colors, no fill where it paints none) the thumb a `│` on the Cell of the value (`terminal::COLOR_THUMB`), no line along the track; the slider is the focusable adjustable control, keys as elsewhere, a press or a drag on a Cell picks its value (`color_picker/tui.rs`) |
| `ColorArea` | a grid of such Cells filling the area, as many as its width and its whole rows hold (at most 240 by 64): the hue at each column's saturation and each row's brightness, the picked Cell `◆`; keys, presses and drags as elsewhere |
| `ColorSwatch` | its color as such a fill, four Cells by one row unless the app sizes it; no checkerboard |
| `Calendar` | `cal`'s month: each day its number, right-aligned in a column of two Cells, the columns two blank Cells apart (26 Cells a month; months two Cells further apart), the weekdays' and the header's labels the app's `renderItem`'s; the calendar draws the days, the years and the `‹` / `›` arrows itself as text and leaves out `itemClass` / `itemStyle`; today bold, the days of the months around muted; the painter bands the selected days and fades the disabled ones from their states; the weekdays over their columns (labels, 24pt apart); the month and year views (four years a row) centered in the days' width, so the calendar keeps its width as the view changes |
| `Pagination` | a row of words: Previous, the pages, `…` and Next as text without `itemClass` / `itemStyle` (the app's `renderItem` content kept), two blank Cells apart (an ellipsis a Cell of padding on each side besides the row's gap); the painter bands the current page from its selected state |
| `NumberInput` | with `controlsRight`, the decrement and the increment side by side on the field's row (− then +), not one over the other |
| `Select` | one row as wide as the select (a width given to the select reaches the app's band): the app's `trigger` content, or without one the chosen titles (the app's `placeholder`, muted, while nothing is chosen); the marks over the end of the trigger's band (`terminal::trigger_marks`), each in a slot of three Cells that takes the press (`terminal::mark_slot`): `▾` on the Cell before its last (the last blank, matching the Cell of padding before the text), `×` three Cells before it in place of `clearButton`, muted, in the accent while the trigger is focused or open, pressed or hovered, dim with a disabled trigger; the app's `trigger` leaves those Cells free (three, six with the clear), base's own content leaves them as a box of their width after it; a press on `▾` opens or closes the list; the list opens under it (no cover) |
| `Combobox` | the input one row (no `inputClass` / `inputStyle`), `×` and `▾` in place of `clearButton` and `triggerButton`, on its row in slots of three Cells side by side that take the press, a blank Cell after the `▾`, muted and lit as a `Select`'s; the app's `prefix` and `suffix` a Cell apart from them |
| `DatePicker` | the app's `trigger` with a `Select`'s marks over its band's end (`▾`, and `×` in place of `clearButton` while it has a date to clear) |
| list rows (`Select`, `Combobox`) | each item's title from the row's start, `✓` at the row's end while chosen (a blank Cell while not, a blank Cell before it), one full-width row; headers their title, bold and muted; the list as wide as its widest row, at least the trigger's width; no `renderItem`, `renderGroup` or row classes |
| `Command` rows | the app's `renderItem` content, without `itemClass` or `itemStyle`: the terminal marks the highlighted row (its projected `focus:`) as one band over the whole row |
| `OtpInput` | its field (`caret(false)`) is no wider than a Cell and stands on the middle Cell of the cell that takes the next digit, so the terminal's own cursor shows where it goes; an empty cell shows its slot, `·` muted (`terminal::OTP_EMPTY`), a masked digit `●` (`terminal::OTP_MASK`); the cells' look is the app's `cellClass`: with a border and no fill a cell is a framed box (three rows, its digit in the middle), the painter drawing the next cell's line in the accent |
| `Tabs` | no indicator; the tabs in a row, two Cells apart; the painter draws the selected tab bold (a band only while focused) and the others muted, from each tab's selected state |
| `MenuItem` | a checkable item is its content from the row's start, then the mark at the row's end in place of the indicator: `✓` checked, `●` on a checked `menuitemradio` item, a blank Cell unchecked, so the titles start in one column and the marks line up at the right |
| `Submenu` | its trigger is one menu item row: the trigger's content, then ` ›` in the theme's muted foreground |
| `MenuSeparator` | a row of `─` across the menu |
| `AccordionTrigger` | `▸ ` closed / `▾ ` open, then the children in a row of their own a Cell apart (the trigger's own gap does not part them from the disclosure; an app's own chevron is the app's to leave out) |
| `AccordionPanel` | its content after two blank Cells, under the trigger's title |
| `Tree` | a row the tree draws (no `renderItem`): two Cells of indent a level, `▸ ` / `▾ ` on a folder, two spaces on a leaf, the label; an app's row (`renderItem`) is the app's, its folders marked by the painter in the leading columns the terminal's layout gives a disclosure |
| `TextView` | blocks are one blank row apart, headings included, with no blank row after the last; a rule draws nothing; a heading is its text without the `#` marks, set in bold over its inline styles: h1 and h2 in the accent, h3 in the foreground, h4 and below muted, and h1 alone ruled with `─` across the view in the line color; list markers are text a Cell before the content (`1. ` right-aligned to the widest number, `• ` / `◦ ` / `▪ ` by depth) and stay on their item's first row, a task's `☐` / `☑` (the accent when checked); a footnote reference `[1]`; a quote has `▎` in the accent a Cell before its text, the text muted; a code block is a band one Cell wider than its longest line on each side (its lines wrap at the view's width), under its language as ` ts ` on the line color (unless `codeBlockLanguageLabel` is off); an alert is one band from the body text's left edge to its right, a Cell of padding, its icon and then its text, tinted (on 16 colors and mono, a `│` in its color down its left side); a table is rows of Cells ruled `┌─┬─┐`, `│`, `├─┼─┤`, `└─┴─┘`, a Cell each side of a cell's text, the header bold, its widest column narrowed a Cell at a time (to six at least) until it fits the view, cells wrapping with the `│` sides on every line; an image is drawn in its box as on the desktops (the TUI shows its `[alt]` there where it cannot draw pictures); a formula without the app's `renderMath` is read as text on a band, its TeX's commands their Unicode symbols, `\text{…}` its content, `\frac{a}{b}` `a/b`, spacing a space (`text_view/math.rs`) |
| `RichEditor` | a list marker in flow before its item's content, a space after it, numbers right-aligned to the list's widest (Cells round the indent it sits in elsewhere); a table's box closed on every side; a `blockquote` (its `to_dom` tag) has `▎` in the accent down its left side, a Cell before its blocks; an `hr` is a row of `─` across the editor, in place of the app's hairline (`horizontalRule` part); the caret is the terminal's own cursor, at the sink, which sits on the caret's Cell |
| `DataTable` | a sortable title's indicator is text: `↑` ascending, `↓` descending, `↕` unsorted |
| `Scrollbar` | nothing: the terminal draws its own scroll bars |
| `Tooltip` | a line, not a bubble: its children on the status line, the viewport's bottom row (`status_line.rs`), at once while the focus the keyboard moved or the pointer is on its trigger (the pointer's over the focus's, a toast's message over both); the core's hint overlay follows the trigger and asks as elsewhere, shown with no size and holding the line; no `delay` but `Infinity`, no look or transitions of its own |

Rows that fill a width (a slider's track, a progress bar, a separator) are `terminal::line`: a view one Cell by
itself, stretched by its parent, whose text is made for the number of whole Cells its frame holds (`on_layout` over
the width of one glyph, `measure_text`, which is one Cell in the terminal's text engine), one line, clipped. The checks
are static (`is_terminal()` once per component): outside a terminal no node or binding of the terminal forms is made.
Tests: `crates/nsh-base/tests/base/terminal.rs`.

## Assets

A crate ships files in its `assets/` directory, as TS imports them: `asset!("logo@2x.png")` (`nsh-macros`, the path
relative to `assets/`) reads the file at compile time and is an `ImageAsset { url, size, scales }` (the natural size in
points, `Size<Points>`: `@2x` / `@3x` divide the pixels; `scales` lists the `@1.5x`–`@4x` siblings of a file named
without a density, which `assets!()` ships and images pick from by the screen's pixel ratio, as for TS imports), a
`FontAsset { uri, family }` (`.ttf`, `.otf`, `.woff`, `.woff2`: the family from the font's name table, a WOFF's of the font it holds) or a `FileAsset { uri }`; a missing
or unreadable file fails the build (a variant too, and one whose pixels are off its scale), a changed one builds the
crate again (`include_bytes!`). An `.svg` is an `ImageAsset` too, as TS's import gives, with no `scales` (a vector
draws for any pixel ratio): its size in points is its root's `width` and `height` in absolute units (else one of them
and the `viewBox`'s ratio, else the `viewBox`'s size), read by the macro's own small parser of the root tag (a proc
macro cannot use usvg); one sized in `em` / `ex`, or by what it draws, fails the build. `svg(asset!("icon.svg"))` draws
it as vectors, `image(asset!("icon.svg"))` as a raster.
The URI is `asset:/@<package>/<path>`, apart from the app's own files. The registry
ships the directory: `registry.assets(assets!())` lists every file (`AssetFile`: URI, the file where the crate was
built, kind; the file is `None` in a release build without nsh-core's `declarations`, so a packaged app's binary has no build path, and describing the set for `nsh` in such a build fails, naming the file), which `nsh` (`rust_app.rs`, from the description of the set: each file's path and source) serves in development and
copies into packages next to the imported assets, and whose fonts the engine registers before the first view
(`EngineConfig::ui_sets`, read through `EngineConfig::assets`). `registry.assets_for(&[Os::Web], assets!())`
(`nsh_core::platform::Os`, the `platform.os` values) scopes files to the listed targets: the description carries each file's `targets` (none: every target), `Built::assets_for`
gives each packager (and the web's) its files, and the engine registers only the fonts of its `Environment::os`;
`nsh run`, `nsh sign` and the in-place runners keep every file.

## Styles

`Styled` methods are named as in GPUI and Tailwind (`.flex_row()`, `.items_center()`, `.p_4()` = 16pt, `.gap(px(6.0))`,
`.rounded_xl()`, `.border_1()`, `.shadow_md()`, `.text_sm()`, `.font_weight(FontWeight::SEMIBOLD)`, ...); spacing steps
follow Tailwind's default scale, independent of the app's Tailwind theme. They cover what classes and styles do:
per-side borders and colors (`.border_t(px(6.0)).border_t_color(..)`), `.border_dashed()`, per-corner and start / end
radii (`.rounded_tl(..)`, `.rounded_ss(..)`), `.border_curve(BorderCurve::Continuous)`; shadows of their own
(`.shadow([BoxShadow { .. }])`, `.shadow_color(..)` for them and the presets), `.inset_shadow_sm()`, rings, outlines,
text shadows (`.text_shadow([TextShadow { .. }])`, the presets, `.text_shadow_color(..)`); 3D transforms and
skews, `.transform_origin(..)` / `.origin_top_left()`, `.backface_hidden()`; decorations (`.underline().line_through()`
draw both, `.text_decoration_wavy()`, `.text_decoration_color(..)`), `.uppercase()`, `.tabular_nums()`,
`.writing_direction(..)`; gradients (`.bg_linear_to_br().gradient_from(..).gradient_via(..).gradient_to(..)`,
`.bg_radial()`, `.bg_conic(..)`), filters and backdrop filters (`.grayscale(1.0)`, `.backdrop_blur(px(12.0))`),
`.mix_blend_mode(..)`, the pointer (`.cursor_pointer()`, `.cursor(Cursor::Text)`), transitions (`.transition_colors().duration(150.0).ease_out()`), keyframes (`.animate_spin()`; with TS's own timing keys
`.animation(KeyframeAnimation::new(Keyframes::Spin).duration(800.0))`),
grids (`.grid_cols(3)`, `.col_span(2)`), `.flex_grow(n)`. Tailwind's palette is typed too
(`element::palette::SKY.shade(500)`). An element records declarations (`StyleRefinement`); the core lowers them into the
same rules Tailwind classes compile to (`ClassList`), cached and shared between elements with the same styles. There
is no string to parse and no `.class()`; the one way classes reach a view's element is the app's:
`.app_class(props.heading_class)` (a prop of the app's Tailwind classes for one of the component's parts,
`classes={{ heading: "text-2xl" }}`) resolves them as a host's `class` (the theme's tokens, `dark:`, states) and merges
them after the element's own styles (on a root, before the app's `class` on the host); a bound one applies again when
it changes, and they are resolved again when the tokens change (`Components::app_classes`).

- A style method given a binding (`.bg(move || ..)`, `.opacity(props.dim)`, `.style_when(cond, |s| ..)`) is a bound
  part of the element's style: when one runs again, the core lowers the element's style with the new value and
  applies only the declarations that changed. A step after a bound one in an ordered list (transforms) is kept in
  the bound part too, so the order holds.
- Theme colors are `AdaptiveColor`s (a light and a dark value) and lower into one declaration that picks by
  appearance (`Decl::Adaptive`): the platform's appearance switch restyles natively, without a binding, and the app's
  plain classes still win over it. The appearance is the app's own when it set one (`nsh.json` `"appearance"`, TS
  `setColorScheme`, `set_color_scheme`): the core keeps the system's and resolves `dark` for classes and `dark()`
  from both (`Core::set_appearance`), so a platform reports the system's in its environment while the app forces another
  (reporting the forced one, following the system again would show it until the platform reports once more, #7999); it tells the platform (`MountItem::Appearance`: iOS
  `overrideUserInterfaceStyle` on the root view, presented modals and alerts, the status bar's default style; Android
  the status bar's default style and alert themes; native widgets elsewhere keep the system's).
- `.active(|s| ..)`, `.hover(..)`, `.focus(..)`, `.disabled_style(..)`, `.selected(..)`, `.checked(..)` lower into
  rules on the view's interaction states (Tailwind's ranks): press feedback is native. On a nested component's element
  they style its root. `.group()` makes a view a group and `.group_active(|s| ..)`
  (`_hover`, `_focus_within`, `_named` for `group/name`) styles what is inside it by the group's states;
  `.dark(|s| ..)` styles what is not a color in dark appearance. Nested variants all have to hold. A part of a control
  shows the control's value and disabled state to its own classes and state styles with
  `.project_checked(props.checked)` / `.project_indeterminate(props.indeterminate)` / `.project_disabled(props.disabled)`
  (`gpui-base`'s `SwitchThumb::new(checked)`, `CheckboxIndicator::state(..)`): the app writes `checked:` /
  `indeterminate:` / `disabled:` in the part's class, and only the control's root is an accessibility element.
  The control's press, which only the platform knows, reaches a part through a group: the root is
  `.group_named("nsh-switch")` and each part `.project_group_active("nsh-switch")`, so the part's `active:` applies
  while the control is held wherever the press went down (the label included), changing as for any other state (a
  transform animates with `transition-*`, layout at once). A name of NSH's keeps the app's own `group` classes
  around or inside the control the app's.
  `.project_focused(..)` does the same for `focus:` on the part the keys act on while the control keeps the
  platform's focus (a list's highlighted option, the cell of a code input that takes the next character): NSH has
  no active descendant, and the platform's focus stays where it is. While that focus shows the part shows
  `focus-visible:` too: a tree's keyboard ring goes on `focus-visible:` and stays off after a click.
  What a part shows beyond the states screen readers hear is a boolean `data-*` attribute:
  `.project_data("range-start", is_start)` (`Prop::ProjectedData`) applies the part's `data-range-start:` classes and,
  with `group`, the `group-data-range-start:` ones inside it, as Tailwind's `data-*` variants; a view whose classes
  read none sends nothing when its attributes change. A component names its attributes in its docs, as a calendar's
  days do (`data-range-start`, `data-today`, ...) and a code input's cells (`data-filled`).
- What never changes is plain Rust, decided when the view is made: `.when(variant == Variant::Ghost, |v| ..)`.
- The app's `class` / `classList` on a component (Tailwind) is merged after the root's rules; at equal rank it wins.
  The styles a view gives a nested component element merge the same way (bound ones too: `Patch::Nested`).

## The theme

The core has no theme, as GPUI has none: it keeps **design tokens** (`element::Tokens`: colors with a light and a dark
value, numbers and font families, named as CSS custom properties without `--`: `muted-foreground`, `radius`,
`font-sans`), gives no name a meaning but `font-sans` (the app's default font, as Tailwind's `--font-sans` is a
page's; `font-mono` is the monospaced one) and has none of its own. The theme is `nsh/base`'s: `nsh_base::Theme`
(`crates/nsh-base/src/theme.rs`) has shadcn/ui's tokens, exactly: `background` / `foreground`, `card`, `popover`,
`primary`, `secondary`, `muted`, `accent` (each with its `-foreground`), `destructive`, `border`, `input`, `ring`,
`chart-1` to `chart-5`, `sidebar`, `sidebar-foreground`, `sidebar-primary` / `-foreground`, `sidebar-accent` /
`-foreground`, `sidebar-border`, `sidebar-ring` and `radius`, one field each (`theme().primary`, `theme().chart_1`,
`theme().sidebar_ring`, `theme().radius`), plus Tailwind's fonts `font-sans` / `font-mono` (`theme().font_sans`,
`theme().font_mono`; `None`, the system's fonts). `theme()` returns the theme of the tokens drawn with now, made once
per change of them; an app's own tokens are read by name (`theme().color("up")`). The defaults are shadcn's `neutral` theme (`default-theme.json`, `radius` 0.625rem = 10 pt); no component of
`nsh/base` draws with them but `TextView`'s reading typography and the default looks of `Editor` and `DiffView`.

A theme file is shadcn's registry `cssVars`, as shadcn and tweakcn export them: `{ "cssVars": { "theme": {…},
"light": {…}, "dark": {…} } }` (`theme`'s values in both appearances, `light`'s in the light one and in the dark one
where `dark` leaves them out). Values are CSS: colors (hex, `rgb()`, `hsl()`, `oklch()`, `oklab()`, names,
`color-mix()`, `var(--x[, fallback])` of the same appearance's tokens, the file's or the default's), numbers and
lengths (`rem` is 16 pt, `px`, `var(--x[, fallback])`, and `calc()` with `+`, `-`, `*`, `/`, `min()`, `max()` and
`clamp()` over `px`, `rem`, unitless numbers and `var()`, which `min()`, `max()` and `clamp()` also are standalone)
and font family lists for `font-*` names (preserved as CSS fallback stacks; lists that are empty or name only generic
sans/serif families such as `system-ui` / `sans-serif` / `serif` leave the font to the system), but for `font-weight-*`, numbers as in Tailwind 4; values of no kind a token has (shadows, letter spacing) are left out. A
value written as a color, `var()`, or `calc()` that cannot be read (`#zz`, `lab()`, a `var()` that names no color or
number, an unsupported or malformed `calc()`) is left out and reported, and so
is one that is no color in one appearance where the other's is a color (that color is both's): `nsh build` warns of
them, the core logs them, `setTheme` refuses the file for them. An
app sets its own in `nsh.json`: `"theme": "brand.json"` (relative to `nsh.json`) or the same JSON inline, over the
default. Names the theme adds (`surface`, `up`, `radius-card`) are the app's own tokens, as the variables of a
Tailwind 4 `@theme` are (`Theme::color` / `number` / `font`, `set_color` / `set_number` / `set_font`): classes name
them (`bg-surface`, `bg-up/30`, `rounded-(--radius-card)`; `styles.md`) and TS reads them with `token()` of `nsh`
(`nsh-js` `env.rs`: reactive, a color as `#rrggbbaa` in the appearance shown, a number, a font family), typed by
`interface Tokens`, which nsh writes per app into `.nsh/types/nsh/tokens.d.ts` from the theme
(`nsh_bundler::tokens_declaration`). The bundler checks the
theme; the entry hands the file to the renderer (`nsh:rt` `setup`), which sends it to the root (`uiTheme`) before any
view is made and has `token()` read its tokens at once (`Core::theme_tokens`, given to JS before the bundle runs: the
op reaches the core only after the turn of the first render, which reads them already); the core makes tokens of it
with what a UI set brings (`Registry::tokens_from`: `nsh/base`'s `read_tokens`, which also gives the defaults when the
engine starts and returns what of a file it left out). A Rust app's root carries them (`Root::tokens`), and an app that picks its theme while it runs sets
them with `element::set_tokens(tokens)` (`set_tokens(theme.into())` of an `nsh_base::Theme`; the setter beside the
`tokens()` accessor, as `set_color_scheme` is beside `color_scheme()`). A TSX app calls `setTheme(theme)` of `nsh`
(`nsh-js` `env.rs`; the web's `browser/environment.js` and op 406): `setup`'s way, the root's `uiTheme` and `token()`
reading the new tokens at once, for a file read whole (`ThemeTokens::checked`, else a `TypeError` naming what it
cannot read and nothing changed); `null` sends the file the entry gave again. The core sends the tokens drawn with to the
platform when they change (`Command::Tokens` on the root), which colors its own controls with them (Linux's menus:
`docs/dev/linux.md`; Android's alerts and action sheets: `popover` behind, `popover-foreground` for the title and
the options, `muted-foreground` for the message, `primary` for the buttons and `destructive` for a destructive action,
over the system dialog's shape; iOS's alerts take `primary` as their tint, which iOS 17 draws the regular and cancel
actions in and iOS 26 fills an alert's preferred action (its text field's default button) with, under a white title,
so there a `primary` white does not read on keeps the system's tint; an app without a theme of its own keeps the system's colors on both). Platforms whose own controls take no tokens (macOS's AppKit
alerts and menus, the system-colored dialogs and menus Windows and GPUI draw, the web, a terminal) take the command as
nothing to do and log no warning for it. `nsh_base::theme()` reads the tokens from a signal of
the surface (`element::tokens`): new tokens run again the bindings that read them. An embedding app can give a
surface its own (`Core::set_host_tokens`, `EngineControl::set_tokens`; sent from `Engine::start_with`'s `setup` they
are in the first frame and JS's first render): they win over the app's until cleared, and the app's names they lack
stay, so an embedded app looks like its host (`embedding.md`, "GPUI and GPUI Kit apps").

## The host node and ids

In JS a component is a view (the host element `view`) with a `component` prop naming it (its registered name,
`my_app::chip::Chip`): its **host**. `Core::apply` sees the prop, creates an instance and from then on
intercepts the ops on the host (`intercept`): the host is the root of the component's view, the elements below the
root become nodes the core creates itself. Apps without components pay one check per op. The root can be any
element: at the view's first mount, before the host's native view is sent, the core gives the host the root's kind
(`Core::retag`: a text, a screen, a modal, a list), so the root's props and children apply to it; a root that is a
region goes in the host view. Besides the component's own props, JS sets a view's props on the host
(`nsh_core::element::HOST_PROPS`, declared as `ComponentHostProps`): classes, styles, `testID`, its
accessibility, `tooltip`, `focusable`,
`onLayout`, the desktop file drops (`onFileDragEnter`, `onFileDragLeave`, `onFileDrop`), the mouse over it
(`onMouseEnter`, `onMouseMove`, `onMouseLeave`, `onMouseUp`), `onContextMenu`, the keyboard focus coming in and
leaving (`onFocusIn`, `onFocusOut`) and the actions assistive
technologies perform (`onAccessibilityAction`), so a component is a drop
destination, and hears the mouse, only where the app listens. A component's own prop or event of one of these names
takes its place (`ComponentSpec::host_props`: JS sets the rest on the host, in QuickJS and in the browser, and its
declaration omits it from `ComponentHostProps`): `DataTable`'s and `Editor`'s `onContextMenu` report a row and column
or a text position. A Rust view gives a nested component's element the
same through `ComponentBuilder` (`test_id`, `tooltip`, `focusable`, `accessibility_label`, `accessibility_description`,
`accessibility_value`, `accessibility_actions`, `accessibility_active_descendant`, `accessibility_controls`,
`on_accessibility_action`, `on_layout`, `on_mouse_*`, `on_context_menu`, `on_file_*`; the listeners kept as the
instance's `given_handlers` and run by the view that gave them). Rust takes the part of `ComponentHostProps` that says
how an app uses a control (its id, tooltip, focus stop, name, description, value, actions and related elements); for
the rest (hint, role, state, described-by, live region, level, hidden) a component declares a prop where it fits
(`Button`'s `accessibility_hint`). The attributes go on the root's node over the root's
own, as the insets do: along a chain of components whose views' roots are components the outer wins,
and accessibility actions add up. JS's on the top host are the outermost: the core keeps them on the instance rather
than sending them to the node, so the root's own do not cover them, and one cleared (or a `None` or empty target list given in Rust) lets
the root's own back. The role and state stay the root's: they say what the component is. Where the root takes a
slot's props, every change goes through the same merge as its first render (`core/slots.rs`). A tooltip given so is
an element of the giving view, made out of the tree, which the root's node shows as it shows JS's `tooltip`. The host's node listens to the
union of its root's events, JS's and those given (`Core::host_listen`); an event on it reaches the root's listeners,
then the given ones, then JS's (`dispatch_event`: a host JS listens on is never reported handled), except a context
menu, which has one listener: a root that handles it keeps it. Wheels, pinches, presses, touches, gestures and focus
stay a component's own: on its host they would take the wheel from its scroll views, or mean what its own events
mean.

`Button`, `Link`, `Switch`, `Checkbox` and `MenuButton` take `accessibilityHint` beside their label. Their
`accessibility_hint: Prop<Option<SharedString>>` binds the hint to the press target with `optional_hint`, so changes
and clearing reach the platform as a view's hint does. `MenuButton` also forwards it to its native button on iOS
and Android, where that button is the accessible press target.

A root that is a component (a view that is `press()`) is made on the same host, as a TSX function component returning
another is that one: the nested instance's host is an alias of the host's node (`Core::alias`: another id naming the
same node, no node of its own; what the core sends names the node by its own id, `native_id`), and its view makes
the node (`expand_rooted`; `Instance::rooted` / `above` link the two, as deep as roots are components). The node gets
the innermost view's root, then the styles each component above gives the one below (the outer last, then the app's
`class` on the top host and its `style`); it listens to that root's events and to JS's on the host; the host's
native events, touches and responder go to the innermost component (`base_of`), whose events reach the view above as
a nested component's do. The props, listener, ref and content the outer view gives it are a nested component's;
the JS children it passes on are placed by the inner view. Releasing the host releases them all, the aliases only
forgotten.

A view JS made (`<Chip>` in TSX) is made when its host is first in the root's tree, so it is under the view that
placed it: it adopts the owner of the nearest component above it (where that one places its JS children, else its
own owner), and `use_context` and failures reach that far (`owner_above`, `adopt`). Until then it waits
(`components.waiting`). Its view also goes with the view of the nearest component above that provides it something
(`Above::keeper`), whatever order JS releases their nodes in, so it never runs on once the context it read is gone. When
JS keeps the component and places it again, its view is made again there on the same node: it has its props and reads
the context of its new place, and state of its own starts over. A component that provides nothing (a `TitleBar`) does
not end what JS placed in it: with `{frame(height(), content)}`, a new `TitleBar` around the same content, the views in
the content go on with their state (an open popup), unless they see another context in the new place
(`note_displaced_views`); then they are made again too. A component a Rust view passes as a nested component's
content, its children (`tabs().child(tab())`) or a slot's fill (`submenu().trigger(label())`), directly or inside plain views of that content
(`tabs().child(view().child(tab()))`), joins that host as JS children and JS slot content do (`Instance::joined`)
and waits the same way, so it reads the context of the view that places it, not only its maker's. Only the context
moves: its lifetime stays the run that made it, and its view goes with that run. A Rust component element also
keeps where it was built (`ComponentEl::caller`): its view reads the placement's context first and the building
code's for the types the placement does not provide, so content a view hands to a component above it (a page pushed
on a stack, a dialog's content shown by its presenter) still sees its builder's context, made by type or by name alike.

JS allocates even node ids (from 2), the core odd ones (from 3), so both id spaces stay dense and never collide. JS
never sees the made nodes; their events are the component's (below).

## Views and bindings

`core/views.rs`. The view is expanded once, under the component's owner. An element's bound parts (its text, its
bound props, the bound parts of its style, a list's bound layout) are taken off it first: the static parts are
applied as they are, and each bound part becomes a render effect of the graph whose runs queue a `Patch` with the new
value (`Text`, `Attrs`, `Style`, `Layout`, `Nested`, a list's `Rows`). The core keeps what it applied last per node
(`BoundNode`) and applies a patch against it with the field diffs of host props and styles, so a change sends only
what changed.

- **Patches are taken at the start of each commit round**, with the events views emitted, until none are left:
  writes in one event, task or JS turn coalesce into one run of each binding (the graph's batch), and their changes
  go out in one `MountBatch`.
- **Regions** are effects too (`Patch::Region`): the core reconciles that region's nodes alone, in place among its
  parent's other children before the region's anchor (the next static node, or the next region's first node);
  keyed elements (an `Each`'s rows) match by key and stay. Each element of a region is made under an owner of its
  own (the run of a `dynamic`, `when` or `catch_error`, the row of an `each`), disposed with what it made when the
  element leaves: a region that runs again disposes its last run's; a region in a nested component's content joins
  that component's children in place (`join_nested_at`). A run's elements take over the nodes of the same kind the
  last run applied, which keeps their state; across a `when`'s flip (and a `catch_error` going between its view and
  its fallback), views with a shared element key, in either branch, are the exception: they take part in no matching
  (the old one leaves, the new one is made anew), so the two are the ends of a shared element's move, as JS makes each
  branch anew. A `dynamic`'s runs, and a `when` or `catch_error` run on the branch it shows, match them all in place
  by kind, with a shared element key or not.
- **Failures**: Rust code of the view (its body, a binding, a listener, an effect, a task) runs shielded. A panic
  disposes the owner it happened under and goes to the nearest `catch_error` above it (`boundary_of`), else it is
  logged (`js` target). A panic never unwinds through the graph.
- An unknown component name logs a denial and shows nothing.
- Cost: a binding that runs again and changes one text costs ~0.3µs in the graph; the commit around it what the
  tree's layout costs (`bench_view_tick`, `docs/dev/performance.md`).

## Children, slots and rows

- A value prop named `children`, such as `children: Prop<SharedString>`, receives the JSX child as a typed value.
  The compiler supplies it as `props.children`, and the JS face reads it in the ordinary prop effect, including
  when a signal read by its getter changes. The generated TypeScript declaration for `Prop<SharedString>` is
  `children: string`. Read `props.children.get()` in a Rust binding or computation to track the value.
- For a `Children` slot, JS inserts a component's children into the host; the core places them where the view's `Children` is, before the
  node that follows it (or keeps them out of the tree while the view has none: a `Children` in a region that is not
  shown). The core sets the `Prop<Children>` when JS adds the first child or removes the last, so
  `props.children.get().is_empty()` in a binding follows it. With `children_each`, the children are an `Each` keyed by the child's node over a signal of the host's JS
  children: one wrapper per child, so a child added or removed leaves the others' wrappers in place, and a child JS
  moves among them (a keyed `<Each>`'s row) keeps its wrapper, which the region moves. The JS face inserts a component's
  children through a memo of their getter, so their expression runs again only when what it reads itself changes: an
  `<Each>` among them is made once and keeps its rows, as a host element's does.
- A view passes its children on by placing its `Children` among a nested component's (`<Inset>{children}</Inset>`):
  they become that component's children (`Placement::Nested`), in that place among the content the view gives it,
  so its view places them, as deep as they are passed on; JS's insertions and removals follow them there, and content
  of the view above that is released leaves the children of every level it was passed on to. When the nested
  component goes, they leave its view and stay (JS's, or the content of the view above).
- Named slots: the JS face creates one holder view per slot **the app passes** (`componentSlot`), filled with that
  prop's JSX. `Prop<Option<Slot>>` is `Some` while the holder has children (the core sets it when it fills or
  empties); `place(..)` is a region of it, and the slot's element is the holder: the core places it but never
  releases it (it is JS's). Its bound parts are bindings (`Patch`es), as on the view's own nodes. The element's styles
  (and what shapes the holder's box) apply to the holder. A holder the place does not style (its layout style a
  view's that nothing styles, `place(|s| s)` or listeners and props only) holding one node is laid out through, as a
  Rust fill placed as it is: that node is an item of the holder's parent in its place (`layout_tree.rs`, "holders
  laid out through", `LayoutTree::set_holder`), so the app's `flex: 1`, `alignSelf`, `margin-left: auto` or a
  percentage on its element act in the component's layout as on the component's own child; the holder takes the
  node's box and the node sits at its origin, so the native views keep their tree. A holder the place styles, or
  holding several nodes, is a box of its own (a column, as any view). A render's holder (`componentRender`) follows
  the same rule in its placeholder. Everything else the element gives (accessibility, `disabled`,
  `focusable` and other host props, listeners, touch responder, element ref: `core/slots.rs` `split`) goes to the
  slot's target: the app's element when the holder holds exactly one (not raw text or a list), else the holder. So the
  app's `active:` / `focus:` / `disabled:` classes and state styles on its own element follow the presses, focus and
  `disabled` the component gives it, and a ref measures the app's element (a popup anchored to what it draws goes by
  its own box, as a Rust fill's: below). The target follows
  the holder's content (JS inserting or removing in it, `Core::retarget_slot`). On the app's element the two sides
  combine (`slots::merged`): the component's values win, the app's fill in what it leaves unset (field by field in
  `accessibilityState`); `disabled`, the state flags and projected states hold when either sets them; both sides'
  listeners run, the component's first. The app's element may be a component's host (a `Button` as a popover's
  trigger): its own side is its view's root, the slot's component hears its events first, then its own (touch handlers run from the inner component outward, and both participate in responder negotiation); left on the
  holder, the slot's presses would never come: the root is the innermost press target. JS's ops on it go through the core (`Core::js_slot_op`), which keeps JS's
  own values and sends the combination, and puts them back when the component's part leaves the element (another
  element joins the holder, the element leaves it, the slot or the component goes). JS's values from before are read
  from the node (accessibility, `disabled`, `pointerEvents`, `focusable`, projected states); another host prop the
  component sets too returns to its default when it drops it, unless JS set it since. A slot a Rust view fills keeps
  a node of the nested view's own around its content when the place gives it anything (below).
- A slot a Rust view fills (`.fill(name, el)`) has no holder: its content is
  nodes of that view (an element, or a region whose nodes come and go), which the nested component keeps as the
  slot's `Fill` and its view places where it places the slot, as JS children are placed (`Placement`). A place that
  only places it (`place(|s| s)`) puts the nodes there as they are (`ElKind::Filled`); a place that styles it
  (`place(|h| h.px_4())`) or gives it props or listeners makes a node of the nested view's own with them around them,
  which lays one node out through while the place styles none of its layout, as JS's holders. That node is a holder
  as JS's are (`Core::reconcile_wrapper`, `Components::fill_holders`): its styles stay on it, the rest goes to the
  fill's one element (the same rule: not raw text, a list or another holder), combined with what
  the placing view gives that element as JS's side is (`Core::apply_target_attrs`, `Core::target_events`), and follows
  the fill's nodes as they are placed and released. So a component's `on_focus` / `on_blur` on its trigger hear the
  focus of a Rust app's element, which only the focused element gets, as they do a TSX app's. An overlay placed against
  what the element taking a slot's props draws (`anchor_content`, a popup's) goes by the slot's holder
  (`Core::content_anchor`), this node or JS's holder alike: the element's own box, as large as the component's layout
  stretches it or its minimum size makes it, whether a TSX or a Rust app passed it, not the box around its children.
  Any other anchor's children only stand for it along an axis its style leaves `auto` (a wrapper its parent stretches);
  along one it sizes (a trigger 28 points tall, its label centered), its own box is what shows
  (`Core::content_bounds`). The slot's prop is
  `Some` while the fill has nodes. The fill is the placing view's content: reconciled whenever that view reconciles
  the nested element (a new element replaces the old in its place), released with it, and taken out of a place that
  goes before that place's node is deleted. A view passes a slot it is given on to a nested component's slot by
  filling that one with the place (`.fill("corner", props.corner.place(|c| c))`): the deeper fill's part is what
  fills the passing view's slot (`FillPart::Filled`, also inside the place's region), resolved through it as deep as
  it goes, and a change to the outer fill reaches the deeper slot (`Fill::forwarded`).
- Rows: the JS face makes a `List` of the app's data and row renderer and hands it to the host as the slot of the
  `Items` prop. The view places it like a slot and sends its layout (`ListConfig`: estimated size, columns,
  direction, padding, gaps; its bound parts as `Patch::Layout`). Each item cell of that list gets the component's row
  wrapper (`Inner::Row`): made once per cell under an owner of its own, with a `Position` whose index the core sets
  when the list rebinds the cell to another row (`cellIndex`) and whose count when the number of rows changes, so
  only the wrapper's bindings that read them run. The row the app rendered goes into the wrapper. Binding,
  recycling, measuring and positioning stay the list's.
- The component's own rows (`list(count, |at| row)`, layout from `ListLayout`, `.keys(ids)` to match rows by key):
  the core creates the list and binds its cells itself, within the commit that needs them (`Core::commit` binds and
  lays out again; JS is not involved). Each cell's content (`Inner::VirtualRow`) is made once, under an owner of its
  own made under the owner `list` was called in (the view's, or a `when` / `dynamic` / `each` run's), so the
  rows see that run's context and are disposed with it (also when the list is passed as another component's `Items`; a list a later run keeps moves to that run, and the earlier run's end leaves it alone); it shows the row its `Position` says: a memo of the list's count and keys moves the cells' index signals
  (`move_rows`), and a cell's `Position` brings that memo up to date before its index or count is read, so whichever
  of them runs first, a binding never reads the new rows at a cell's old index: a change runs only the bindings of the
  rows that changed and never shows a row with another row's data, not even for a moment in a memo. With keys, a row that stays keeps its cell and size wherever it
  moves, and rows removed or inserted before others leave the others alone. A cell past the end (the list shrank) disposes its content until the list binds it again.
  The header, footer and empty view are part of the view (their `CellSlot`s), outside the recycling; a separator
  goes into each row's cell, after the row (before it, inverted), while the row is not the last.
- Another component's rows (`ComponentElement::items(list(..))`): the list is content of the nested
  component, as `.child` is: nodes of this view (its rows, header and handlers are this component's), the slot of
  the nested component's `Items` prop, which places and lays it out as it places JS's list (its layout and styles,
  so the list's own are left out). Each cell is then the placing component's row wrapper (`Inner::Row`) around a
  node showing the row (`Inner::VirtualRow`), so each part's handlers run with its own component.
- Lazy children (`#[prop(lazy)] children: Children`, a sheet's: fresh content on each opening): the JS face makes the app's children only while the
  view places them, in a memo that reads the children's getter tracked (`lazy_children`; `lazyChildren` on the web), so an open
  component's lone child expression (`{items().map(..)}`) is read again as what it reads changes; the core tells it in its events (`JsEvent::Children`, `true` /
  `false`) when the view starts or stops placing them (`ComponentSpec::lazy_children`), so they are made again on each
  opening and released after. On its way out (its `open` prop is false; without one, its last `openChange` said so) they
  are not read again but stay as they are, since what closes a component often clears what its child reads
  (`<Sheet open={user() !== null}>{card(user()!)}</Sheet>`); they are read again if it opens again before it is gone and
  something they read changed. Until they are made, `Children::is_empty()` is true. The content a Rust view passes
  such a component (`drawer().child(..)`) is lazy the same way: the core keeps it in a region of a signal it
  sets when the nested component starts or stops placing its children (slots and rows stay), instead of telling JS.
- Content that comes and goes with a reveal (`Collapsible`'s `reveal`, `gpui-base`'s `MotionReveal`): the view puts
  it in a clip view (`overflow_hidden`) whose height is zero while closed and the content's own while open, and calls
  `ElementRef::animate_layout` on the clip with a critically damped spring (or the app's `revealSpring`, read as
  `open` changes) in the effect that follows `open`, so the
  commit that changes the height animates every frame it moves on the platform's animator (the clip's, the views
  after it) and no other (a list updating in the same commit elsewhere changes at once), with no JS per frame. The content's region follows a signal that turns on with `open` and off after the motion's duration (the
  spring's `settle_ms`; `set_timeout`, voided by a newer change: layout animations report no end), so it stays in the tree, clipped, while
  the clip closes. Reduced motion skips both. Heights are not animated values, so this is how a component sizes
  something with motion. `collapsible::follow_open` is that signal and effect; `AccordionPanel` shares it, its own
  view the clip (zero high while closed, `invisible()` once the reveal has closed it, so content it keeps mounted takes
  no keyboard focus), and without `reveal` it is `hidden()` while closed.
- Parts that find their whole through context (`Accordion`): the root provides what its items need (the app's
  `value`, `multiple`, `disabled` and its `emit`), each item provides its own (whether it is open, disabled, and the
  toggle that computes the root's next value), and the trigger and panel of the item read that: the app arranges the
  parts freely in JSX, and only the root reports.

## Events

- Handlers sit on the elements; the native event of a made node, or of the host, goes to the component first
  (`Core::component_event`, called by the engine before JS). Events of made nodes never reach JS. An element given
  several listeners of one event (`.on_press(a).on_press(b)`, on a host or on a nested component) calls them
  all, in that order (touch listeners too); a listener that releases its component ends the rest. The instance keeps
  its handlers by node (`Handlers`): a view can have thousands of nodes with handlers (a rich editor's blocks), and
  an event, a node made again and a check for a layout listener look at that node's only. A dispatch walks the node's
  handlers in place (`Core::next_handler`, by index: no list per event), which stay as they are while
  it does: regions change them when they are reconciled. A node a region makes again (kept, the same id) drops the
  handlers, responders and `on_event` listeners its last run gave it, so it hears the new run's only. A listener runs
  in the graph like any other Rust code of the view: the signals it writes run their bindings once it returns.
- A slot's node (JS's holder or the app's element in it, the app's list of an `Items` prop, or another
  component's content) gets the handlers of the component it is a slot of, then its maker's: JS's (the app's
  `onPress` on its trigger, `onLoadMore` on a component with rows) or the view's that passed it.
- A component's own list reports its viewable rows to it in the core, waiting for `minimum_view_time` when set
  (a task of the list's owner).
- `cx.emit(event)` is routed after the code that emitted it: to JS as the event itself (`JsEvent::Component`, its
  data converted by the `Event` derive's `data_js` when JS hears it; the JS face calls the app's
  `on<Name>(data)`), or, for a nested component, to the
  `on_event` listener of the view that made it, typed, whose own emits are routed in turn until none are left.
- `after_answer(f)` (`element/ambient.rs`) runs `f` once the app has handled every event emitted so far and the
  props it set in answer have reached the components: what a view shows of its own until the app's value comes back
  (a slider's drag value) is let go of there, with no frame of the app's earlier value between. A timer or
  `next_frame` may fire before that: a component's event to JS is only queued (`Core::events`); the engine's next
  commit round hands it to JS, applies the ops its handler queued and only then commits, which sets the new props.
  The executor keeps the closures in two queues: `Core::take_events` (the engine handing the events out) makes the
  waiting ones due, and the next `Core::commit` runs the due ones first, before its views render, each under the owner
  current when it was registered (dropped unrun once that owner is disposed), so what they change shows in that
  commit with the app's props. A closure that must run even when the answer takes away what the event came from (a
  popup's content, which Escape inside it closes) is registered under the component's own owner (`Owner::run`), as
  the popups' open state does. The engine's commit loop goes on for another round while some are due
  (`Core::has_due_answers`), so they go out in the batch of the events they waited for. With a Rust owner, whose
  listener ran when the event was emitted, `f` runs in the commit after the one that rendered what the listener
  changed. The web's browser engine delivers the events the same way (its JS runs in the engine's call, its ops are
  taken after it), so it needs nothing of its own. Unused, it costs nothing: the queues stay unallocated and nothing
  is due, so the engine commits no extra round (`events_nothing_waits_for_cost_no_round`).
- The back button: `on_back_press` listeners of views run newest first, after modals' and before stacks', then JS's
  (`element/back.rs`).
- Keys while the control has the keyboard focus: a signal of the focus (`on_focus` / `on_blur`), and
  `keys::bind_while(focused, keys, handler)`, which binds them in an effect that returns early while it is false,
  so the bindings of the global keymap come and go with the focus (`DataTable` does the same by hand).
- Roving focus (`roving.rs`, WAI-ARIA's tab list, radio group and toolbar): `Tabs`, `RadioGroup`, `ToggleGroup` and
  `Toolbar` provide a `Roving` through context, and each `Tab` / `Radio` under one, and each `Toggle`, `Button` and
  `Link` under a toolbar or a toggle group (a `Bar`), registers its ref, its current state (`selected`, `checked`,
  `pressed`; none for a toolbar's items), its `disabled` (its own or its bar's) and what moving to it does (a press,
  `Change(true)`, nothing for a toolbar's items: the toolbar pattern only moves the focus); an item outside a group
  stays a stop of its own. A `Menu`'s or `Popover`'s trigger in a bar is one of its items too (`bar_trigger`): the
  popup reads the bar where it is made and registers its trigger slot's element under the ref it anchors to, so the
  view the app puts there takes the stop's `focusable`, the focus listeners and the bar's `disabled`; the popup leaves
  the bar for what it makes (`popup_bar`), so a `Button` the app puts there is that one item, not one of its own. A `ToggleGroup` or `ToolbarGroup` inside a toolbar provides the toolbar's `Roving` again
  (with its own `disabled` added), so its items are the toolbar's and the toolbar stays one stop. A popup's content
  (`Popover`, `HoverCard`, `Sheet`, `Menu`, the dropdown of `popup.rs`) leaves the bar (`leave_bar`): its controls are stops of
  their own though its trigger is a toolbar's item.
  Only the stop is `focusable`: the item the focus is on, else the item it last left (a toolbar) or the current one
  (the others), else the first enabled, so Tab passes the group in one step. Each item's `focusable` reads a flag of
  its own, which one effect of the group sets when the stop changes, so a move runs the bindings of the item left and
  the item reached only, however many items there are. While an item has the focus the group binds its arrows (both
  pairs, and Home / End for tabs and toggle groups; the axis's pair and Home / End for a toolbar, leaving the other
  pair to its items); a key sets the target as the focused item first, which makes it the stop (its `focusable` mounts
  before the `focus()` command of the same batch, as a ref's `focus()` only moves to stops), focuses it and activates
  it. Items are in the tree's order, not the order they registered: the core makes components in an order of its own
  (an item inside a `ToolbarGroup`, or a popover's trigger, renders after the toolbar's later children), so the group
  watches its items' order (`watch_placement`) and invalidates the watch as an item comes; the core sorts their refs by
  their place in the tree at the end of that round, and of any round that moved a node among them (an app's keyed
  reorder of the items; a move outside the subtree they share costs the group nothing), and the group's flags change
  in the same batch. An item that left the tree while others of its group stayed is neither a stop nor current until it is
  back (a component JS removed lives on while JS keeps its `ref`); meanwhile the group is put in order again after each
  round that puts a node in or takes one out, wherever.
  An app that closes the focused item while it keeps the item's `ref`, and calls `focus()` on the next in the same turn,
  sends that focus a round before the group makes the next item the stop, and AppKit refuses a focus to a view that is
  not focusable yet. So once the commit's rounds are done the core repeats the last props a later round gave a focused
  view right before its focus (`Core::ready_focused`, `core/focus.rs`; any view, not only a group's items): the commands
  keep their order, and the later props stay where they are too. It covers what the view's own props change, not an
  `onPress` added in a later round or a disabled ancestor enabled there.
  `Roving::current` is the current item's ref, tracked: `Tabs` points its indicator at it.
- A part that follows another element (`Tabs`' indicator): a view with `View::follow(move || list.current())`, absolute
  in the list and first among its children (drawn behind the tabs), `pointer-events: none`. The core spans the
  target's frame along the list's main axis after each layout (`core/follow.rs`: the frames from the target up to the
  follower's parent summed, through list cells, and scroll views and lists where they last reported being scrolled,
  cut to their viewports; the follower's margins on that axis taken off; across it the follower's own layout), so a
  selection change is one frame item and its layout animation (`View::follow_transition`), and a resize moves it in
  the batch that moves the tabs. The ref is looked up as the core places it, so the target may render after the
  follower. `Tabs` hides it while no tab is selected (`Roving::current` is `None`) and keeps it on the first of
  several selected; it is `accessibility_elements_hidden` and takes no focus, so screen readers and the roving keys
  see the tabs alone. `ToggleGroup`'s segmented highlight, a pagination's marker or a listbox's highlight are the same view.
  A highlight that slides over a virtual list's rows follows the row's element from outside the list (it follows the
  list's scrolling a frame or so behind) or, over a plain scroll view's rows, from inside its content (moved natively).

## The JS face and the declarations

`nsh-js` `components.rs` makes each component's and module's JS from its spec (`ComponentSpec`, `ModuleSpec`) when a
bundle first imports the module, and `classes.rs` each class's from its `ClassDef`. `nsh_core::element::declarations(registry,
omit)` writes their declarations (into the registry's module file, `nsh/base.d.ts`, `app/native.d.ts`; `nsh-js` `declarations.rs` adds
the re-exports and native values it makes): the named types the props, events, methods and functions use (`export
type Foreground = ...` for a `PropEnum`, `export interface AlertDialogAction` for a `JsObject`, each once, with its doc
comment; `JsValue::ts_type(&mut TsTypes)` declares them), the props interfaces, the components, the module objects
(each of type `<Name>Module`; a synchronous function returns its type, an op's or task's a `Promise`) and the
classes (`export declare class`). The JS face runs for every instance, so it is kept minimal: **one render effect reading every prop
directly** and sending the ones that changed (a second one only for a `tooltip`, where one is given: reading it builds
the element, `docs/dev/elements.md`), no `split` / `merge` / `spread` (their proxies made the first version, in
the former JS runtime, cost more JS than the TSX component it replaced), no node for an absent slot, no event listener
when no handler is passed. Benchmarks against the same button in TSX: `docs/dev/performance.md` (`examples/bench`,
`component_bench`).

## Touches and the responder

The platform reports touches on the root, each finger with the listening nodes around it (`docs/dev/elements.md`).
The core takes the components' nodes on that path (`core/touch.rs`): their `on_touch` handlers hear the touches from
the finger outwards, then the responder is negotiated among their `claim_touches` as `nsh-js` does among JS's
handlers (captures from the outermost in, then from the finger outwards; with a responder, only the nodes around it;
`keep_touches` refuses to hand over), and the responder's listeners get the events with the gesture. Claims without
`ask` are decided from the element, running no component code. The event goes on to JS for its own nodes; each side
negotiates its own responder, and the core sends both sides' `SetJsResponder` / `ClearJsResponder` (the one that
blocked last wins while both do, and the other's block comes back when it lets go).

## Native components of the embedder

`nsh`'s `nativeComponent` is the other kind: a platform view the embedding app registered (Swift / Java
`NshComponent`, `docs/dev/embedding.md`). Those are views of their own on the main thread; Rust components are
compositions of primitives in the core.

## Popups

`nsh/base`'s popups (`crates/nsh-base`: `popup.rs`, `popover.rs`, `hover_card.rs`, `menu.rs`, `tooltip.rs`, `sheet.rs`,
`Select`'s list, `listbox.rs`, and `DatePicker`'s calendar, `date_picker.rs`) are made of the core's overlays (`elements.md` "Overlays"), which place them and
report presses outside, Escape and back; the components decide to close. They draw nothing: the app styles each
part (`popupClass` / `popupStyle`, `backdropClass` / `backdropStyle`) and its content. `Popover`, `HoverCard` and a
desktop `Menu` are placed against what their trigger draws (`anchor_content`), which for the app's trigger element is
its own box, whether a TSX or a Rust app passed it (`Core::content_anchor`): a trigger the popup's column stretches, or
one taller than its label by its minimum height, has its popup lined up with its edges, not its label's.

Their callbacks are one set, as `Dialog`'s (`popup.rs`: `OpenState`, `lifecycle`):

- **`open` / `defaultOpen`**: the open state is controlled when the app sets `open` (`Prop<Option<bool>>`), the
  popup's own (`OpenState`'s signal, from `defaultOpen`) otherwise. A user's request changes the own state at once
  when there is one; a controlled popup waits for the app to change `open`.
- **`onOpenChange({ open, reason })`**: every request to open or close (`OpenState::request`; not a request for what it
  already is), whether controlled or not, with why: `OpenChangeReason`: `"triggerPress"`, `"pressOutside"`,
  `"backdropPress"`, `"cancel"` (Escape or back), `"select"` (a menu's item), `"hover"`, `"focus"` (the keyboard
  focus moved to another item of a submenu's menu, or on from an open select or combobox), `"longPress"`, `"contextMenu"`, `"swipe"`. The app changing `open` itself is not reported here.
- **`onOpen` / `onClose`**: after it is all there and after it is all gone (a sheet, or a menu as a sheet, once its
  motion is over; a popup as it is made, and once its exit ran: at once without an ending look), whoever opened or
  closed it, the app's `open` included (`lifecycle`, an effect on what is shown). `onOpen` comes in the commit after
  the one that made the content, so the app's refs inside it name their views and `focus()` there moves the
  keyboard focus in; a popup gone before then reports neither. `Tooltip` has these two and
  `onOpenChange`; `HoverCard` these three and `onPosition`.
- **`onPosition({ placement, bounds, available })`** (`Popover`, `HoverCard`, and `Menu` / `ContextMenu` / `Select` / `Combobox` as popups): the
  popup's overlay was placed (the core's `onPosition`, `elements.md` "Overlays"): the side it went on (the other side
  of `placement` when only that one had room), its frame in the root view, the room on that side, so an app points
  an arrow or an entrance at its trigger.
- **`onCancel`**: each attempt of the user to close it without choosing: Escape or back, a press outside, a press on
  the backdrop. It is emitted before `onOpenChange`, whether or not a `closeOn<Trigger>` flag (`closeOnEscape`,
  `closeOnPressOutside`, `closeOnBackdropPress`, read natively when the user acts) let it close, so an app with a flag
  set to `false` can ask first and close itself. A menu's chosen item is no cancel (`"select"`); Escape in a
  sheet's submenu goes back a level and is none either.

**Checkable menu items.** A `MenuItem` with `checked` (`Prop<Option<bool>>`, `None` a plain item) is a
`menuitemcheckbox`, or a `menuitemradio` by its `role`, with `accessibilityState.checked`, as `gpui-component`'s
`PopupMenuItem::checked`; the value is the app's and `onSelect` is the press, which closes the menu unless
`closeOnSelect` is false. The item's `checked:` styles (`checkedStyle`) follow that state, and so does its
indicator, as `Checkbox`'s: a view of its own around the slot, placed before the content and styled by
`indicatorClass` / `indicatorStyle`, takes the item's checked and disabled states as a part of it (`Interactive::project_checked`,
`project_disabled`), so it is no checkable element of its own. Projected states style that node only: the app's mark
inside (`indicator`) follows them through `group-checked:` with `group` on the part, or is shown and hidden by the
part's own `checked:` styles. A new value rebinds that item's state and its indicator's projection alone, so only the
item and its indicator are sent (`crates/nsh-base/tests/base/menu.rs`).

**A menu held to its room.** Each level's items are in a scroll view inside its popup (or sheet), which is held to
the room its overlay is told on its side, as the dropdown's list is, so the core picks the side at the popup's
natural size and the items scroll past the room (`gpui-component`'s `PopupMenu` scrolls the same way past its
`max_h`; NSH needs no `scrollable` switch, `api-naming.md`). The app draws the surface on the popup's own box
(`popupClass` / `popupStyle`), around the scroll view, so its edges and shadow stay put. The app's `header` is the
first level's popup's (or the sheet's, after its grabber) child before that scroll view, so it stays put too, and
under a sheet's submenu, whose items replace the ones in the same scroll view. In a popup it is held to the popup's
inside width, told by a view of no height across it, and a margin as wide takes that back, so a long header wraps
and the items alone give the popup its width (as the dropdown's list holds its `empty` and footer). That view also
keeps a popup with a header at least 128 points wide (`HEADER_FLOOR`): a menu has no trigger's width as its least,
as a dropdown's list has, and a short title would wrap over narrow items. The keys measure where the
items are: the item they move to is scrolled into view, and Page Up / Page Down go a viewport at a time
(`crates/nsh-base/tests/base/menu.rs`).

The internal scroll views and `MenuList` disable edge bounce and scroll bars; content that fits stays still,
while overflowing items remain scrollable by pointer and keyboard.

**Menu lists.** `MenuList` (Rust, `menu.rs`) puts a level's items in a virtualized list of the menu's own. The menu
counts it as one place per row among the level's items, made or not, so its keys walk the rows by index: a row not
made yet is scrolled to and focused once the list has made it, and a disabled row is passed over as an item is. A
`list` of the app's own in a menu is no such list: its rows are made under the app's view, out of the menu's
reach (`crates/nsh-base/tests/base/menu_list.rs`).

**Platform material.** `popupMacos` / `popupWindows` (`Popover`, `HoverCard`, `Menu`, `ContextMenu`, `Select`,
`Combobox`, `DatePicker`) are a view's `macos={{…}}` / `windows={{…}}` for the popup view the base builds
(`MacOsViewProps` / `WindowsViewProps`, typed `MacOSProps` / `WindowsProps`; `backdrop` is the one key those take
today). `popup.rs`' `PopupPlatform` binds them on the popup part (`PopupPresence::part`, so a menu's `Submenu`s take its
menu's) and on a dropdown's or menu's sheet panel; a `popupStyle` cannot carry them, as backdrops are view props kept
out of `Style`. They have no starting or ending versions: a material is not something a transition animates. A popup
shown beyond its window is a window of its own (#5559), so `behindWindow` on macOS and the Windows 11 blur show what is
behind it, under a translucent popup background (#6124).

**Presence.** A popup's entrance and exit are the app's transitions between its look and its states' looks, as a
toast's `transitionStatus` and Base UI's `data-starting-style` / `data-ending-style` (gpui-kit's popups have no exit):
`Popover`'s, `HoverCard`'s, `Menu`'s and `ContextMenu`'s `popupStartingClass` / `popupStartingStyle` and `popupEndingClass` /
`popupEndingStyle` (a desktop menu's `Submenu`s take its menu's; `Select`'s, `Combobox`'s and `DatePicker`'s desktop
popups the same, through `popup::dropdown`), `Tooltip`'s `startingClass` / `startingStyle` and
`endingClass` / `endingStyle` (its own `class` / `style` are the bubble's). `popup.rs`' `PopupPresence` follows the
open state: opened, the popup is made with its starting look, which it keeps until the next display frame (or 50 ms
where none comes, as `Toast`'s), so `transition-*` classes run from it; closed, it stays mounted with its ending look
and `pointer-events-none`, while the touch screens' backdrop goes and presses outside, secondary clicks, Escape
and back go to what is under it (the overlay below, the page, the app's keys: `PopupPresence::part` marks its overlay
`closing`), for as long as its transitions then run: the platforms run transitions without reporting their end, so it asks the
core (`ElementRef::transition_time`, an `Action::TransitionTime` the commit answers from the node's resolved
`transition`, the app's `class`, `style` and theme included: the longest duration plus delay, two seconds at most),
waits that long, then unmounts, and `onClose` follows. A generation counter keeps a stale frame or exit from acting on
a newer change: opened again on its way out, the popup goes back to its look (its transitions run back) and was
never gone, so neither `onClose` nor `onOpen` fires. A spring timing (`ease-spring-[k,c]`) runs its entrance and
exit on a spring, whose settling time `transition_time` reports. On its way out it takes no keys either: the keyboard focus inside
goes back to the trigger as it closes, not once it is gone (`PopupPresence::focus_back_on_close`, `Popover`'s and a
desktop menu's; a dropdown's `Presence::back`, a combobox's to its input), unless the choice that closed it moved the
focus out of the popup in the same turn (`ElementRef::focus_back` yields to a `focus()` outside the popup, or to an
input made there with `autoFocus`, in its commit, so an item or an `onChange` that focuses the next field keeps it there), and a menu's items neither move the focus nor choose while their level is closed, so a key pressed
during the exit is the trigger's (Return opens it again, taking it back). Without a look for a state, or while the user asks for less
motion, it skips that state: a popup with no ending look is gone in the turn that closed it, and nothing more is sent
for one with no looks. The state's classes are important (`!`) over the part's `class` and `style`, as a toast's; its
style comes after the part's (`Style::then`), applied with `Element::state_inline_style`, which follows the typed
styles a Rust app's state style has even when the part's has none. Closing a desktop menu closes its submenus, and
closing a submenu its own, each with its exit. A sheet (`Sheet`, menus on touch screens, the dropdowns' sheets) keeps
`SheetMotion`; a dropdown's sheet on its way out takes no attempt to close it either (its backdrop pressed again sends no
second `onCancel`), and a menu's or a dropdown's sheet and a compact dock's drawer are `closing` too, so Escape and back
go to what is under them. A searchable list (`Select`'s, `Combobox`'s) keeps its query and rows until its popup
or sheet is gone, and each opening starts from the default query again. A panel that reaches the bottom of the screen
(those sheets, `Sheet`'s side drawers, `DockArea`'s compact panels) ends above the software keyboard
(`popup::keyboard_lift`: the keyboard's height past the bottom safe area, which the app's panel pads as without a
keyboard), a reactive style the core animates with the keyboard.

How a popup presents itself follows the device by default (`is_desktop()`, and for a menu a tablet's horizontal size class), by what the popup
is for, never by replacing one popup with another everywhere. A `Menu`, `ContextMenu`, `Select`, `Combobox` or `DatePicker` takes the app's
`presentation` over that (`MenuPresentation`: `"auto"`, the table below; `"popover"` and `"sheet"`, one of its two columns on any device), as a
host's conventions may want either on the same device. A change makes a menu again the other way, an open one staying open (`menu.rs`'s
`presented`); a dropdown takes it at its next opening (`popup::dropdown` makes it again only while it is closed and gone, so its `onOpen` and
`onClose` come once each). In a sheet a dropdown acts as on a touch screen (`DatePicker`'s tap on a day closes it) whatever the device; on the desktops
its sheet gives the keyboard focus back to the trigger as it closes, as its popup does. On a touch screen a `Popover` and every
sheet above do so only when a hardware keyboard gave the last input (`popup::gives_focus_back`): the next key goes on from the
trigger, and a finger's press asks for no focus there:

| | Desktops (and desktop browsers) | Phones and tablets |
|---|---|---|
| `Popover` | anchored to its trigger; a press outside closes it and goes on to what is under the pointer | anchored to its trigger (what it shows belongs next to it); a press outside only closes it (a transparent backdrop overlay takes it) |
| `Menu` | a popup at its trigger (`placement`, `align`, `offset`, `margin`), never taller than the room on its side (`onPosition`'s `available`), its items scrolling inside it; `Submenu`s cascade beside their item, on hover or press, or Right / Return on it (Left / Escape go back to it), each held to its own room, and close once the menu scrolls their item out of view; opened by a press (or the secondary button, a `ContextMenu`) with no item focused, Down / Home focus its first enabled item and Up / End its last; the keys bring the item they reach into view and page by the viewport; letters and digits move by `Select`'s typeahead among the items of the level the focus is in (an item's `accessibilityLabel`, else its text, `ElementRef::text_content`; a `MenuList`'s rows made) | a sheet at the bottom over a backdrop, below the status bar at most, its items scrolling; a `Submenu` shows its items in place of its menu's, with its `back` row (the app's: no built-in strings); Escape / back return a level. On a tablet whose horizontal size class is regular (an iPad's UIKit trait, as its own menus and popovers adapt, Mac Catalyst keeping the sheet; an Android tablet's or a touch tablet browser's window width, 600 points) and on an iPhone regular in both classes (a foldable's inner screen; a large iPhone in landscape, compact in height, keeps the sheet) the desktops' popup, its press outside taken by a transparent backdrop overlay as a `Popover`'s on touch screens: `menu.rs`'s `as_sheet`, read in the `when` that makes the surface, so a window resized across the size class makes it again the other way, an open menu staying open |
| `ContextMenu` | the secondary button opens it at the pointer (`onContextMenu`'s `page`) with no item focused; Shift+F10 and the Menu key on the focused trigger (the web) and a screen reader's "show menu" action (macOS VoiceOver's VO-Shift-M, Windows UI Automation) open it below the trigger (`pointerType: null`, the trigger's bottom-start corner) with the keyboard focus on its first enabled item, as WAI-ARIA has it; so does the app setting `open` itself (no request from the trigger: the popup goes against the trigger's box, and back to a point if the secondary button asks again). With `closeOnPressOutside={false}` (`Menu`'s switch) a secondary click outside goes on: on its own trigger it moves the menu to the pointer and starts it over, and the user opening another `ContextMenu` of the surface closes it (`menu.rs`'s `LeftOpen`), so one is up at a time | a finger held 400 ms on the trigger opens it as the menu's sheet, or its popup at the finger on a tablet in a regular width or a foldable iPhone's inner screen (observed touches: the trigger's own presses and the scroll views around it go on; 10 points of movement cancel) |
| `Tooltip` | after the pointer rests on the trigger for `delay` (500 ms); at once when the pointer comes to it within 300 ms after leaving a trigger whose tooltip it showed, or while that one is still up, so a toolbar's tools read in turn (a press on a trigger ends the period); and, except on macOS outside a terminal (AppKit's tooltips follow only the pointer), at once when the keyboard moves the focus to it (Tab, an arrow, a shortcut, the app's `focus()` after a key; a click that focuses it, or a focus before any input such as `autoFocus` at launch, leaves it to the pointer); leaving or pressing hides it, and so does the focus leaving (resting on it again while it goes takes it back); it takes no key, so Escape does what it does without it | while the focus a hardware keyboard moved is on the trigger (not on iOS, whose tooltips follow only the pointer), else only when the app opens it (`open`, `defaultOpen`): no pointer to rest |
| `HoverCard` | anchored to its trigger; opens after the pointer rests on the trigger for `openDelay` (600 ms) (the keyboard focus opens and holds nothing), stays while the pointer moves between the trigger and the card, closes `closeDelay` (300 ms) after the pointer left both; Escape and a press outside close it at once | anchored to its trigger; a press on the trigger opens and closes it (`gpui-base`'s), a press outside closes it and goes on |
| `Sheet` | an edge panel (`side`) over a backdrop | the same |
| `Select`, `Combobox`, `DatePicker` | a popup at its trigger (`placement`, `align`, `offset`, `margin`), at least as wide as the trigger and never taller than the room on its side (`onPosition`'s `available`); a press outside closes it and goes on, leaving the keyboard focus where it went (any other close gives it back to the trigger) | a sheet at the bottom over a backdrop, below the status bar at most, with `Menu`'s motion; its search field takes the keyboard only when pressed |

**The system's menu.** `MenuButton` (`menu_button.rs`) is no popup of the core's: its items are data and the system
draws the menu. On iOS the app's content is covered by the native component `nsh/menu-button`
(`nsh-platform-ios`'s `system_menu_button.rs`): a transparent `UIButton` whose `UIMenu`, made from the mounted items,
is its primary action, so the tap is answered natively; the menu grows out of the app's trigger (the element, as the
menu's preview), which UIKit hides while the menu is up; the button sets itself as the element's only accessibility
element, and an action emits `select` with the app's id, or `selectOpen` when it leaves the menu open (the item's
`closeOnSelect` false: `UIMenuElementAttributes.keepsMenuPresented`, iOS 16; iOS 15, Catalyst and the desktops close).
New items change an open menu: on iOS through `updateVisibleMenu`, every menu and action identified by its id (its label
without one), so an open submenu gets its own new self; on Android by changing the level's rows in place. On Android the
same component is `MenuButtonComponent.java`: a transparent button whose tap shows a system popup window
(`SystemMenus.java`) with rows laid out as Material 3's menus, alike under every vendor's theme. On a
desktop OS a press shows the same items with `popup_menu`; on the web the content opens nothing. A `ContextMenu` given
`items` is the same kind of menu on iOS and Android: the native component `nsh/context-menu` (`system_context_menu.rs`,
`ContextMenuComponent.java`) shows the system's menu from `MenuButton`'s item data, and `menu.rs` reports it with the
drawn menu's events. Android has no context menu a held finger opens by itself, so `menu.rs` keeps the drawn menu's
hold there and asks the component with `open` (and `at`, the held point); elsewhere, and without items, the menu is
the drawn one. System-styled form controls (a segmented control, a switch, a date and time picker) are not native
components of NSH's: they live in an nshm (`nsh-system-controls`), which registers its own native components.

`HoverCard` (`hover_card.rs`) is `gpui-base`'s `HoverCard` on `Popover`'s overlay and presence. On the desktops the
pointer is followed by Rust listeners, `onMouseEnter` / `onMouseLeave` on the `trigger` slot (the app's element) and on
the card's overlay (the keyboard focus is not followed, as in `gpui-base` and Radix); the delays are one timer of the
components' executor (`set_timeout`, a `Spawned` the next request cancels), as `gpui-base`'s `HoverCardState` keeps
one open or close task. Entering the trigger waits `openDelay`; leaving the trigger with the pointer not
on the card, or leaving the card with the pointer not on the trigger waits `closeDelay`,
and the close is dropped when it comes due with the pointer on either part (where the pointer is, `Over`, is a
`stored` value, read only by the timer: no signal, nothing rendered again). The card counts as left when it goes (a
`cleanup` of its region: a view taken away hears no leave). Escape and back (`onCancel`) and a press outside close it at
once, with no timer. So a hover that does not open the card sends the platform nothing, and moving between the two
parts sends nothing either; the card's opening and closing are `Popover`'s mount items. On phones and tablets
(`!is_desktop()`) the trigger gets a press listener instead, which toggles it (`gpui-base`'s `tap_to_open`, its
default there), and the card's press outside closes it without a backdrop, so the press goes on to what is under it.

`Select`'s and `Combobox`'s list (`listbox.rs`) is a state machine of its own, since `gpui-base`'s
`Select` root leaves it to `gpui-component`'s styled `SearchableList` (`api-naming.md`): the rows for the query
(search: a case-insensitive substring of the titles; adjacent items of one `group` under a header, a section with no
match dropped), the highlight (Up / Down around the ends over the enabled items, Home / End, Page Up / Down by the
rows wholly in view, typeahead from `a`–`z` (Shift too) and `0`–`9` keys and Space while a string is being typed, the pointer when it moved), revealing the highlighted
row once per move and only when it is not wholly in view (`scrollToIndex` to the nearer edge, from the list's
viewability report at 99.5%), and where the highlight goes when the items change (its value, else the first enabled
item). The keys are bound while it is open (`When::Always` while the search field edits; Home and End stay the
field's), and the trigger's while it has the keyboard focus and the list is closed (Down, Up, Return, Space open it;
typeahead chooses). The rows are a `list` with `viewport: parent` in the popup's scroll view: the popup is as
tall as its rows up to the room it has, and a list of thousands makes only the rows in view. Each row is an option
(`selected` the chosen value, `disabled`), shows `focus:` while highlighted (`project_focused`) and takes the screen
reader's focus when a key highlights it (`set_accessibility_focus`, only while a screen reader runs: on the web it
moves the DOM focus; while the search field edits, the title is announced instead). The app's `renderItem` gets
what the item is (`SelectEntry`: its value, title, `disabled`, group and index), never the row's state, as `Tree`'s
`TreeEntry` and `Command`'s `CommandEntry`: its content is rendered under the item's key once and kept while the
highlight moves or the value changes, the states being the row's classes (`group-focus:`, `group-selected:` inside).
The desktops choose on press down, so the search field keeps the keyboard focus. The trigger's role, states, focus and presses are bound on the
`trigger` slot, so in a TSX app they are the app's element's ("Named slots"): the popup is placed against it
(`Overlay::anchor`), at least as wide as its layout reports, and waits for that first layout (open at first, it would
be made before the slot is filled).

`Combobox` (`combobox.rs`) is the same list with an array value. `Hooks::selected` says which rows are selected (the
select's one value, the combobox's set); with `multiple` its `choose` toggles the item and leaves the list open,
without it replaces the value and closes. It keeps the value as the user last left it (`latest`): the app's value
reaches the props a turn after its `onChange` handler set it, so toggles in a row start from what the user did and
`onConfirm`, sent on every close, reports it. The query is a `listbox::Query`: the search field's own, each opening
starting from `defaultQuery`, or the app's `query`, whose changes highlight the first match as typing does. The
footer is a part of the popup after the rows (`listbox::Footer`). The app's `header`, `Select`'s too, is the popup's
first child, before the search field and outside the rows' scroll view. Mod+Return closes it with `"select"`. A press on
the input opens and closes the list in every idiom, as `gpui-component`'s trigger does (`"triggerPress"`); on touch
screens the focus a tap gives opens it, and the press of that tap is then skipped (`focus_opened`). The input reports
the press after the focus it takes: the terminal (`docs/dev/tui.md`), Linux (`docs/dev/linux.md`), Windows
(`docs/dev/windows.md`) and the headless driver report an `Input`'s `onPress` today; the other backends follow in a later change, and until then a press on the
input there opens the list on touch screens only (through the focus).

`DatePicker` (`date_picker.rs`) is `Select`'s popup (`popup::dropdown`, at least as wide as the trigger, a sheet on
touch screens) around presets, a calendar and, with `timePrecision`, a time field. Its calendar is `calendar.rs`'s grid
with every prop of `Calendar` passed on (`calendar::Config`); opening it on the desktops puts the keyboard on the
days (`Grid::focus_days`). A complete date is the value and closes it with `"select"`; with a time the popup stays
open on the desktops, each edit reported, until the selected day is pressed again (`gpui-component`'s double click),
while in a sheet (touch screens, the `sheet` the content is made for) a tap on a day picks it at its time and closes,
as a single date does: a touch has no double click (`api-naming.md`). Each pick is reported before its `"select"`,
so an app that controls `open` and does not follow a `"select"` keeps the popup open and closes it itself (a pending
value committed from its `footer`). The app's `header` and `footer` slots are the popup's first and last children,
around the content, so their Tab stops come before and after the calendar's. The trigger's keys are bound while it has the
focus: Return opens and closes (`gpui-base`'s `Confirm`), Delete and Backspace clear while it is closed. The value
crosses to JS in the HTML inputs' forms (`date`, `datetime-local`), at the precision of `timePrecision`
(`PickedDate`).

`Calendar` (`calendar.rs`) is a grid of items (`Grid`: the shown page, the view, the cursor) over `gpui-base`'s
`Date` and `Matcher`. Its days are one Tab stop: only the cursor's day (`stop`) is focusable, and the arrow, Home / End and
Page keys move the cursor (past disabled days, which the core never focuses: `Grid::enabled_toward`; the stop
itself skips a disabled selected day or today), turning the months past the shown ones (`gpui-base`'s days take presses only). The month and year views are one Tab
stop each too, the arrows moving among their items. A
JS function (`Matcher::Js`, as `gpui-base`'s `Matcher::Custom`) is asked for the shown days in a spawned task (the
next JS turn), its answers kept as a set; a newer page's answers replace an older one's. The grid fills the width it
is given, as a table's columns do: the months share the body and the items of a row (weekdays, days, the months and
years to pick) share it equally (`flex: 1`; a short last row of years is padded), so a calendar in a phone's sheet
spans it while one in a popup that fits its content keeps its items' widths; the header's items keep their own. The
app's `renderItem` gets a `CalendarEntry`, what an item is (its kind, value, date, month, `today`, `outside`), and the
states are the item's (`selected` for screen readers and `selected:`, every day of a complete range as React Aria's;
`disabled`; the real focus; `project_data` for `data-range-start` / `-end` / `-middle`, `data-range-preview-start`
/ `-end` / `-middle`, `data-today`, `data-outside`): a day's content is rendered under its month and date, so the
keys, the mouse, a pick and the focus render nothing, a turn renders the days it brings once each, and with several
months those still shown keep theirs (their holders move to the cells that now show them). The preview reaches to
`Grid::reach`, the enabled day the mouse moved over last (a day's `onMouseMove`, so a cell whose date changed under
a still mouse is read again on the next move) or the keyboard's `cursor` once it moves, whichever came last. It stays
when the mouse leaves the days, as React Aria's highlighted range does: a desktop date picker opens with the keyboard
on today, which the user did not aim at. A day's marks read it only while the range is half picked, so the mouse
changes no state otherwise. `TimeField`'s `renderSegment` likewise gets a
`TimeFieldSegmentEntry` (`segment`, `value`, `label`), its selection `focus:` (`project_focused`).
`TimeField` (`time_field.rs`) is `gpui-base`'s `SegmentEditor` over one
transparent native text field, as `OtpInput`'s (its `diff` / `echoed`): what the field gains or loses goes to the
selected segment, then the field holds the time again; a value the app sets is shown unless it is the user's change
coming back.

`Sheet` wraps its two overlays in a dialog's modal root (`nsh_base::dialog()`, named by `accessibilityLabel`) with no
platform animation, closing or swipe of its own, reaching under Android's status bar as the root view does, on every
platform: screen readers and the keyboard focus keep to it as to a `Dialog` (the newest modal is the focus scope), and
it closes through its own `onCancel`. On the web the embedding player reports that root's presentation size
independently of the app, so both the backdrop and panel follow `dialogs: "viewport"`. SheetMotion retains ownership of
entering, leaving and controlled close requests; the web root hears that the sheet is on its way out
(`ModalConfig::closing`), so the sheet has no browser history entry while it slides ([web.md](web.md)).

`Sheet` opts into downward dragging with `closeOnSwipe` (default false, bottom side). Its pan updates
`SheetMotion.drag_y` on the platform's animation graph; a clamped fraction of the measured panel height drives both
translation and backdrop opacity. Release past 30% or 800 points/second requests `onOpenChange({ open: false, reason: "swipe" })`
after `onCancel`; a shorter, cancelled or declined gesture returns the panel. Reduced motion snaps the release.
`Interactive::pan_enabled` filters the mounted pan values and event mask together, retaining the listeners and
children while a sheet enters, exits or changes permission. `pan_scroll_handoff` asks UIKit to share the touched
descendant scroll's pan: its initial offset consumes the first part of the drag, and the remaining downward
distance moves the panel while the scroll stays at its adjusted top. Other backends retain their usual scroll
arbitration. `SheetMotion` tags completion callbacks and fallback timers with a generation, so a prior exit cannot
unmount a reopened sheet or its backdrop.

With `detents` (bottom side), the panel is as tall as its largest detent and rests lower for a smaller one. The
same native pan value moves it between detents, a release settles it at one or, past the smallest with
`closeOnSwipe`, requests closing; sheets without detents keep the motion above unchanged and build none of the
detents' animation graph (the detents' layers are a branch of their own, made again when a sheet gains or loses its
detents or its bottom side). A `footer` stays at the bottom of what shows of the panel, moved by the same native value; while the
software keyboard is up the sheet stands at its largest detent without changing the detent it reports. The detent is controlled
or the sheet's own (`detent`, `defaultDetent`, `onDetentChange`), and the optional grabber is an adjustable part for
screen readers. Code: `sheet.rs` (`Detents`), `popup.rs` (`SheetMotion`).

`SheetMotion` derives the programmatic translation from the remaining fade fraction times the current measured
distance from the edge. Lazy JS children can fill in over several layout rounds in one native batch; later content
can also resize a panel during its entrance. Each layout updates that distance in the native graph, preserving the
animation's progress and completion time. `Sheet`, phone menus and compact dock drawers share this path. Dragging
is a separate value in points, so entrance measurement does not clamp or replace the finger's displacement.

The menus' items reach their menu through context (`MenuContext`: the close function, the sheet's path of submenus,
the level's open submenu), so the app arranges them freely. Every item of a sheet's hidden levels is out of the tree
(its content is not placed), so screen readers and tests see only the shown level. `Dialog` stays the modal
presented by the platform (`navigation.rs`); `AlertDialog` and `nsh/desktop`'s menus stay the system's.

`Tooltip` is a hint overlay of the core (`elements.md` "Overlays":
`overlay().hint(delay).hint_open(..)`) as its view's root, so the component's host is the
overlay; it takes the core's fixed 300 ms grace period (none while its `delay` never ends). It is given as an
element's `tooltip` (as GPUI's `.tooltip(..)`), never placed among children: the core takes such an element as the
hint overlay itself, in the
element (`Core::adopt_hint_tooltips` once its view made it one; Rust: `IntoTooltip for TooltipElement`), so the
element is what the pointer rests on and what it is placed against. The core follows the pointer and the focus the
keyboard moves to it (`focus-visible:`'s rule: a press that focuses it asks nothing) and asks (`on_hint_show` /
`on_hint_hide`, with a `HintReason`: `onOpenChange`'s `reason` `"hover"` or `"focus"`; shown at once within the
grace period, `Instant`, it skips its starting look: `PopupPresence::with_at_once`); the
tooltip's open state (`OpenState`, controlled or not, `disabled` ignoring the requests) decides, as `hint_open`. The
tooltip itself is the bubble (the app's `class` / `style`), its children what it says; it never takes the pointer
(`pointer_events(None)`). An element's `tooltip` prop (`Interactive::tooltip`, `Prop::Tooltip`) takes any other
element too, shown as it is in a hint overlay the core makes itself (`Core::set_tooltip`); it takes no text, so every
tooltip's look is the app's.

## Carousels

`nsh/base`'s `Carousel` (`carousel.rs`, `gpui-component`'s parts and names) is a scroll view and the state around it,
with no scrolling of its own:

- **The content** (`CarouselContent`) is a `scroll()` along the axis, its indicator off. Each `CarouselItem`
  registers with the carousel through context and reports its frame (`on_layout`: its place in the content, which a
  scroll does not change). The carousel keeps the slides in the tree's order (`watch_order`, as the roving focus
  does: a slide inserted before the others or moved by a keyed list renders last), so the last slide's report ends a
  layout pass and the track is made once from all of its frames, never from old and new ones mixed (a pass that
  leaves the last slide in place settles on the next turn). Once every slide is laid out, the snap points are their
  starts less the first one's,
  held to the scroll range, which a `watch_scroll` of the content reports (its content size and viewport, no
  offset). The scroll view gets them as `snap_offsets` (equal ones once) with `disable_interval_momentum`, so a
  fling moves one slide on every platform (`ScrollBehavior::snap_target`, Android's port, the web's `nsh.js`) and a
  finger, the wheel and the touchpad move it natively with no work of the engine's. Slides are indexed by where they
  start along the axis; several resting where the last does (the end of the range with several per view) are one
  stop, the first of them, for previous, next and the keys.
- **The slide shown** is a memo: a swipe's slide while the app has not answered it (`pending`, cleared by the next
  `index`, and by `after_answer` once the app has handled the `onChange`: an app that kept its `index` shows it again,
  the content springing back to it, animated, as a release; `Ctl::let_go_after_answer`), else the app's `index`, else
  the carousel's own (from `defaultIndex`). An answer that comes while the user drags again lets go of the swipe's
  slide where that drag rests, never under the finger (`answered_in_drag`). An effect scrolls the content to
  its snap point when it changes (animated unless `reduce_motion()`) and when the snap points move (at once: a resize
  keeps the slide); it sends nothing while the content rests there (`Ctl::at`).
- **The user's scroll** is reported where the platform reports it come to rest (`on_scroll_end`): the nearest snap
  point's slide becomes the one shown and goes to `onChange`; a rest between snap points (the headless driver, which
  does not snap) is scrolled onto the slide. Controls, pagination items and keys emit `onChange` and set the own
  index while uncontrolled. The desktops (the core's scrolling, AppKit's) also report a rest when an animated
  `ScrollTo` arrives, and one that arrived just before the next `ScrollTo` reached the platform is still on its way:
  the carousel keeps the target in flight and the few it replaced (`Ctl::superseded_rest`), ignores a rest at a
  replaced one, and drops them all on a drag's start or any other rest (a mouse wheel's starts no drag).
- **What the app pauses its own rotation by**: `onDragStart` from `on_scroll_drag_start`, `onDragEnd` where that
  scroll comes to rest; `onFocus` / `onBlur` for the carousel as a whole: the core's focus-within of the carousel's
  view (`ElementRef::on_focus_in` / `on_focus_out`), so its controls, its pagination items and the app's focusable
  views in the slides are all in it, and a move between them (a blur and a focus in one batch) reports nothing. The
  keys are bound while the carousel's own view, a control or a pagination item has the focus (a count of them), not
  while a view of the app's in a slide has it (an input there keeps its arrows). A control or pagination item that turns disabled while it
  has the focus gives it to the carousel's view first (`Ctl::keep_focus`), where the platform would move it out
  (AppKit to the window). Slides that move on by themselves are the app's timer setting `index`
  (`api-naming.md`).
- **The pagination** keeps its items for an indicator that follows the item of the slide shown (`View::follow`, as
  `Tabs`' does, with the same spring). A change of slide reruns the selected memo of the two items it concerns; no
  slide renders again.

**A seamless loop** (`looping`, read when the carousel is made) is `gpui-component`'s runway, made of the scroll
view and the animation graph:

- The content gets a runway before and after the slides (`Ctl::runway`, hidden from screen readers and the pointer,
  out of the layout until measured), a period long less the gap: the period runs from the first slide's start to
  the last one's end, plus the gap between the first two. The middle period, where the slides are laid out, rests
  between offsets `P` and `2P`; the snap points repeat over the three periods, so a swipe crosses the seam with no
  work of the engine's.
- Each slide is drawn in the period nearest the viewport's center: a translation of `y - (y mod P)` with
  `y = offset + shift`, where `offset` follows the scroll (`scroll_value`), `shift` is half the viewport less the
  slide's center plus half a period, and the graph's `Mod` is Euclidean. The offset, the period and one shift per
  slide are values made once (three derived nodes per slide, made when it registers); a relayout only `set`s them.
  Without `looping` none of this exists.
- A scroll that rests outside the middle period moves back into it by one period, without animation
  (`Ctl::recenter`): every slide is drawn where it was, so nothing moves on screen and no `onChange` is sent. After
  an animated scroll across the seam (next on the last slide, previous on the first, the app's `index` from the last
  to the first or back: the adjacent period's snap point, one step) it runs on a timer of `RECENTER_MS` as well,
  since iOS reports no rest for a scroll it was asked for; a later scroll or a drag cancels it.
- Seamless only while the period is at least the viewport and the widest slide: each slide then shows once at a
  time. Shorter, the slides are laid out without runways or translations and previous / next go around by scrolling
  back across them.

Each slide is in the tree once: screen readers and the pagination see it once, wherever it is drawn.

## Scroll bars

`Scrollbar` (`crates/nsh-base/src/scrollbar.rs`) is `gpui-base`'s `Scrollbar` as `gpui-shell` places it: a view the
app puts where it wants (over the target's edge, beside a fixed header) that names the scroll view or list it moves
(`scroll`: TS a `ref`, Rust a `ScrollbarTarget` of an `ElementRef`). It watches the target (`watch_scroll`): the
platforms report every scroll view's offset and the core lays out its content, so the thumb follows the offset, the
content (a list's extent as it grows) and the viewport with nothing in JS. The thumb's length is the viewport's share
of the content along the rail (the track's content box, measured), no shorter than `minThumbLength`; its place the
offset's share of the scroll range, held to the ends while the target overscrolls (a `translate` along the axis, so
the track's padding and the app's alignment place it across). The length and the place are on a view of the bar's own
around the thumb part, which the app's transitions never reach: a `transition-all` on the thumb (for a thumb that
widens) would otherwise animate its place and make it trail the content. A press on the thumb drags it by the
pointer's offset; a press on the track puts the thumb's middle there and a drag goes on from there, both as
`ScrollTo` commands to the target. A drag moves the thumb in the batch that sends the command, not when the platform
reports the scroll a frame or two later, and while it goes on the reports of earlier commands do not move it back.
`mode` decides when it shows, as `gpui-base`'s: `scrolling` (a move of the target, until `motion.idle` after; the
pointer on the bar while it shows keeps it), `hover` (also while the pointer is over the bar, which a hidden bar
follows with a mouse) or `always`; a drag keeps it. While the content fits, the bar stays hidden and passes pointer
events through to the content in every mode. Its fades are
`gpui-base`'s `VisibilityAnimation`: two animated values bound natively, the track's opacity and the rail's slide
(across the axis by the track's thickness, which the track clips), started with `motion.enter` / `exit` scaled by
the distance still to cover (the bar samples its fade to know where the native one is), linear / cubic out in and
cubic in out, none for `always` or reduced motion, so the first state snaps. Hidden, the track takes no presses. Its
look, and the thumb's motion (a width growing on `hover:`), are the app's. The target's own indicator stays the app's
to turn off (`scrollbar={false}`).

**Built-in bars.** A view needs no bar placed for one: `set_scrollbar_theme` (TS `Scrollbar.setTheme`, a module
function: an `Action::BuiltInScrollbars` that carries the theme as an `AnyValue` and the UI set's maker, so a Rust app
that never registered `nsh-base` gets bars too) has the core draw the bar of every view whose `scrollbar` is `true`,
and a view's own theme is its `scrollbar` prop (`ScrollbarSetting::Themed` from JS, kept as JSON; the registry's
`scrollbars_from` names the UI set that makes its bars; from Rust a `ScrollbarTheme` converts into
`ScrollbarSetting::ThemeValue`, which carries the value and the set's maker as `set_scrollbar_theme` does). The maker returns no bar for an axis the theme has no look
for, and the view keeps the platform's indicator. The core (`core/scrollbars.rs`) makes the bar as a component of
its own, a child of the view marked `decoration`: last among the children, so it draws above them and what JS
appends goes before it; out of what counts as the view's children (`first:`, `last:`, `space-*`); a layout root of
its own, sized to the view's frame after the views' and the lists' layout; and pinned over the viewport by a pinned
sticky cell (`StickyCell::pinned`), which the platforms apply on the main thread in both axes as they pin sticky
cells, so it never waits for the engine while the content scrolls. When ancestors clip the view, the platforms
shift that bar to the visible part (`visible_bounds`), so a horizontal view taller than the one it sits in keeps
its bar on the viewport's bottom. A view sends its sticky cells in one set (its list's rows, its
`position: sticky` views and its bar), the bar last: the platforms raise the cells in that order, so a list's sticky
headers stay below the bar. The view's `ScrollConfig` turns the indicator off and says the bar
`replaced` it. A new theme makes every bar
made for `true` again. A component's given class (`app_class`) now reaches its root, which the bar's size relies on.
A multiline input scrolls its text natively, so its bar is a sibling instead (`Node::beside`): inserted just after the
input in its parent, stacked with it, laid out at its frame and made again where the input moves. Its
`InputConfig` turns the text view's indicator off (`scrollbar_visible`) and asks the platform to report its scrolling
(`report_scroll`: `EngineControl::input_scroll`, the offset, the text's size and the viewport's, `Core::set_input_scroll`),
which the bar's `watch_scroll` reads as a scroll view's; the bar's `ScrollTo` commands scroll the text. A `Scrollbar`
the app places itself over an input (its own indicator off) gets the same reports: at the end of each commit round the
core notes the multiline inputs scroll watches follow (`Core::sync_watched_inputs`) and sends `report_scroll` while
one does, so an input nothing follows reports nothing. Every platform places the text view at the input's content box
and clips its text there, so the bar can lie over the whole frame, padding included.

## Toasts

`nsh/base`'s toasts (`crates/nsh-base/src/toast/`) are `gpui-base`'s three pieces, with its names and semantics; the
imperative layer (a `toast(..)` with a title, a description and an action, shown from anywhere) is a styled library's,
as `gpui-component`'s notifications are, and is never part of NSH (the gallery's is `examples/gallery/toast.tsx`).

| gpui-base | nsh-base (Rust) | TS |
|---|---|---|
| `ToastManager<I, T>` (`new(motion)`, `push(id, value, ToastOptions { timeout }, now)`, `dismiss(id, now)`, `dismiss_all(now)`, `advance(now, paused) -> ToastAdvance { changed, presented, ending, removed }`, `iter()`, `visible(limit)`, `get`, `len`, `is_empty`) | the same (`manager.rs`), `now` a `nsh_core::time::Instant` | the class `ToastManager` (`js.rs`) over `ToastManager<String, JsonValue>`: the same methods, `entries()` for `iter()`, no `now` (the engine's clock, so a test's manual clock moves it), milliseconds for durations |
| `ToastMotion` (`sonner()`) | the same, `Points` for distances | a plain object of the same fields, milliseconds, fields left out Sonner's |
| `ToastTransitionStatus` (`Starting`, `Present`, `Ending`) | the same (`PropEnum`) | `"starting" \| "present" \| "ending"` |
| `Toast::new(id).transition_status(..)`, role alert | the component `Toast` (`toast.rs`) | `<Toast transitionStatus>` |
| `ToastStack::new(id, state).item(id, child).motion(..).placement(Anchor).focus_handle(..)` | the component `ToastStack` (`stack.rs`): its children are the items (`children_each`, keyed by node), `Anchor` an enum of the same eight edges, `.state(ToastStackState)` | `<ToastStack motion placement onExpandedChange>` |
| `ToastStackState::is_expanded()` | the same, a signal the stack's `ExpandedChange` writes | `onExpandedChange({ expanded })` |

The manager is a class rather than a reactive helper because it is `gpui-base`'s data structure, not a view: the app
keeps it, renders `visible(limit)` (a signal of its own) and calls `advance` on a timer while anything is mounted,
exactly as `gpui-component`'s `NotificationList` does; a class keeps one implementation for Rust and TS and its
methods synchronous (`docs/dev/rust-classes.md`), where a reactive helper would need the core's graph, which JS's
calls do not run in.

The stack wraps each child in an absolutely positioned item at its `placement`'s edge (`top: 0` or `bottom: 0`),
measures it (`onLayout`) and moves it with native animated values bound to its translation, `scaleX` (gpui-base's
width inset: each collapsed layer `collapsedScaleStep` narrower, centered) and opacity, driven by critically damped
springs whose response is the motion's `duration` (`spring_of`). Distances from the edge are gpui-base's geometry
(`stack_heights`, `distance`): collapsed `collapsedPeek` per rank, expanded the newer items' heights plus
`expandedGap` per rank; the stack's own height is the collapsed or expanded one, so its hover area follows.

In a terminal the stack is the status line's (`terminal_stack`, docs/dev/tui.md "Interaction"): its children stay
mounted in the line's row (`status_line::row`, at the viewport's bottom), each hidden but the newest, so a newer
toast replaces the one there. The stack keeps the root's bottom safe area at one Cell even when empty
(`docs/dev/tui.md`). It claims the line (`Claim::Toast`) while it holds a child, takes
no Cell where the app places it, hears Escape (not the back button), and neither expands nor moves. A `Toast` there
applies no state classes, so it shows and goes in one frame.

NSH's additions fit the same pieces: gpui-base expands the stack for hover and focus; NSH's views report no focus, and
a finger down on the stack (observed `onTouch`) expands it as the pointer does, so a toast being read or swiped is
paused. A `Toast` takes a swipe (the core's responder, claimed once the pointer moved 10 points toward
`swipeDirection` along its axis, so its buttons stay presses; released past `swipeThreshold`, measured from where the
pointer went down, or flicked at 500 points per second, it moves out and emits `DismissRequest`). The stack hears
Escape and back while it has children (an overlay of no size, `onCancel`), so nothing else loses them to an empty
stack. A `Toast`'s `accessibilityLabel` is announced once as it mounts (`announce_for_accessibility`, every platform's
announcement). The state classes are the app's look for the status: `startingClass` in the first frame while
starting (the next display frame, or 50 ms where none comes: Base UI's `data-starting-style`, so the app's
`transition` classes run the enter motion), `endingClass` while ending, `swipingClass` while swiped.

## Emoji pickers

`EmojiPicker` (`crates/nsh-base/src/emoji_picker/`) is `Command`'s model over data of its own:

- **The data** (`data.rs`, `emoji.tsv`): Unicode's emoji from emojibase-data in its order, a line each (the emoji, its
  group, the Emoji version that added it, its light skin tone form, its English name and keywords from CLDR), made by
  `cargo xtask emoji-data <version>` (`crates/xtask/src/emoji.rs`), which checks that every other skin tone is the
  light one's modifier swapped, so the picker builds no sequence by rules of its own. The native runtimes embed it
  (`include_str!`); the web runtime fetches it with `runtime_data::load("emoji")` (`nsh-emoji.bin`, which `nsh
  package` publishes only for an app that links `nsh_part_emoji_picker`), and the picker shows `loading` until then.
  License: `emoji.LICENSE.txt` (MIT and Unicode License v3).
- **The feature**: `nsh-base`'s `emoji-picker`, off in `nsh-base` and on in the platform crates' defaults, the runners
  and the Rust apps' generated workspaces, as `math` is: the component and its data add about 440 kB to a release
  runner (438 kB on Linux), which an embedding app's own build leaves out with `default-features = false`.
- **The search** (`mod.rs` `Index`): each emoji's English name, the app's `annotations`' name, then the keywords, in
  lower case; a query is a substring of one line, matches whose names have a word starting with the query first,
  then keywords', then the rest, and a longer query searches the last one's matches (as `Command`'s).
- **The rows** (`grid.rs`, pure): the groups shown cut into rows of `columns` cells under their headers (a group
  without a heading shows none), each group's first row, keys hashed from what a row shows; the moves (along the
  cells, down a column to the last cell of a shorter row, a page) are lookups in it.
- **The list** is a virtual list of its own scroll view, not its parent's: a group's tab scrolls far, and the core
  follows the target as the rows on the way are measured (`ListState::follow_pin`); a row of cells reports its
  height, the estimate of the rows not made yet. A short row keeps its places with invisible cells (`invisible`,
  hidden from screen readers), so a `flex-1` cell keeps the width of the others.
- The highlight is spread over 128 signals (more than the cells a list shows): a key press notifies the two cells it
  concerns (`tests/base/emoji_picker.rs` measures it).
