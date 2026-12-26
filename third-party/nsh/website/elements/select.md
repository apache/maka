---
title: Select
description: "The Select component: one value chosen from a list of items, a popup at its trigger on desktops and a sheet on phones, with the keyboard, typeahead, search and sections, styled by the app."
group: base
demo: el-select
---

# Select

A select chooses one value from a list of items: a setting, a filter, a country, a time zone. The app's trigger
opens the list, presented as each device expects:

- On the desktops and in desktop browsers, a popup at least as wide as the trigger and as wide as the item with the
  longest title, up to the room on the screen, and as tall as its rows up to that room. A width in `popupClass` /
  `popupStyle` changes it: `max-w-*` caps how far it grows past the trigger, `w-0` keeps it as wide as the trigger,
  and `min-w-0` with a width makes it narrower. On
  macOS it opens with the selected row laid over the trigger, so the chosen title stays where it was, as the
  system's pop-up buttons do (shadcn/ui's `item-aligned` position); with nothing selected it opens below the
  trigger. On Windows, Linux and in browsers it opens below the trigger, as their drop-down lists do; `cover` chooses
  one way on every desktop. The keyboard moves through the items and chooses one.
- On phones and tablets, a sheet at the bottom of the screen over a backdrop.

`presentation` picks one of the two on any device, for a host whose conventions differ from the device's:
`"popover"` anchors the list at the trigger on phones and tablets too (a mobile web page that follows the web's
drop-down lists), `"sheet"` opens it as a sheet on the desktops too. `"auto"`, the default, is the way above.

The select owns the behavior: the value (the app's, or its own), the open state, the keyboard, typeahead, search,
sections, the highlighted row and what screen readers hear. The look is the app's: it styles the trigger, the popup,
the list, the rows, the sections' headers and the search field, or draws the rows itself.

```tsx tabs
import { Image, mount, signal, Text, View } from "nsh";
import { Select } from "nsh/base";
import { Window } from "nsh/desktop";
import chevronDown from "./icons/chevron-down.svg"; // Lucide chevron-down

const FRUITS = [
  { value: "apple", title: "Apple" },
  { value: "banana", title: "Banana" },
  { value: "blueberry", title: "Blueberry" },
  { value: "grapes", title: "Grapes", disabled: true },
  { value: "pineapple", title: "Pineapple" },
];

function App() {
  const fruit = signal<string | null>(null);
  const title = () => FRUITS.find((f) => f.value === fruit())?.title;
  return (
    <Select
      items={FRUITS}
      value={fruit()}
      onChange={({ value }) => fruit.set(value)}
      accessibilityLabel="Fruit"
      offset={4}
      popupClass="rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-md"
      backdropClass="bg-black/40"
      itemClass="rounded-md px-2 py-1.5 text-sm focus:bg-accent focus:text-accent-foreground disabled:opacity-50"
      trigger={
        <View class="h-9 w-48 flex-row items-center justify-between rounded-md border border-input px-3 hover:bg-accent active:bg-accent focus-visible:ring-2 focus-visible:ring-ring">
          <Text class={fruit() ? "text-foreground" : "text-muted-foreground"}>{title() ?? "Pick a fruit"}</Text>
          <Image src={chevronDown} class="size-4 tint-muted-foreground" />
        </View>
      }
    />
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::{SelectEntry, SelectItem, select, theme};
use nsh_core::prelude::*;

// Lucide chevron-down, in the crate's assets/icons.
const CHEVRON_DOWN: ImageAsset = asset!("icons/chevron-down.svg");

const FRUITS: [(&str, &str); 5] = [
    ("apple", "Apple"),
    ("banana", "Banana"),
    ("blueberry", "Blueberry"),
    ("grapes", "Grapes"),
    ("pineapple", "Pineapple"),
];

fn fruit_select() -> impl IntoElement {
    let fruit = signal(None::<SharedString>);
    let title = move || {
        let chosen = fruit.get();
        FRUITS
            .iter()
            .find(|(value, _)| Some(*value) == chosen.as_deref())
            .map_or("Pick a fruit", |(_, title)| *title)
            .to_string()
    };
    select()
        .items(
            FRUITS
                .iter()
                .map(|&(value, title)| SelectItem::new(value, title).disabled(value == "grapes"))
                .collect::<Vec<_>>(),
        )
        .value(move || fruit.get())
        .on_change(move |next: &Option<SharedString>| fruit.set(next.clone()))
        .accessibility_label("Fruit")
        .offset(px(4.0))
        .popup_style(|s| {
            s.p_1()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .text_color(move || theme().popover_foreground)
                .shadow_md()
        })
        .item_class("rounded-md focus:bg-accent selected:font-medium disabled:opacity-50")
        .trigger(
            view()
                .h_9()
                .w_48()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .rounded_md()
                .border_1()
                .border_color(move || theme().input)
                .hover(|s| s.bg(move || theme().accent))
                .child(text(title))
                .child(
                    image(CHEVRON_DOWN)
                        .size(px(16.0))
                        .tint_color(move || theme().muted_foreground),
                ),
        )
        .render_item(|item: &SelectEntry| {
            view()
                .flex_row()
                .items_center()
                .px_2()
                .py_1p5()
                .child(text(item.title.clone()).text_sm())
        })
}
```

`Select` comes from [`nsh/base`](../modules/nsh-base.md), the `nsh-base` crate in Rust. In Rust, `select()` makes one
with a setter per prop (`.items(..)`, `.value(..)`, `.item_style(..)`) and a listener per event (`.on_change(..)`);
`SelectItem::new(value, title)` makes an item, with `.keywords(..)`, `.disabled(..)` and `.group(..)`.

## Items

`items` is the list as data: each item has a `value` (unique among the items: what choosing it sets), a `title` (what
its row shows, what search and typeahead match and what screen readers say), and optionally `keywords` (more words
search matches, such as synonyms or an English name beside a translated title), `disabled` and a `group`. Adjacent items
of one `group` form a section under a header with that title:

```tsx
<Select
  items={[
    { value: "lisbon", title: "Lisbon", group: "Europe" },
    { value: "london", title: "London", group: "Europe" },
    { value: "tokyo", title: "Tokyo", group: "Asia" },
    { value: "seoul", title: "Seoul", group: "Asia", disabled: true },
  ]}
  groupClass="px-2 pb-1 pt-2 text-xs text-muted-foreground"
  trigger={trigger}
/>
```

The rows are a virtualized list in the popup's scroll view: a list of thousands of items makes only the rows in view,
and the popup scrolls when its rows are taller than the room it has.

## Value

With `value`, the app owns the chosen item: the select shows the item of that value and reports a choice with
`onChange({ value })`; the app sets `value` to follow it, or keeps its own. `value={null}` is nothing chosen. Left out, the
select keeps its own value, from `defaultValue` at first. `onChange` reports changes: choosing the chosen item again
closes the list.

`cleanable` adds a clear button while an item is chosen: a press clears the value, reported as `onChange({ value: null })`, and
the list stays closed. The button comes after the trigger in the select's view, not inside it, so a press on it never
opens the list; the app places it (over the trigger's end with `absolute`, where a chevron would be) and fills it:

```tsx
<Select
  items={fonts}
  value={font()}
  onChange={({ value }) => font.set(value)}
  cleanable
  clearButtonAccessibilityLabel="Clear the font"
  clearButtonClass="absolute right-2 top-2 size-5 items-center justify-center rounded-full hover:bg-accent"
  clearButton={<Text class="text-xs text-muted-foreground">✕</Text>}
  trigger={trigger}
/>
```

The trigger is the app's element, so it shows whatever the app wants for the chosen item: its title, an icon, a
placeholder while nothing is chosen. In TSX it is the element you pass: it is the combobox and takes the presses, the
keyboard focus, the expanded state and `disabled` itself, so its own `active:`, `focus:` and `disabled:` classes
follow the select, its own `onPress` runs too, and the list is placed against it and is as wide.

## Open state

Without `open`, the select keeps its own open state (from `defaultOpen`). With `open`, the app owns it and changes it
in `onOpenChange({ open, reason })`: `"triggerPress"` (a press of the trigger, or one of its keys), `"select"` (a choice),
`"pressOutside"`, `"backdropPress"`, `"cancel"` (Escape or back) or `"focus"` (Tab or Shift+Tab moving the keyboard focus on from the open list). `onOpen` and `onClose` tell when the list is
shown and gone (a sheet once it came in and once it went), `onCancel` that the user closed it without choosing.

## Entrance and exit

On the desktops the popup comes and goes with your transitions, as a [Popover](./popover.md#entrance-and-exit)'s:
`popupStartingClass` is its look in its first frame, and the `transition-*` classes of `popupClass` carry it to its own
look; `popupEndingClass` is its look once closed, which it keeps, taking no presses, while those transitions run, and
`onClose` follows. The keyboard focus is back on the trigger as it closes, unless the choice's `onChange` focused
another view (the next field of a form), which keeps it. Opened again on its way out, it returns to its look from where
it is. `popupStartingStyle` and `popupEndingStyle` do the same with inline styles. When the user asks for less motion it
appears and goes at once; the sheet of touch screens slides in and out on its own.

```tsx
<Select
  items={items}
  popupClass="rounded-lg bg-popover p-1 shadow-md transition-all duration-150 ease-out"
  popupStartingClass="opacity-0 -translate-y-1"
  popupEndingClass="opacity-0"
  trigger={<SelectTrigger />}
/>
```

## Search

`searchable` puts a search field above the items: typing filters them by title and `keywords`, ignoring case, and a
section with no match goes with its header. The highlight moves to the first match, the keys keep moving it while the
field has the keyboard, and Return chooses it. `empty` is what the list shows while nothing matches:

```tsx
<Select
  items={zones}
  searchable
  searchPlaceholder="Search time zones"
  searchAccessibilityLabel="Search time zones"
  searchClass="mx-1 mb-1 rounded-md border border-input px-2 py-1.5 text-sm"
  empty={<Text class="px-2 py-6 text-center text-sm text-muted-foreground">No time zone found</Text>}
  trigger={trigger}
/>
```

On the desktops the search field takes the keyboard as the list opens; on touch screens the keyboard comes up when
the field is pressed.

The query is the field's own, starting each opening from `defaultQuery` (else empty), or the app's with `query`:
`onQueryChange({ query })` reports what is typed in the field, and the app sets `query` to follow it. A query the app
owns stays from one opening to the next until the app changes it, and the rows `renderItem` draws can mark the match.
This select clears its query once the list is gone (`onClose`), so the list leaves with the rows it showed; clear it
there rather than in `onOpen`, where the query changes after the list opened and, as a typed one would, moves the
highlight to its first match:

```tsx
const query = signal("");
// The title around the query's first match: before, the match, after.
const split = (title: string, q: string) => {
  const at = q ? title.toLowerCase().indexOf(q.toLowerCase()) : -1;
  if (at < 0) return [title, "", ""];
  return [title.slice(0, at), title.slice(at, at + q.length), title.slice(at + q.length)];
};

<Select
  items={zones}
  searchable
  query={query()}
  onQueryChange={({ query: q }) => query.set(q)}
  onClose={() => query.set("")}
  renderItem={(item) => {
    const parts = computed(() => split(item.title, query()));
    return (
      <Text class="px-2 py-1.5 text-sm">
        {parts()[0]}
        <Text class="font-semibold">{parts()[1]}</Text>
        {parts()[2]}
      </Text>
    );
  }}
  trigger={trigger}
/>
```

Without `searchable` there is no field, and no query filters the items.

## Header

`header` is the app's element above the search field and the rows: a title that says what the choice is about, on
the sheet of touch screens above all, which covers the trigger. It stays in place while the rows scroll. Keep it to
content that is read: on the desktops the keyboard stays with the list, where Tab closes it.

```tsx
<Select
  items={cities}
  header={<Text class="px-4 pb-2 pt-4 text-base font-semibold" role="header">City</Text>}
  trigger={trigger}
/>
```

## Rows the app draws

`itemClass` styles each item's row, which shows the item's title until `renderItem` draws it: `focus:` applies to the highlighted row (where the
keys or the pointer are), `selected:` to the chosen one and `disabled:` to a disabled one. To draw a row, give
`renderItem`: it gets what the item is ([`SelectEntry`](#types)) and returns the row's content, for the rows in view.
It never gets the row's state: with `group` in `itemClass`, the content follows the row's states with `group-focus:`,
`group-selected:` and `group-disabled:` classes, so the drawing is made once per item and a move of the highlight or a
choice draws nothing again. `renderGroup` draws a section's header the same way:

```tsx
<Select
  items={fonts}
  itemClass="group rounded-md focus:bg-accent disabled:opacity-50"
  renderItem={(item) => (
    <View class="flex-row items-center gap-2 px-2 py-1.5">
      <Text class="flex-1 text-sm" style={{ fontFamily: item.value }}>{item.title}</Text>
      <Text class="w-4 text-right text-sm opacity-0 group-selected:opacity-100">✓</Text>
    </View>
  )}
  renderGroup={(group) => <Text class="px-2 pt-2 text-xs font-medium text-muted-foreground">{group.title}</Text>}
  trigger={trigger}
/>
```

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `items` | `.items(..)` | `SelectItem[]` | `[]` | The items, in order. |
| `value` | `.value(..)` | `string \| null` | none | The chosen item's `value`, owned by the app; `null` for none. Left out, the select keeps its own. |
| `defaultValue` | `.default_value(..)` | `string` | none | The value at first, without `value`. |
| `open` | `.open(..)` | `boolean` | none | Open, owned by the app. |
| `defaultOpen` | `.default_open(..)` | `boolean` | `false` | Open at first, without `open`. |
| `placeholder` | `.placeholder(..)` | `string` | none | What the trigger says while no item is chosen: shown by a terminal's trigger without `trigger`, and heard by screen readers as its value. |
| `searchable` | `.searchable(..)` | `boolean` | `false` | A search field above the items filters them by title and `keywords`. |
| `searchPlaceholder` | `.search_placeholder(..)` | `string` | none | The search field's placeholder. |
| `searchAccessibilityLabel` | `.search_accessibility_label(..)` | `string` | none | What screen readers call the search field: what it searches. |
| `searchTestID` | `.search_test_id(..)` | `string` | none | The id UI tests find the search field by (`id:` in `nsh/test`), as `testID` names the select's own view. |
| `query` | `.query(..)` | `string` | none | The search's query, owned by the app (with `searchable`). |
| `defaultQuery` | `.default_query(..)` | `string` | none | The query each opening starts with, without `query`. |
| `cleanable` | `.cleanable(..)` | `boolean` | `false` | A clear button while an item is chosen; a press clears the value (`onChange({ value: null })`). |
| `disabled` | `.disabled(..)` | `boolean` | `false` | It stays closed: the trigger takes no presses and no keyboard focus, and `disabled:` styles apply to it. |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | none | What screen readers call it: what the choice is about. |
| `accessibilityDescribedBy` | `.accessibility_described_by(..)` | `ViewRef \| null` | none | The element whose text describes it (its error or help line), read on the trigger after its name each time it is focused. As a view's `accessibilityDescribedBy`. |
| `presentation` | `.presentation(..)` | `"auto" \| "popover" \| "sheet"` | `"auto"` | How the list presents itself: `"auto"` a popup on the desktops and a sheet on phones and tablets, `"popover"` always a popup at the trigger, `"sheet"` always a sheet at the bottom over a backdrop, as [Menu](./menu.md)'s. A change while it is open applies at its next opening. |
| `placement` | `.placement(..)` | `"top" \| "bottom" \| "left" \| "right"` | `"bottom"` | As a popup: the side of the trigger the list goes on, the other side when only that one has room. |
| `align` | `.align(..)` | `"start" \| "center" \| "end"` | `"start"` | Desktops: how it lines up with the trigger. |
| `offset` | `.offset(..)` | `number` | `0` | Desktops: the gap between the trigger and the list. |
| `margin` | `.margin(..)` | `number` | `0` | Desktops: the distance it keeps from the edges of the safe area. |
| `cover` | `.cover(..)` | `boolean` | `true` on macOS, `false` elsewhere | Desktops: the list opens with the chosen row over the trigger (`true`) or on the `placement` side of it (`false`), so a select can open the same way on every desktop. With nothing chosen it opens on the side. |
| `popupClass`, `popupStyle` | `.popup_class(..)`, `.popup_style(..)` | `string`, `StyleProp<ViewStyle>` | none | The popup (desktops) or the sheet (touch screens) the list is in. |
| `popupStartingClass`, `popupStartingStyle` | `.popup_starting_class(..)`, `.popup_starting_style(..)` | `string`, `StyleProp<ViewStyle>` | none | Desktops: the popup's look in its first frame, over its own: its transitions run from it. |
| `popupEndingClass`, `popupEndingStyle` | `.popup_ending_class(..)`, `.popup_ending_style(..)` | `string`, `StyleProp<ViewStyle>` | none | Desktops: the popup's look once closed, over its own: it stays while its transitions run. |
| `popupMacos`, `popupWindows` | `.popup_macos(..)`, `.popup_windows(..)` | `MacOSProps`, `WindowsProps` | none | The view props of that platform for the popup (or the sheet), as a view's `macos` / `windows` take: `backdrop` gives it the system's material, `{ material: "menu", blending: "behindWindow" }` on macOS, `{ material: "blur" }` on Windows 11. Give the popup a translucent background, or none, for it to show. |
| `backdropClass`, `backdropStyle` | `.backdrop_class(..)`, `.backdrop_style(..)` | `string`, `StyleProp<ViewStyle>` | none | As a sheet: the backdrop behind it. |
| `listClass`, `listStyle` | `.list_class(..)`, `.list_style(..)` | `string`, `StyleProp<ViewStyle>` | none | The list, the scroll view of the rows. |
| `itemClass`, `itemStyle` | `.item_class(..)`, `.item_style(..)` | `string`, `StyleProp<TextStyle>` | none | Each item's row, its text styles inherited by its title: `focus:` while highlighted, `selected:` while chosen, `disabled:` while it cannot be. |
| `groupClass`, `groupStyle` | `.group_class(..)`, `.group_style(..)` | `string`, `StyleProp<ViewStyle>` | none | Each section's header. |
| `searchClass`, `searchStyle` | `.search_class(..)`, `.search_style(..)` | `string`, `StyleProp<InputStyle>` | none | The search field: its box and its text (`color`, `fontSize`, `placeholderColor`). |
| `clearButtonClass`, `clearButtonStyle` | `.clear_button_class(..)`, `.clear_button_style(..)` | `string`, `StyleProp<ViewStyle>` | none | The clear button (`cleanable`); `disabled:` with the select. |
| `clearButton` | `.clear_button(..)` | `JSX.Element` | none | The content of the clear button: a cross, an icon. |
| `clearButtonAccessibilityLabel` | `.clear_button_accessibility_label(..)` | `string` | none | What screen readers call the clear button. |
| `trigger` | `.trigger(..)` | `JSX.Element` | none | What opens the list when pressed; the list is placed against it. |
| `header` | `.header(..)` | `JSX.Element` | none | What the popup or sheet shows above the search field and the rows: a title. |
| `empty` | `.empty(..)` | `JSX.Element` | none | What the list shows while no item does (a search with no match). |
| `renderItem` | `.render_item(..)` | `(item: SelectEntry) => JSX.Element` | none | An item's row, drawn by the app from what the item is (its states are the row's classes); the item's title otherwise. |
| `renderGroup` | `.render_group(..)` | `(group: SelectGroup) => JSX.Element` | none | A section's header, drawn by the app; its title otherwise. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | none | The view around the trigger. |

## Events

| Event | Rust | Description |
|---|---|---|
| `onChange` | `.on_change(\|value\| ..)` | The user chose another item (a press, Return or Space, typeahead on the trigger): its `value`; `null` when the clear button cleared it. Set `value` to follow it. |
| `onQueryChange` | `.on_query_change(\|query\| ..)` | The user typed in the search field: `{ query }`. Set `query` to follow it. |
| `onOpenChange` | `.on_open_change(\|e\| ..)` | The list opened or closed, with why. Set `open` to follow it. |
| `onOpen` | `.on_open(\|\| ..)` | The list is shown; as a sheet, once it came in. |
| `onClose` | `.on_close(\|\| ..)` | The list is gone; as a sheet, once it went. Also when the app closed it. |
| `onPosition` | `.on_position(\|e\| ..)` | As a popup: the popup was placed: `placement` (the side it went on), `bounds` (its frame), `available` (the room on that side). |
| `onCancel` | `.on_cancel(\|\| ..)` | The user closed the list without choosing (Escape or back, a press outside or on the backdrop). |

They come in this order: `onChange` for a choice, or `onCancel` for a close without one, then `onOpenChange`, then
`onOpen` or `onClose` once the list is shown or gone.

<a id="types"></a>

## Types

| Type | Members | Description |
|---|---|---|
| `SelectItem` | `value: string`, `title: string`, `keywords?: string[]`, `disabled?: boolean`, `group?: string` | An item of `items`. |
| `SelectEntry` | `value`, `title`, `disabled`, `group?` (the item's), `index: number` | What `renderItem` gets: the item and its index among the `items`, never its state (the row's `focus:`, `selected:` and `disabled:`). |
| `SelectGroup` | `title: string` | What `renderGroup` gets: the section's `group`. |

In Rust they are `nsh_base::SelectItem`, `SelectEntry` and `SelectGroup`; `value` is a `SelectValue`
(`Controlled(Some(..))` for a value, `Controlled(None)` for `null`), which `.value(..)` makes from an
`Option<SharedString>` or a string.

## Parts

| Part | Where | Styled with |
|---|---|---|
| The trigger | the select's view | the app's own element (`trigger`) |
| The clear button | the select's view, after the trigger (`cleanable`, while an item is chosen) | `clearButtonClass`, `clearButtonStyle`; its content `clearButton` |
| The popup or sheet | over everything, at the trigger (desktops) or at the bottom (touch screens) | `popupClass`, `popupStyle` |
| The backdrop | behind the sheet (touch screens) | `backdropClass`, `backdropStyle` |
| The header | the popup, first (`header`) | the app's own element |
| The search field | the popup, after the header (`searchable`) | `searchClass`, `searchStyle`, `searchPlaceholder`, `searchAccessibilityLabel`, `searchTestID` |
| The list | the popup, after the search field | `listClass`, `listStyle` |
| A section's header | the list, before its items | `groupClass`, `groupStyle`, `renderGroup` |
| An item's row | the list | `itemClass`, `itemStyle`, `renderItem` (`group-focus:`, `group-selected:`, `group-disabled:` inside, under `group` in `itemClass`) |
| The empty state | the popup, while no item shows | its own element (`empty`) |

The popup is a column: its height follows the header, the search field and the rows, and the list scrolls within it.
Left to itself, the popup is held to the room on its side of the trigger: it opens on the side where it fits whole (with
neither, the side with more room) and is never taller than that room. A `max-h-*` on `popupClass` caps it instead:
the popup is at most that high on either side and chooses its side at that height, but no longer keeps to the room,
so keep the cap short of what a small window leaves.

## Keyboard

On the desktops, Tab reaches the trigger of a select that is not `disabled`. With the list closed, Down, Up, Return
and Space open it on the chosen item (with none chosen, Up on the last enabled item and the others on the first), and
letters and digits choose the item whose title starts with what was typed, as a native select does; a capital counts
as its letter, and Space between letters typed in quick succession goes on them (`new z`) instead of opening the list.
With the list open:

| Key | Action |
|---|---|
| Down, Up | The next or previous enabled item, around the ends. |
| Home, End | The first or last enabled item (the search field's own while it has the keyboard). |
| Page Down, Page Up | A page of rows on, or back. |
| Return | Chooses the highlighted item and closes the list. |
| Space | Chooses the highlighted item (without a search field); while letters are being typed, goes on them instead. |
| Letters, digits | The next item whose title starts with what was typed in the last second (without a search field). |
| Escape | Closes the list without choosing. |
| Tab, Shift+Tab | Closes the list (`reason: "focus"`) and moves the focus to the next or previous control. |

Once the list closes, the keyboard focus returns to the trigger, unless a press outside, Tab or the choice's `onChange`
took it elsewhere. On macOS and iOS, a list a pointer opened gives the focus back where it was before it opened instead: a
press leaves the focus where it is there, as AppKit and UIKit do, so the trigger never had it, and Space and Return go on to your app's
shortcuts rather than opening the list again. The pointer highlights the row it moves over, and the highlight leaves with the pointer; a highlight the keys gave stays. The highlighted row is revealed as the keys move to it.

## On each device

| | Desktops and desktop browsers | Phones and tablets |
| --- | --- | --- |
| The list | a popup over the trigger with the selected row on it on macOS (below it while none is), below the trigger on Windows, Linux and in browsers (`cover` chooses), at least as wide as the trigger and as wide as the item with the longest title unless `popupStyle` / `popupClass` sets a width, as tall as its rows up to the room on the screen | a sheet at the bottom over a backdrop, as tall as its rows up to the status bar |
| Closing it | a choice, Escape, a press outside (which goes on to what is under the pointer) | a choice, the backdrop, the Android back button |
| Search | the field takes the keyboard as the list opens | the keyboard comes up when the field is pressed |
| A choice | the press going down chooses, so the search field keeps the keyboard | a tap |

`popupClass` styles the popup on desktops and the sheet on phones; a style that differs between them can compare
`platform.idiom` (`nsh/device`) with `"desktop"`.

## Accessibility

- The trigger is a combobox for screen readers: its label is `accessibilityLabel`, its value the chosen item's title
  (the `placeholder` while none is chosen), and it says whether the list is expanded. `disabled` dims it.
- The clear button is a button named by `clearButtonAccessibilityLabel`; it is no stop of Tab.
- The search field is a text field named by `searchAccessibilityLabel`; its placeholder is a hint shown while it is
  empty.
- The list is a listbox and each row an option, named by its title; the chosen option is selected and a disabled one
  dimmed. Sections' headers are headers.
- As the keys move the highlight, the screen reader's focus moves to the highlighted row; while the search field has
  the keyboard, the highlighted item's title is announced instead, so typing goes on.

See [Accessibility](../docs/accessibility.md) for labels, roles and announcements in general.
