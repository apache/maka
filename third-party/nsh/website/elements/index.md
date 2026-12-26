---
title: Elements
description: The primitives and base components every NSH app is built from, in TSX and Rust, and the props, events and ref methods they all share.
order: 1
---

# Elements

Native Shell builds every screen from a small set of elements: primitives such as `View`, `Text` and `Image`, and base
components such as `Button`, `Dialog` and `NavStack`. Each primitive is a native view (a UIView subclass on iOS and Mac
Catalyst, an Android `View`, an AppKit, GTK or Win32 view on the desktops), created and laid out by the NSH runtime.
Everything an app shows is made of them: an app's buttons, cards, rows and screens are its own components, drawn with
these elements and styled by the app, so the app's look is entirely its own.

Every example on these pages comes in TSX and Rust: pick a tab, and every example on the page follows.

```tsx tabs
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const count = signal(0);
  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 12 }}>
      <Text style={{ fontSize: 24 }}>Tapped {count()} times</Text>
      <View onPress={() => count.update((n) => n + 1)} class="rounded-lg bg-blue-600 px-4 py-2 active:opacity-60">
        <Text class="text-white">Tap</Text>
      </View>
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_core::prelude::*;

fn app() -> impl IntoElement {
    let count = signal(0_u32);
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .child(text(move || format!("Tapped {} times", count.get())).text_2xl())
        .child(
            view()
                .rounded_lg()
                .bg(rgb(0x2563eb))
                .px_4()
                .py_2()
                .active(|s| s.opacity(0.6))
                .on_press(move || count.update(|n| *n += 1))
                .child(text("Tap").text_color(white())),
        )
}
```

In Rust, the primitives are functions of `nsh_core::prelude` (`view()`, `text(..)`, `image(..)`) and the base
components come from the `nsh_base` crate. Styles are typed methods (`.flex_1()`, `.gap_3()`, `.px(px(20.0))`,
`.bg(..)`), state styles take a closure (`.active(|s| s.opacity(0.6))`), listeners are closures of their event
(`.on_press(move || ..)`, `.on_change(move |text: &str| ..)`) and `.child(..)` adds children. A piece of UI is a plain function returning
`impl IntoElement`; it runs once, and signals it reads in closures (`text(move || ..)`, `.bg(move || ..)`) update what
they bind. See [Building with Rust](../docs/rust.md).

In TSX, every tag is PascalCase and names a binding in scope: the primitives come from `nsh`, the base components from
`nsh/base`. Only `<If>` and `<Each>` are globals that need no import. A lowercase tag such as `<view>` is a build error,
because TypeScript would check it against one global type per name, and generic components such as `List` and `Each`
could not infer their item types. The compiler recognizes the elements through their imports and makes the native
views in place, so importing them costs nothing at run time. See [JSX and components](../docs/jsx-and-components.md).

```tsx
import { Canvas, Image, List, Overlay, Scroll, Shader, Text, Video, View, WebView } from "nsh";
import { Button, Dialog, Menu, NavPage, NavStack, Popover, Sheet, Tooltip, Input } from "nsh/base";
```

## Primitives

Imported from `nsh` in TSX, from `nsh_core::prelude` in Rust.

| Element | Rust | Native view (iOS / Android) | Page |
|---|---|---|---|
| `<View>` | `view()` | UIView / ViewGroup; with `selectable`, the texts inside it select together | [View](./view.md), [Text selection](./text-selection.md), [Drag and drop](./drag-and-drop.md) |
| `<Text>` | `text(content)` | CoreText view / StaticLayout view | [Text](./text.md) |
| `<Image>` | `image(src)` | a view with an image layer / an image view | [Image](./image.md) |
| `<Scroll>` | `scroll()` | UIScrollView / ScrollView | [Scroll](./scroll.md) |
| `<List>` | `list(count, \|at\| row)` | UIScrollView / ScrollView with recycled cells | [List](./list.md) |
| `<Canvas>` | `canvas(painter)` | a view replaying a 2D drawing | [Canvas](./canvas.md) |
| `<Shader>` | `shader(program)` | a view whose box a WGSL program draws on the GPU, under its children | [Shader](./shader.md) |
| `<WebView>` | `web_view(url)`, `web_view_html(html, base)` | WKWebView / android.webkit.WebView | [WebView](./web-view.md) |
| `<Video>` | `video(url)` | AVPlayerLayer / MediaPlayer on a TextureView | [Video](./video.md) |
| `<Overlay>` | `overlay()` | a view on top of the window (or the dialog it is in), placed against an anchor | [Overlay](./overlay.md) |
| `<If>`, `<Each>` | `when(..)`, `each(..)`, `dynamic(..)` | control flow: the elements they choose | [Control flow](./control-flow.md) |
| `<InputAccessoryView>` (`nsh/mobile`) | `input_accessory_view(id)` | a bar over the keyboard on iOS | [`InputAccessoryView`](../modules/nsh-mobile.md#inputaccessoryview) |

Padding and margin keep content clear of system UI with CSS's `env()`: `env(safe-area-inset-top)` and the other edges ([Safe area](./safe-area.md)) and `env(keyboard-inset-height)` ([Keyboard](./keyboard.md)).

## Base

Imported from `nsh/base` in TSX, from the `nsh_base` crate in Rust. They own behavior, state, focus and accessibility
and take their look from the app.

| Component | Rust | What it does | Page |
|---|---|---|---|
| `AlertDialog` | `nsh_base::alert_dialog()` | The system's alert and action sheet | [AlertDialog](./alert-dialog.md) |
| `<Accordion>` and its parts | `nsh_base::accordion()`, `accordion_item()`, ... | Stacked sections that expand and collapse under their headings, one at a time or several | [Accordion](./accordion.md) |
| `<Avatar>`, `<AvatarGroup>` | `nsh_base::avatar()`, `avatar_group()` | A person's picture, or a fallback while it loads or when it fails, and a row of them that shows the first few | [Avatar](./avatar.md) |
| `<Button>` | `nsh_base::button()` | A pressable control with its states and its role | [Button](./button.md) |
| `<Carousel>` and its parts | `nsh_base::carousel()`, `carousel_content()`, ... | Slides shown one place at a time, swiped natively, with previous / next buttons, pagination, keyboard keys and a seamless loop | [Carousel](./carousel.md) |
| `<Checkbox>` | `nsh_base::checkbox()` | A checked, unchecked or indeterminate control with an indicator | [Checkbox](./checkbox.md) |
| `<Collapsible>` | `nsh_base::collapsible()` | A region whose content expands and collapses | [Collapsible](./collapsible.md) |
| `<Command>` | `nsh_base::command()` | A command palette: a search field over commands filtered natively, a virtualized list, the keys of a Cmd+K palette | [Command](./command.md) |
| `<EmojiPicker>` | `nsh_base::emoji_picker()` | An emoji picker: a search field over every emoji in groups, the app's recent ones and names, skin tones, a virtualized grid | [EmojiPicker](./emoji-picker.md) |
| `<DataTable>` | `nsh_base::data_table()` | A table of rows and columns of any number, selectable, sortable, with resizable and movable columns | [DataTable](./data-table.md) |
| `<Dialog>` | `nsh_base::dialog()` | Presents its children over everything else | [Dialog](./dialog.md) |
| `<DiffView>` | `nsh_base::diff_view()` | The changes between two texts or of a patch, split or unified | [DiffView](./diff-view.md) |
| `<DockArea>` | `nsh_base::dock_area()` | A workspace of splits, tab groups and edge docks the user arranges | [Dock](./dock.md) |
| `<Editor>` | `nsh_base::editor()` | A code editor with highlighting, several carets, folding and search | [Editor](./editor.md) |
| `<HoverCard>` | `nsh_base::hover_card()` | A preview of what its trigger points at, while the pointer rests on it | [HoverCard](./hover-card.md) |
| `<Input>` | `nsh_base::input()` | The native text input (UITextField or UITextView / EditText) | [Input](./input.md) |
| `<Link>` | `nsh_base::link()` | A press target that opens a page, a site or a route of the app | [Link](./link.md) |
| `<Menu>`, `<ContextMenu>`, `<MenuItem>`, `<MenuSeparator>`, `<Submenu>` | `nsh_base::menu()`, ... | Menus: popups with cascading submenus on desktops, sheets on phones | [Menu](./menu.md) |
| `<NavStack>`, `<NavPage>` | `nsh_base::nav_stack()`, `nsh_base::nav_page()` | Native navigation: a stack of pages with the platform's header and back gestures | [NavStack](./nav-stack.md) |
| `<NumberInput>` | `nsh_base::number_input()` | A number typed in a field or stepped with buttons and keys | [NumberInput](./number-input.md) |
| `<OtpInput>` | `nsh_base::otp_input()` | A one-time code of a fixed number of digits, typed, pasted or autofilled into cells | [OtpInput](./otp-input.md) |
| `<ShortcutInput>` | `nsh_base::shortcut_input()` | A keyboard shortcut the user records by pressing it | [ShortcutInput](./shortcut-input.md) |
| `<Pagination>` | `nsh_base::pagination()` | The pages of a set: Previous, the pages around the current one, ellipses and Next | [Pagination](./pagination.md) |
| `<Tree>` | `nsh_base::tree()` | Items that hold items, expanded and collapsed, one selected: virtualized, one stop of the keyboard focus | [Tree](./tree.md) |
| `<Plot>`, `<Line>`, `<Area>`, `<Bar>`, `<Grid>`, `<Pie>`, `<Arc>` (`nsh/base/plot`) | `nsh_base::plot::{plot, line, area, bar, grid, pie, arc}` | A chart's frame and its marks, drawn natively from the app's rows | [Plot](./plot.md) |
| `<Popover>` | `nsh_base::popover()` | Content anchored to a trigger, on top of everything | [Popover](./popover.md) |
| `<Progress>` | `nsh_base::progress()` | A progress bar: how far a task is, or that it is under way | [Progress](./progress.md) |
| `<Radio>`, `<RadioGroup>` | `nsh_base::radio()`, `radio_group()` | One option of a set the user picks one of, and the set | [Radio](./radio.md) |
| `<ResizablePanelGroup>`, `<ResizablePanel>` | `nsh_base::h_resizable()`, `resizable_panel()` | Panels side by side or stacked, with handles that resize them | [Resizable](./resizable.md) |
| `<Scrollbar>` | `nsh_base::scrollbar()` | A scroll bar of the app's own look for a scroll view or a list | [Scrollbar](./scrollbar.md) |
| `<Select>` | `nsh_base::select()` | One value chosen from a list of items, with the keyboard, search and sections | [Select](./select.md) |
| `<Sheet>` | `nsh_base::sheet()` | A panel at an edge of the screen over a backdrop | [Sheet](./sheet.md) |
| `<Slider>` | `nsh_base::slider()` | A value, or a range of two, picked along a track | [Slider](./slider.md) |
| `<SplitView>` | `nsh_base::split_view()` | Columns of navigation stacks side by side that show one at a time where the room is compact: `UISplitViewController` on iOS | [SplitView](./split-view.md) |
| `<Switch>` | `nsh_base::switch()` | An on / off control with a track and a thumb | [Switch](./switch.md) |
| `<Table>` and its parts | `nsh_base::table()`, `table_row()`, ... | A table of the app's own rows and cells, with a table's roles | [Table](./table.md) |
| `<Tab>`, `<Tabs>` | `nsh_base::tab()`, `tabs()` | One tab of a tab list, and the list | [Tabs](./tabs.md) |
| `<TextView>` | `nsh_base::text_view()` | Shows a Markdown or HTML document with texts and views | [TextView](./text-view.md) |
| `<Toast>`, `<ToastStack>` | `nsh_base::toast()`, `toast_stack()` | A toast's semantic root; toasts laid out as layers from an edge | [Toast](./toast.md) |
| `<TitleBar>` | `nsh_base::title_bar()` | A window's own title bar row that keeps clear of the window controls where it meets them | [TitleBar](./title-bar.md) |
| `<Toggle>`, `<ToggleGroup>` | `nsh_base::toggle()`, `toggle_group()` | A button that is on or off, and a toolbar of them | [Toggle](./toggle.md) |
| `<Toolbar>`, `<ToolbarGroup>`, `<ToolbarSeparator>` | `nsh_base::toolbar()`, `toolbar_group()`, `toolbar_separator()` | A bar of buttons, toggles and links, one stop of the keyboard focus | [Toolbar](./toolbar.md) |
| `<Tooltip>` | `nsh_base::tooltip()` | A hint next to its trigger, on hover or a held finger | [Tooltip](./tooltip.md) |

> [!NOTE]
> A string is only drawn inside a `Text`. A string child of a `View` creates no native view and takes no part in
> layout.

## Common props

Every primitive accepts the props below (the `CommonProps` type in TSX; the `Styled`, `Interactive` and `Accessible`
traits in Rust). Element pages list only their own props. The Rust column names the builder method.

### Styling

| Prop | Rust | Type | Description |
|---|---|---|---|
| `style` | typed `Styled` methods; `.inline_style(style)` | `StyleProp<ViewStyle>` (`TextStyle` for `<Text>` and `<Input>`, `ImageStyle` for `<Image>`) | Inline style, or an array of styles merged left to right (falsy entries skipped; arrays may nest, so `style={[base, props.style]}` takes a `props.style` that is itself an array). Wins over `class`. See the [style reference](../modules/style-reference.md). |
| `class` | typed `Styled` methods (`.flex_row().gap_2().p_4()`) | `string` | Tailwind classes, resolved natively (`"flex-row gap-2 p-4 dark:bg-zinc-900"`). Later classes win over earlier ones. See [Tailwind](../docs/tailwind.md). |
| `classList` | `.style_when(when, \|s\| ..)` | `Record<string, boolean \| null \| undefined>` | Classes applied while their value is truthy (`{ "opacity-50": busy() }`). |
| `disabled` | `.disabled(..)` | `boolean` | Ignores presses (no press feedback either), applies `disabled:` styles, disables controls such as inputs, and screen readers say it is disabled (`accessibilityState.disabled`). |

### Presses and feedback

Press handling runs natively: the platform recognizes the press and applies the app's press styles, and the app's code
only hears about it afterwards. Only the innermost pressable view responds, except that one listening only to `onLongPress` leaves
the taps to the pressable view around it; inside scroll views a press-in waits about
130 ms so a scroll can start first.

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `onPress` | `.on_press(..)` | `(e: PressEvent) => void` | | A tap ended inside the view. |
| `onLongPress` | `.on_long_press(..)` | `(e: PressEvent) => void` | | The finger stayed down for `delayLongPress`. |
| `onPressDown` | `.on_press_down(..)` | `(e: PressEvent) => void` | | A finger went down on the view. |
| `onPressUp` | `.on_press_up(..)` | `(e: PressEvent) => void` | | The finger lifted or left. |
| `delayLongPress` | `.long_press_delay(ms)` | `number` | `500` | Milliseconds before a press becomes a long press. |
| `hitSlop` | `.hit_slop(EdgeInsets::all(px(8.0)))` | `number \| Partial<Edges>` | | Extends the touch area beyond the bounds, in points. |

`PressEvent` is `{ position, pagePosition, modifiers, clickCount }`: where the pointer was in the view and in its root
view (`Point`s), the modifier keys held when the press began and the consecutive clicks (2 for a double click). Where
the platform reports no pointer, it is the view's origin with no keys and one click.

The style key `pointerEvents` (`.pointer_events(PointerEvents::BoxNone)` in Rust, the classes `pointer-events-*`)
decides which touches the view and the views in it receive: `"none"` neither (a view inside that sets `"auto"` takes
them again), `"box-none"` only the views in it, `"box-only"` only the view itself
([touch and gestures](../docs/touch-and-gestures.md#pointerevents)).

The press feedback is the app's: `activeStyle` (or `active:` classes, `.active(..)` in Rust) applies while the view is
pressed, natively, with no round trip to the app's code (below).

### State styles

Styles that apply while the view is in a state, over its own styles, natively. Each is the object form of a Tailwind
variant. Later states win (selected, checked and indeterminate, then hover, focus, active); `disabledStyle` wins over all, and the others do not
apply while the view is disabled. Each takes the element's own style: a `TextStyle` on a `<Text>`, an `InputStyle` on
an `<Input>`, an `ImageStyle` on an `<Image>`, a `ViewStyle` elsewhere.

| Prop | Rust | Class variant | Applies |
|---|---|---|---|
| `activeStyle` | `.active(\|s\| ..)` | `active:` | While pressed. |
| `hoverStyle` | `.hover(\|s\| ..)` | `hover:` | While a pointer is over the view. |
| `focusStyle` | `.focus(\|s\| ..)` | `focus:` | While the view has focus. |
| `focusVisibleStyle` | `.focus_visible(\|s\| ..)` | `focus-visible:` | While the view has focus and shows it: the keyboard moved it there, or the app moved it after a key; a text input whenever it has focus. A press or a tap focuses without it. |
| `focusWithinStyle` | `.focus_within(\|s\| ..)` | `focus-within:` | While the view or a view inside it has focus (the content of an `Overlay` counts as inside the view it is in). |
| `disabledStyle` | `.disabled_style(\|s\| ..)` | `disabled:` | While `disabled`. |
| `checkedStyle` | `.checked(\|s\| ..)`, `.checked_style(style)` | `checked:` | While `accessibilityState.checked` is `true` (a checkbox, a switch, a radio; `"mixed"` is not checked). |
| `indeterminateStyle` | `.indeterminate(\|s\| ..)`, `.indeterminate_style(style)` | `indeterminate:` | While `accessibilityState.checked` is `"mixed"` (a checkbox that is neither checked nor unchecked). |
| `selectedStyle` | `.selected(\|s\| ..)` | `selected:` | While `accessibilityState.selected` is `true` (a selected `Button`, a tab). |
| `expandedStyle` | `.expanded(\|s\| ..)`, `.expanded_style(style)` | `aria-expanded:` | While `accessibilityState.expanded` is `true` (a `Popover`'s or `Menu`'s trigger while its popup is open). |
| `pressedStyle` | `.aria_pressed(\|s\| ..)`, `.pressed_style(style)` | `aria-pressed:` | While `accessibilityState.pressed` is `true` (a toggle button that is on; `"mixed"` is not pressed). Not `activeStyle`, a press in progress. |

```tsx tabs
<View onPress={save} activeStyle={{ opacity: 0.6 }} hoverStyle={{ backgroundColor: "#1d4ed8" }} class="rounded-lg bg-blue-600 px-4 py-2">
  <Text class="text-white">Save</Text>
</View>
```

```rust tabs
view()
    .rounded_lg()
    .bg(rgb(0x2563eb))
    .px_4()
    .py_2()
    .active(|s| s.opacity(0.6))
    .hover(|s| s.bg(rgb(0x1d4ed8)))
    .on_press(save)
    .child(text("Save").text_color(white()))
```

### Hover

The app hears the mouse come over a view, move over it and leave it: on macOS, Windows, Linux, the GPUI backend and in
desktop browsers, with an iPad's pointer or a Mac's mouse on iOS, and with a mouse or a stylus on Android. Hover styles
(`hover:`, `.hover(..)`) style hovered views in the same places.

| Prop | Rust | Type | Description |
|---|---|---|---|
| `onMouseEnter` | `.on_mouse_enter(..)` | `(e: MouseEvent) => void` | The mouse came over the view or a view inside it (the DOM's `mouseenter`). |
| `onMouseMove` | `.on_mouse_move(..)` | `(e: MouseEvent) => void` | The mouse moved over the view (or a view inside it), with or without a button down, or a modifier key was pressed or released while it rests there with none down (the DOM's `mousemove`). |
| `onMouseLeave` | `.on_mouse_leave(..)` | `(e: MouseEvent) => void` | The mouse left the view and the views inside it, or the window; `e` is where it was last (the DOM's `mouseleave`). |
| `onMouseUp` | `.on_mouse_up(..)` | `(e: MouseEvent) => void` | A mouse button was released over the view or a view inside it (the DOM's `mouseup`): `button` names it (`"left"`, `"right"`, `"middle"`, `"back"`, `"forward"`), with `position`, `pagePosition` and `modifiers`. Every listener around the view under the pointer hears it, inside out. The primary button's release also reports `onPressUp`. A release outside the view is not reported: the event has no pointer capture. Desktops (Windows, macOS, Linux, GPUI), the terminal and the web; iOS and Android never report it. |

Like CSS `:hover` and the DOM's `mouseenter`, a view counts as hovered while the mouse is over it or over anything
inside it, so the views around the one under the mouse hear `onMouseEnter` too (from the outside in; `onMouseLeave`
from the inside out). The events come after the fact and never on touches. A view removed from under the mouse hears
`onMouseLeave`, on Linux and Windows at the next mouse move.

Every component takes these events, those of `nsh/base` and of an app's own crate alike: `<Button onMouseEnter>`,
`<Switch onMouseMove>`, `<Avatar onMouseUp>`, `button().on_mouse_enter(..)` in Rust. They report the mouse over the
component's root with the same `MouseEvent`, after the component's own handling, and the component listens only while
the app does.

`MouseEvent` says where the mouse is, as GPUI's `MouseMoveEvent` does: `position` in the view (a `Point` in points, its
transforms undone), `pagePosition` in the root view it is in, as touches give it, the `modifiers` held (`control`,
`alt`, `shift`, `platform`: Command on Apple platforms, the Windows key elsewhere), `pressedButton`, the button held
down (`"left"`, `"right"`, `"middle"`, `"back"` or `"forward"`, GPUI's `MouseButton`) or `null` (`null` at a release),
and `button`, the button that changed at this event: the released one on `onMouseUp`, `null` on a move; in Rust
`position`, `page_position`, `modifiers`, `pressed_button` and `button`. On the desktops and the web a drag is also a
touch (`onTouchMove`,
the responder), and its moves reach `onMouseMove` with `pressedButton` set: feedback that only follows the hover skips
those; on iOS and Android the hover reports the pointer with no button down. Moves come at most once a frame, the
latest one, and always before the `onMouseLeave` that follows them, so a handler can redraw on each move:

```tsx tabs
// A crosshair over a chart.
const at = signal<number | null>(null);

<View onMouseMove={(e) => at.set(e.position.x)} onMouseLeave={() => at.set(null)} style={{ height: 200 }}>
  <If when={at() !== null}>
    <View style={{ position: "absolute", left: at()!, top: 0, bottom: 0, width: 1, backgroundColor: "#888" }} />
  </If>
</View>
```

```rust tabs
// A crosshair over a chart.
let at = signal(None::<Points>);

view()
    .h(px(200.0))
    .on_mouse_move(move |e: &MouseEvent| at.set(Some(e.position.x)))
    .on_mouse_leave(move |_: &MouseEvent| at.set(None))
    .child(when(move || at.get().is_some(), move || {
        view()
            .absolute()
            .left(move || at.get().unwrap_or_default())
            .top_0()
            .bottom_0()
            .w(px(1.0))
            .bg(rgb(0x888888))
    }))
```

### Auxiliary clicks

`onAuxClick` hears a completed non-primary mouse click on host views (the DOM's `auxclick`), such as middle-clicking a
tab to close it or binding an extra mouse button on a canvas: on macOS, Windows, Linux, the GPUI backend, the terminal
and the web. The primary (`"left"`) button never fires `onAuxClick`; `onPress`, `onMouseUp` and `onContextMenu` keep
their existing behavior.

| Prop | Rust | Type | Description |
|---|---|---|---|
| `onAuxClick` | `.on_aux_click(..)` | `(e: AuxClickEvent) => void` | A non-primary mouse button was pressed and released within 10 points without an existing action taking either transition, dispatched after `onMouseUp` from the nearest live view shared by the press and release hit paths. |

Each non-primary press is tracked independently per `(surface, pointer, button)`, so overlapping auxiliary buttons can
complete or cancel without interfering with one another. Existing context-menu handling (`onContextMenu`, macOS
Control-click, and native field, selection or link menus), link middle-click navigation and mouse back/forward
navigation keep priority: when either the press or the release is consumed by one of those actions, no `onAuxClick` is
emitted. Moving more than 10 points from the press point cancels the sequence irreversibly (moving back does not revive
it), as do pointer capture loss, window deactivation, and removal of the pressed view before or during `onMouseUp`.

When a sequence completes, `onAuxClick` fires **after** `onMouseUp`, bubbling inside out from the **nearest live view
shared by the press and release hit paths** to enabled listening ancestors (`disabled` views do not hear it, while
enabled views around them do). Pressing the middle button on Tab A and releasing within 10 points on adjacent Tab B
fires neither tab's `onAuxClick`, while a listener on their shared `TabStrip` hears it.

`AuxClickEvent` carries `position` (in the receiving view, transforms undone), `pagePosition` (in the root view) and
`modifiers`, as `MouseEvent` does, together with `button`: `"right" | "middle" | "back" | "forward"` (with no
`nativeButton` property), or `{ button: "other", nativeButton: number }` for extra hardware buttons. In Rust,
`.on_aux_click` receives `&AuxClickEvent` whose `button` is `AuxClickButton` (`Right`, `Middle`, `Back`, `Forward` or
`Other(u32)`), while `MouseButton` remains the five named buttons.

| Platform | Named buttons | Extra buttons (`"other"` / `Other(u32)`) | Notes |
|---|---|---|---|
| Web | `"middle"` (`1`), `"right"` (`2`), `"back"` (`3`), `"forward"` (`4`) | `e.button >= 5` (`nativeButton: e.button`) | DOM `MouseEvent.button` / `PointerEvent.button`, including W3C chorded `pointermove` transitions while another button is held. Browsers report Control-click with primary button `0`, so Control-click does not emit `onAuxClick` on the web. |
| macOS (AppKit) | `"right"` (`RightMouse*` / unconsumed Control-click), `"middle"` (`2`), `"back"` (`3`), `"forward"` (`4`) | `OtherMouse*` with `buttonNumber >= 5` (`nativeButton: buttonNumber`, `Other(n)`) | `RightMouse*` is classified by `NSEventType` rather than `buttonNumber`; `OtherMouse*` reads `NSEvent.buttonNumber`. |
| Linux (GTK4 / GDK4) | `"middle"` (`2`), `"right"` (`3`), `"back"` (`8`), `"forward"` (`9`) | `ButtonEvent::button() >= 10` (`nativeButton: button`, `Other(n)`) | GDK buttons `4..=7` are X11 scroll-wheel directions and are ignored. |
| Windows (Win32) | `"middle"`, `"right"`, `"back"` (`XBUTTON1`), `"forward"` (`XBUTTON2`) | None | Win32 mouse messages define 5 buttons only. |
| GPUI | `"middle"`, `"right"` (including unconsumed macOS Control-click), `"back"`, `"forward"` | None | `gpui::MouseButton` is closed at 5 buttons. |
| Terminal (TUI) | `"middle"`, `"right"` | None | `crossterm` mouse events report `Left`, `Middle` and `Right` only. |
| iOS / Android | Unsupported | Unsupported | External-mouse `onAuxClick` is not supported in v1 and is never emitted. |

```tsx tabs
// Select a tab on primary press; close it on middle click.
<View
  onPress={() => selectTab(id)}
  onAuxClick={(e) => {
    if (e.button === "middle") closeTab(id);
  }}
>
  <Text>{title}</Text>
</View>
```

```rust tabs
// Select a tab on primary press; close it on middle click.
view()
    .on_press(move || select_tab(id))
    .on_aux_click(move |e: &AuxClickEvent| {
        if e.button == AuxClickButton::Middle {
            close_tab(id);
        }
    })
    .child(text(title))
```

### Wheel

`onWheel` hears a mouse wheel or touchpad scroll over a view, on macOS, Windows, Linux, the GPUI backend and the web,
and the wheel of a mouse on Android, a tablet's or a Chromebook's
(the DOM's `wheel`, GPUI's `ScrollWheelEvent`). The nearest view around the one under the pointer that listens hears
it. When that view is nearer than every scroll view under the pointer, it takes the wheel: nothing scrolls, zooms or
pinches natively, so a canvas inside a page can zoom on Control + wheel and pan otherwise. A listener whose
`panActivation` names one axis (`{ activeOffsetX, failOffsetY }`, Rust `PanActivation::horizontal(..)`) takes only the wheels along that
axis, and Control + wheel: the others reach the scroll views around it, as a horizontal scroll view lets vertical
wheels scroll the page. A timeline in a vertical page hears horizontal wheels while vertical ones scroll the page. A scroll view that listens,
or a view around one, only observes: the scroll view still scrolls. One scroll stays where it went, as a scroll
view's does: a view that took it keeps the rest of it (a touchpad gesture and its momentum, notches while they keep
coming) even when the pointer leaves it, and a scroll a scroll view has started is never taken over halfway by a
listener that comes under the pointer: the listener only observes it. JS never cancels a native scroll after the fact
(the main thread does not wait for it), so whether a view takes the wheel is decided by what is mounted, as with
`onContextMenu`.

| Prop | Rust | Type | Description |
|---|---|---|---|
| `onWheel` | `.on_wheel(..)` | `(e: WheelEvent) => void` | A mouse wheel or touchpad scrolled over the view or a view inside it. |

`WheelEvent` has `position` and `pagePosition`, as `MouseEvent`, the `modifiers` held, `delta` (a `Point`: positive
`y` scrolls down, toward the end, positive `x` right, as the DOM's `deltaX` / `deltaY`) and `deltaMode`: `"lines"` for
mouse wheel notches, `"points"` for a precise device (a touchpad, a Magic Mouse; AppKit's `hasPreciseScrollingDeltas`,
the DOM's `DOM_DELTA_PIXEL`). In Rust `delta` is a `WheelDelta`, `Lines(Point<f32>)` or `Points(Point<Points>)`, as
GPUI's `ScrollDelta`; `delta.points(line_height)` gives points either way.

```tsx tabs
// A canvas: Control + wheel zooms, the wheel pans.
const zoom = signal(1);
const offset = signal({ x: 0, y: 0 });

<View
  style={{ flex: 1 }}
  onWheel={(e) => {
    const unit = e.deltaMode === "lines" ? 16 : 1;
    if (e.modifiers.control) zoom.update((z) => z * Math.min(2, Math.max(0.5, 1 - (e.delta.y * unit) / 200)));
    else offset.update((o) => ({ x: o.x - e.delta.x * unit, y: o.y - e.delta.y * unit }));
  }}
/>
```

```rust tabs
// A canvas: Control + wheel zooms, the wheel pans.
let zoom = signal(1.0_f32);
let offset = signal(Point::<Points>::default());

view()
    .size_full()
    .on_wheel(move |e: &WheelEvent| {
        let d = e.delta.points(px(16.0));
        if e.modifiers.ctrl {
            zoom.update(|z| *z *= (1.0 - d.y.0 / 200.0).clamp(0.5, 2.0));
        } else {
            offset.update(|o| *o = point(o.x - d.x, o.y - d.y));
        }
    })
```

`onPinch` hears a touchpad pinch over a view, as GPUI's `on_pinch`, on macOS, Linux, the GPUI backend and Safari.
Windows and the other browsers report a touchpad pinch as Control + wheel, which `onWheel` hears, so a view that zooms
listens to both. The nearest view around the one under the pointer that listens hears the pinch, from its start to its
end; when it is nearer than every view that pinches natively (`pinch` values, `onPinchStart`), it takes the pinch and
nothing zooms natively. A view that starts listening during a pinch hears the rest of it, without its start. Fingers
pinching a touchscreen are the native gesture's (`onPinchStart`, [Touch and gestures](../docs/touch-and-gestures.md)).

| Prop | Rust | Type | Description |
|---|---|---|---|
| `onPinch` | `.on_pinch(..)` | `(e: PinchEvent) => void` | A touchpad pinched over the view or a view inside it. |

`PinchEvent` has `position`, `pagePosition` and `modifiers`, as `MouseEvent`, `delta`, how much the scale changed since
the last event as a fraction (0.1 is 10 % bigger, negative smaller), and `phase`: `"start"`, `"move"` or `"end"`, as a
touch's. In Rust `delta` is a `Percentage` and `phase` a `PinchPhase`.

```tsx
<View
  style={{ flex: 1 }}
  onPinch={(e) => zoom.update((z) => z * (1 + e.delta))}
  onWheel={(e) => e.modifiers.control && zoom.update((z) => z * (1 - (e.delta.y * (e.deltaMode === "lines" ? 16 : 1)) / 200))}
/>
```

### Tooltips

`tooltip` gives any element a hint, shown above it on the desktops (macOS, Windows, Linux, the GPUI backend and
desktop browsers) once the pointer has rested on it for half a second, until the pointer leaves or presses it (at
once when the pointer comes from another element whose hint it showed, within 300 ms of leaving it).
On platforms other than macOS and iOS, and in terminals, keyboard focus also shows the hint until focus leaves.
A click or tap that focuses the element leaves the hint to the pointer. The hint lets pointer input and keys
such as Escape reach the rest of the app.

| Prop | Rust | Type | Description |
|---|---|---|---|
| `tooltip` | `.tooltip(..)` | `JSX.Element` | The hint, an element the app styles: a [`Tooltip`](tooltip.md) of `nsh/base` is the tooltip itself, with its placement, delay and events; any other element is shown as it is. |

```tsx tabs
<View
  onPress={save}
  tooltip={
    <Tooltip class="rounded-md bg-gray-900 px-2 py-1">
      <Text class="text-white">Save the document</Text>
    </Tooltip>
  }
>
  <Text>💾</Text>
</View>
```

```rust tabs
view()
    .on_press(save)
    .tooltip(
        tooltip()
            .rounded_md()
            .bg(rgb(0x111827))
            .px_2()
            .py_1()
            .child(text("Save the document").text_color(white())),
    )
    .child(text("💾"))
```

The `Tooltip` sets its own look, placement, delay and events, as GPUI's `.tooltip(..)` takes one. Text alone is not
an element: `tooltip="Save"` shows nothing and logs a warning. An app with many tooltips keeps one small component
of its own that wraps a text in its `Tooltip`.

### Context menus

`onContextMenu` tells a view that the secondary button was pressed over it: a right click, Control-click on macOS, a
two-finger click on a touchpad, the secondary click of an iPad's pointer; in browsers also Shift+F10 and the
keyboard's Menu key on the focused view; on macOS and Windows also a screen reader's "show menu" action (VoiceOver's
VO-Shift-M, UI Automation's).
Open the app's own menu there; in TSX, [`Menu.popup`](../modules/nsh-desktop.md) shows the system's:

```tsx tabs
import { Menu } from "nsh/desktop";

<View onContextMenu={(e) => Menu.popup(rowMenu(row), e.pagePosition)}>…</View>
```

```rust tabs
// The app's own menu, placed where the click was.
let menu_at = signal(None::<Point<Points>>);

view()
    .on_context_menu(move |e: &ContextMenuEvent| menu_at.set(Some(e.page_position)))
    .child(text(row.name.clone()))
```

| Prop | Rust | Type | Description |
|---|---|---|---|
| `onContextMenu` | `.on_context_menu(..)` | `(e: ContextMenuEvent) => void` | A context menu was asked for over the view or a view inside it. |

`ContextMenuEvent` has `position` in the view, `pagePosition` in its root view (where `Menu.popup` places a menu:
`Menu.popup(items, e.pagePosition)`), the `modifiers` and `pointerType`, the DOM's: `"mouse"`, `"pen"` or `"touch"`
for a pointer, `null` for the keyboard or a screen reader, whose positions are the view's bottom-start corner, so a
menu placed there opens below the view; in Rust `position`, `page_position`, `modifiers` and `pointer_type`
(`Option<PointerType>`). The nearest view that listens, from the one under the pointer outwards, hears it. A text input, or
selectable text with an edit menu (Windows, the GPUI backend, browsers), nearer than that view shows its own menu
instead. The platform decides this as the button goes down, from what is mounted, so the handler is told after the fact
and nothing has to be cancelled. A `disabled` view leaves the click to the nearest enabled listener around it. On
touchscreens, a long press opens menus: handle `onLongPress` with the same function.

Every component takes `onContextMenu` too (`<Button onContextMenu>`, `button().on_context_menu(..)`), with the same
`ContextMenuEvent` for its root. A component that shows a menu of its own there (a `ContextMenu` trigger) keeps the
event. `DataTable` and `Editor` have an `onContextMenu` of their own, which reports the row and column, or the
position in the text.

### Keyboard focus

On macOS, Windows, the web and Android, Tab moves the keyboard focus between its stops in tree order: the inputs, the views
that take presses, and every `focusable` view; on macOS and in `nsh test`, Tab passes over a disabled input and one
with `focusable={false}`, as it does over such views. Focus styles (`focus:`, `.focus(..)`) style the focused view, and
Return or Space presses it when it takes presses. A click presses a view without focusing it, so focus styles show
for keyboard focus only. On Android a pressable view is a hardware-keyboard stop, while a touch-mode tap focuses
only an explicit `focusable` view (or one a ref focused), so tapping a button leaves a field editing; at the first
and last stop Tab and Shift+Tab go to the embedding Android host instead of wrapping. On Android, while no view of the
app has the focus, as at launch and after a tap, the first arrow key moves it to the first stop on screen, and from
there the arrow keys move it in their direction; an embedding Android host keeps an arrow that moves its own focus or
scrolls it.

The view the focus reaches scrolls into view in the scroll views and lists around it. Tab walks every row of a list,
the rows not rendered yet included: the list renders the next row as the focus reaches it, and the focus leaves the
list after its last row.

Focus and presses are separate. A view that takes keys while it has the focus (a chart, a slider, a list that moves
its selection with the arrow keys) sets `focusable` and binds its keys while focused (`onFocus` / `onBlur` with
[`keymap`](../modules/nsh.md#keymap)); a press on it still reaches a pressable around it, such as a card that
opens a page.

A ref's `focus()` moves the keyboard focus to a stop as Tab does (its focus styles show and `onFocus` fires), say to
give it back to the trigger of a popup that closed, and `blur()` takes it off. A view that does not have the focus
keeps it where it is on `blur()`: an input editing elsewhere goes on editing. `Keyboard.dismiss()` ends any editing.

A view around the focus styles itself with `focus-within:` (`focusWithinStyle`, `.focus_within(..)`) while the focus
is on it or on any view inside it: a field's frame around the input that edits, a toolbar while one of its buttons has
the focus. The content of an `Overlay` is inside the view the overlay is in, wherever it shows, so a popup counts as
part of the view that holds its trigger. In Rust, a component hears the focus come into an element and leave it with
its ref's `on_focus_in(..)` and `on_focus_out(..)`: moving between views inside it is neither.

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `focusable` | `.focusable(..)` | `boolean` | `true` for views that take presses | Whether the view is a stop of Tab. `true` makes any view one, whether it takes presses or leaves them to the views around it; `false` leaves a pressable to the pointer (a backdrop that closes a popover, rows the arrow keys move between). On a component (`<Button focusable={false}>`, `button().focusable(false)`) it goes on the view the component draws as its root. |
| `onFocus` | `.on_focus(..)` | `() => void` | | Tab (or `focus()`) gave the view the keyboard focus. |
| `onBlur` | `.on_blur(..)` | `() => void` | | The keyboard focus left the view. |
| `onKeyDown` / `onKeyUp` | `.on_key_down(..)` / `.on_key_up(..)` | `(e: KeyEvent) => void` | | A hardware key went down on the focused view or inside it / came up on it. `KeyEvent` is `{ key, code, modifiers, repeat, defaultPrevented, timestamp, cancelled, isComposing }`; one event bubbles to the enabled listening ancestors within the native window ([hardware keys](./keyboard.md#hardware-keys-on-custom-views)). A focused native input reports only the keys it does not use (a function key, or Tab on a single-line input): it keeps the keys that edit it. |
| `onTextInput` | `.on_text_input(..)` | `(e: { text: string }) => void` | | Text an input method committed, or a key typed directly, into a focused view. Listening with `onTextInput` opts the view into input-method text while focused; nothing arrives while it composes. |
| `captureKeys` | `.capture_keys(..)` | `"none" \| "all" \| "text" \| readonly string[]` | `"none"` | Keys the view, or a focused descendant, consumes before native defaults: canonical keystrokes such as `["mod+k", "escape"]`. `defaultPrevented` reports the decision; app shortcuts take precedence and native inputs keep their editing keys ([hardware keys](./keyboard.md#hardware-keys-on-custom-views)). |

```tsx tabs
<View class="rounded-lg p-3 focus:bg-sky-100" onPress={open}>
  <Text>Open</Text>
</View>

{/* An overlay's backdrop: a click closes it, Tab goes past it to the content. */}
<View class="absolute inset-0" focusable={false} onPress={close} />

{/* A chart in a card: Tab stops at the chart, a click opens the card's page. */}
<View onPress={openPage}>
  <View
    class="h-40 focus:bg-sky-100"
    focusable
    onFocus={() => focused.set(true)}
    onBlur={() => focused.set(false)}
  />
</View>
```

```rust tabs
view()
    .rounded_lg()
    .p_3()
    .focus(|s| s.bg(rgb(0xe0f2fe)))
    .on_press(open)
    .child(text("Open"))

// An overlay's backdrop: a click closes it, Tab goes past it to the content.
view().absolute().inset_0().focusable(false).on_press(close)

// A chart in a card: Tab stops at the chart, a click opens the card's page.
view().on_press(open_page).child(
    view()
        .h(px(160.0))
        .focusable(true)
        .focus(|s| s.bg(rgb(0xe0f2fe)))
        .on_focus(move || focused.set(true))
        .on_blur(move || focused.set(false)),
)
```

### Layout and identity

| Prop | Rust | Type | Description |
|---|---|---|---|
| `onLayout` | `.on_layout(\|frame: &Bounds<Points>\| ..)` | `(e: { bounds: Bounds }) => void` | `bounds` is the view's frame relative to its parent, `{ origin, size }`, after each layout that changes it. |
| `ref` | `.element_ref(&handle)` | `ViewRef \| (node: ViewRef) => void` | The element's ref (see [ref methods](#ref-methods)): `ViewRef`, or the element's own type over it. `ref={el}` assigns a variable, `ref={fn}` calls a function. |
| `nativeID` | `.native_id(id)` | `string` | Names the view for others, e.g. the `InputAccessoryView` an input refers to. |
| `testID` | `.test_id(id)` | `string` | An identifier for UI tests (on Android, the view's resource id). |
| `copyText` | `.copy_text(text)` | `string` | On a view or image inside a text (an inline attachment): what copying the text gives in its place (an inline formula's source). Unset, the copy leaves it out. Nested text spans and elements outside a text ignore it. See [inline views](./text.md#inline-views-and-images). |
| `key` | `.key(key)` | `string` | The element's identity among its siblings. |

### The page's markup

On the web each view is an HTML element, the one its props say it is, so search engines and screen readers see the
page's headings, paragraphs, links and landmarks; its layout, styles and events stay the view's. The other platforms
draw the view as they always do.

| What the view is | Element on the web |
|---|---|
| `role="header"` with `accessibilityLevel` 1 to 6 (Rust `.role(AccessibilityRole::Header)`, `.accessibility_level(n)`) | `h1` … `h6` (`h2` without a level) |
| A [`Link`](./link.md) with an `href` | `a`, to the `href` |
| `web={{ element }}` (Rust `.web_element(WebElement::P)`) | The element it names: `"p"`, `"nav"`, `"header"`, `"footer"`, `"main"`, `"article"`, `"section"`, `"aside"`, `"ul"`, `"ol"`, `"li"`, `"strong"`, `"em"`, `"blockquote"`, `"figure"`, `"figcaption"`, `"time"`, `"address"`; it wins over the role |
| Anything else | `div` |

A link is the `Link`'s to press: a plain click is its `onOpen` (with `openWith="app"`, the app navigates as it always
does); crawlers follow the `href`, and a click with a modifier key or the middle button opens it as a browser link
does.

```tsx tabs
<Link href="/notes/q3-earnings" openWith="app" onOpen={() => nav.push({ name: "note", slug: "q3-earnings" })}>
  <Text role="header" accessibilityLevel={2}>Q3 earnings</Text>
  <Text web={{ element: "p" }}>Revenue grew 12%.</Text>
</Link>
```

```rust tabs
use nsh_base::{LinkOpenWith, link};
use nsh_core::{WebElement, prelude::*};

link()
    .href("/notes/q3-earnings")
    .open_with(LinkOpenWith::App)
    .on_open(move |_: &SharedString| routes.update(|r| r.push(Route::Note("q3-earnings".into()))))
    .child(text("Q3 earnings").role(AccessibilityRole::Header).accessibility_level(2))
    .child(text("Revenue grew 12%.").web_element(WebElement::P))
```

[The web](../docs/web.md#search-engines) shows a whole site built this way.

### Gestures driving animated values

These props bind a gesture to [native animated values](../modules/nsh.md#animation) that move on the UI thread, with no
work in the app's code per frame. See [touch and gestures](../docs/touch-and-gestures.md).

| Prop | Rust | Type | Description |
|---|---|---|---|
| `pan` | `.pan_values(Some(&x), Some(&y))` | `{ x?: AnimatedValue; y?: AnimatedValue }` | Drags drive these values (points). |
| `onPanStart` | `.on_pan_start(..)` | `(e: PanEvent) => void` | A drag started. |
| `onPanEnd` | `.on_pan_end(..)` | `(e: PanEvent) => void` | A drag ended, with the release velocity (e.g. to start a `decay`). |
| `pinch` | `.pinch_value(&scale)` | `{ scale?: AnimatedValue }` | Two-finger pinches drive `scale`. |
| `onPinchStart` / `onPinchEnd` | `.on_pinch_start(..)` / `.on_pinch_end(..)` | `(e: { scale: number; velocity: number }) => void` | A pinch started / ended. |
| `rotation` | `.rotation_value(&angle)` | `{ angle?: AnimatedValue }` | Two-finger rotations drive `angle` (degrees). |
| `onRotationStart` / `onRotationEnd` | `.on_rotation_start(..)` / `.on_rotation_end(..)` | `(e: { rotation: number; velocity: number }) => void` | A rotation started / ended. |

`PanEvent` is `{ cancelled, origin, translation, velocity, value? }` (in Rust `cancelled`, `origin`, `translation`,
`velocity_x`, `velocity_y`, `value_x`, `value_y`): whether the system cancelled the drag, where its finger went down
(in the surface, as a touch's page position), the translation since the start and the
velocity in points per second (`Point`s), and the bound values at that moment, `{ x?, y? }` for the axes `pan` binds
(a drag can grab a value mid-animation). A view's `panActivation` decides when its pan starts: past its offsets, one
`direction` only, or from a screen `edge` ([Touch and gestures](../docs/touch-and-gestures.md#one-way-or-from-a-screen-edge)).

### Raw touches and the responder system

For gestures the props above do not cover, every element takes the touch and responder props:
`onTouchStart`, `onTouchMove`, `onTouchEnd`, `onTouchCancel` (and their `…Capture` forms),
`onStartShouldSetResponder`, `onMoveShouldSetResponder` (and `…Capture`), `onResponderGrant`, `onResponderReject`,
`onResponderStart`, `onResponderMove`, `onResponderEnd`, `onResponderRelease`, `onResponderTerminate` and
`onResponderTerminationRequest`. Each handler gets a `GestureResponderEvent`
(`{ identifier, locationX, locationY, pageX, pageY, target, timestamp, touches, changedTouches, nativeEvent,
stopPropagation() }`); the `…ShouldSetResponder` handlers also get a `gestureState` (`dx`, `dy`, `vx`, `vy`, ...).
Returning `true` from `onResponderGrant` keeps native scroll views from taking the touches. `panActivation`
(`{ activeOffsetX, activeOffsetY, failOffsetX, failOffsetY }`) makes the view the responder only once the platform
activates its pan, so drags inside scroll views leave the other axis to them
([Touch and gestures](../docs/touch-and-gestures.md#pans-inside-scroll-views-panactivation)).
`PanResponder` in [`PanResponder`](../modules/nsh.md#panresponder) builds on them. In Rust, `.on_touch(..)` hears every touch
(`TouchEvent`), `.claim_touches(..)` decides when the view takes them, and `.on_responder_grant(..)`,
`.on_responder_move(..)`, `.on_responder_release(..)` and the others follow the responder.

### Accessibility

| Prop | Rust | Type | Description |
|---|---|---|---|
| `accessible` | `.accessible(..)` | `boolean` | The view is one element for assistive technologies; its children are not exposed separately. |
| `accessibilityLabel` | `.label(..)` | `string` | What screen readers read. Views without a label read their texts. |
| `accessibilityHint` | `.hint(..)` | `string` | What activating the element does. |
| `accessibilityDescription` | `.accessibility_description(..)` | `string` | More about the element than its name, read after it (a dialog's message). |
| `role` | `.role(AccessibilityRole::Button)` | `AccessibilityRole` | What the element is (`"button"`, `"header"`, `"link"`, `"switch"`, …). |
| `accessibilityState` | `.accessibility_state(..)` | `{ disabled?, selected?, checked?, busy?, expanded?, pressed?, current? }` | The state assistive technologies report (`checked` and `pressed` may be `"mixed"`; `current` is `true` or `"page"`, `"step"`, `"location"`, `"date"`, `"time"`). |
| `accessibilityLevel` | `.accessibility_level(..)` | `number` | The level of a heading (1 the top), the depth of a tree item (1 at the top). |
| `accessibilityActiveDescendant` | `.accessibility_active_descendant(..)` | `ViewRef \| null` | The item that is active inside the focused element: a combo box's highlighted option, a list's cursor row ([Accessibility](../docs/accessibility.md#the-active-item-of-a-focused-element)). |
| `accessibilityControls` | `.accessibility_controls(..)` | `ViewRef \| readonly ViewRef[] \| null` | The elements this control operates, such as the direct rows a disclosure expands. |
| `accessibilityDescribedBy` | `.accessibility_described_by(..)` | `ViewRef \| null` | The element whose text describes this one: a field's error line ([Accessibility](../docs/accessibility.md#an-element-that-describes-another)). |
| `accessibilityValue` | `.accessibility_value(..)` | `{ min?, max?, now?, text? }` | The value of a range or textual element. |
| `accessibilityElementsHidden` | | `boolean` | Hides the view and its subtree from assistive technologies. |
| `accessibilityLiveRegion` | `.accessibility_live_region(..)` | `"none" \| "polite" \| "assertive"` | How changes of the view are announced by themselves: TalkBack on Android, VoiceOver on macOS, the web's `aria-live`, a live region on Windows. |
| `importantForAccessibility` | | `"auto" \| "yes" \| "no" \| "no-hide-descendants"` | Whether the view is exposed. |
| `accessibilityActions` | | `{ name: string; label?: string }[]` | Custom actions offered to assistive technologies. |
| `onAccessibilityAction` | `.on_accessibility_action(..)` | `(e: { actionName: string }) => void` | The user invoked one of `accessibilityActions`. |

See [accessibility](../docs/accessibility.md).

### Platform-only props

Props that exist on one platform go in an object named after it in TSX, so the shared props stay the same everywhere.
Only the current platform's object is sent; the others are ignored. Rust builders take them as methods that apply on
their platform.

| Prop | Description |
|---|---|
| `ios={{…}}` | iOS and Mac Catalyst. `<Input>`, `Dialog` and `WebView` add their own keys. |
| `android={{…}}` | Android. Every element takes `ripple`, `elevation` and `accessibilityLiveRegion` (below). |
| `desktop={{…}}` | Desktop platforms and desktop browsers; ignored on mobile. Every element takes `windowDrag` (below). |
| `web={{…}}` | Browsers; ignored elsewhere. |

| `android` key | Rust | Type | Description |
|---|---|---|---|
| `ripple` | `.ripple(Ripple { .. })` | `{ color?, borderless?, radius?, foreground? }` | The material ripple while pressed. |
| `elevation` | `.elevation(px(2.0))` | `number` | The material shadow (points), from the view's shape. |
| `accessibilityLiveRegion` | | `"none" \| "polite" \| "assertive"` | The same announcements on Android; the plain `accessibilityLiveRegion` prop does it on the other platforms too. |

| `desktop` key | Rust | Type | Description |
|---|---|---|---|
| `windowDrag` | `.window_drag(..)` | `boolean` | Pressing the view drags the window, as its title bar would; `false` keeps a part of a draggable view clickable. See [a title bar of your own](../modules/nsh-desktop.md#a-title-bar-of-your-own). |
| `windowControl` | `.window_control(..)` | `"minimize" \| "maximize" \| "close"` | The view is that window button of a title bar the app draws: the platform carries out its press, and assistive technologies see the button. |
| `windowResize` | `.window_resize(..)` | `"top" \| "bottom" \| "left" \| "right" \| "topLeft" \| "topRight" \| "bottomLeft" \| "bottomRight"` | Pressing the view resizes a frameless window by that edge or corner. |

```tsx tabs
<View onPress={save} android={{ ripple: { color: "#00000022" }, elevation: 2 }} class="rounded-lg bg-white p-4">
  <Text>Save</Text>
</View>
```

```rust tabs
use nsh_core::Ripple;

view()
    .rounded_lg()
    .bg(white())
    .p_4()
    .elevation(px(2.0))
    .ripple(Ripple { color: Some(rgba(0x00000022).into()), ..Ripple::default() })
    .on_press(save)
    .child(text("Save"))
```

See [platform-specific code](../docs/platform-specific.md).

## Ref methods

In TSX, `ref` receives the element's ref, whose type is the element's own: `ViewRef` (`focus`, `blur`, `measure`) for
`View`, `Text`, `Image`, `Canvas`, `Overlay` and `Shader`, and a type over `ViewRef` with the element's methods for the
others: `InputRef` (`Input`), `ScrollRef` (`Scroll`), `ListRef` (`List`), `WebViewRef` (`WebView`), `VideoRef`
(`Video`) and `NativeComponentRef` (native components). In Rust, `element_ref()` makes an `ElementRef` handle that
`.element_ref(&handle)` attaches. Their methods send commands to the native view, in order with the changes made
before them in the same turn. Each element page says which apply to it. Type a ref variable with its element's own
type (`let field!: InputRef` for an `<Input>`): a variable typed `ViewRef` does not fit an element whose ref has methods
of its own.

| Method | Rust | Ref | Description |
|---|---|---|---|
| `focus()` / `blur()` | `focus()` / `blur()` | `ViewRef` | Focuses an `<Input>` (shows the keyboard), or gives a view that takes presses the keyboard focus / unfocuses. |
| `measure()` | `measure()` | `ViewRef` | [Where the view is](../docs/touch-and-gestures.md#where-a-view-is-measure). |
| `reveal({ vertical?, horizontal?, animated? })` | `reveal(options)` | `ViewRef` | [Scrolls the scroll views around the view](../docs/scrolling.md#revealing-a-view) so it shows. |
| `setSelection(start, end?)` | `set_selection(start, end)` | `InputRef` | Selects `start..end` in UTF-16 units; a caret without `end`. |
| `insertText(text)` | `insert_text(text)` | `InputRef` | Inserts `text` in place of the selection as the user's edit, one step of the undo history (iOS, macOS, Linux, the web, headless tests). |
| `scrollTo({ x?, y?, animated? })` | `scroll_to(point, animated)` | `ScrollRef`, `ListRef` | Scrolls to an offset. |
| `zoomTo({ scale, x?, y?, animated? })` | `zoom_to(scale, center, animated)` | `ScrollRef` (a zoomable `<Scroll>`) | Zooms to `scale` around a content point. |
| `scrollToOffset({ offset, animated? })` | `scroll_to_offset(offset, animated)` | `ListRef` | Scrolls to an offset along the list's axis. |
| `scrollToIndex({ index, animated?, viewPosition?, viewOffset? })` | `scroll_to_index(index, position, offset, animated)` | `ListRef` | Scrolls an item into view. |
| `scrollToEnd({ animated? })` | `scroll_to_end(animated)` | `ScrollRef`, `ListRef` | Scrolls to the end of the content. |
| `measureScrollPosition()` | `measure_scroll_position()` | `ListRef` | [Where the viewport starts among the rows](../docs/lists.md#keeping-a-reading-position). |
| `reload()`, `goBack()`, `goForward()`, `stopLoading()`, `injectJavaScript(script)`, `postMessage(data)` | `reload()`, `go_back()`, `go_forward()`, `stop_loading()`, `inject_java_script(..)`, `post_message(..)` | `WebViewRef` | Controls the page. |
| `seek(seconds)` | `seek(seconds)` | `VideoRef` | Jumps to a time. |
| `command(name, args?)` | `command(name, args)` | `NativeComponentRef` | Calls a command of a registered native component ([`nativeComponent`](../modules/nsh.md#nativecomponent-and-nativemodule)). |

```tsx tabs
import { type InputRef, View } from "nsh";
import { Input } from "nsh/base";

let input!: InputRef;
<View onPress={() => input.focus()}>
  <Input ref={input} placeholder="Tap the row to type" />
</View>;
```

```rust tabs
let field = element_ref();

view()
    .on_press(move || field.focus())
    .child(input().element_ref(&field).placeholder("Tap the row to type"))
```

## Why handlers never block the UI

The main thread never waits for the app's code. When the system needs an answer on the spot (may this text change, may
the back button pop, may this sheet close), NSH answers it natively from props set beforehand (`maxLength`,
`popOnBack`, `closeOnSwipe`, …), and the event reaches the app afterwards. This is why such behavior
is a prop, not a return value of a handler.
