---
title: nsh/mobile
description: "What iOS and Android have: TabBar, the system's tab bar, Haptics, AppSettings, the app's page in the system's settings, InputAccessoryView on iOS, BackHandler on Android, and isAvailable."
order: 12.2
---

# nsh/mobile

`nsh/mobile` holds the components and APIs that exist only on iOS and Android. TSX imports `nsh/mobile`. Rust code uses `nsh_core::mobile` and `nsh_core::prelude`.

| API | What it is | Platforms |
|---|---|---|
| `TabBar` | The system's tab bar | iOS, Android |
| [`Haptics`](#haptics) | The device's haptic feedback | iOS, Android, macOS |
| [`AppSettings`](#appsettings) | The app's page in the system's settings | iOS, Android |
| [`InputAccessoryView`](#inputaccessoryview) | A bar over the keyboard | iOS |
| [`BackHandler`](#backhandler) | The back button | Android |

You can import the module on every platform, so one bundle runs everywhere. On other platforms its components take no room and its calls return at once. `isAvailable` tells you whether you are on iOS or Android, and `platform.os` from `nsh` tells you which. Desktop APIs are in [nsh/desktop](./nsh-desktop.md).

```tsx tabs
import {
  AppSettings,
  BackHandler,
  Haptics,
  InputAccessoryView,
  isAvailable,
  TabBar,
} from "nsh/mobile";
import type { TabBarItem, TabBarProps } from "nsh/mobile";
```

```rust tabs
use nsh_core::mobile::{TabBarItem, tab_bar};
```

## Scope

This module exposes capabilities specific to mobile platforms, such as the system tab bar for top-level app navigation. Common controls belong to [`nsh/base`](./nsh-base.md): its [Switch](../elements/switch.md), for example, shares behavior and API across phones, desktops and the web, with the track, thumb and state styles supplied by the app. `TabBar` serves mobile app navigation; `Tabs` serves tabbed content across platforms. Only capabilities with mobile-specific interaction semantics belong here. A system appearance, size or animation alone does not change a common control’s shared role. This distinction guides which capabilities belong here ([Goals and design principles](../docs/goals.md)).

The system's own segmented control, switch and date and time picker are in the [nsh-system-controls](https://github.com/native-shell/nsh-system-controls) [nshm](../docs/nshm.md): add it with `nsh add nsh-system-controls` and import `SegmentedControl`, `Switch` and `DateTimePicker` from `"nsh-system-controls"` instead of `"nsh/mobile"`. For a control in the app's look on every platform, use `nsh/base`'s [ToggleGroup](../elements/toggle.md) or [RadioGroup](../elements/radio.md), [Switch](../elements/switch.md), and [DatePicker](../elements/date-picker.md) or [TimeField](../elements/time-field.md).

## isAvailable

```ts
const isAvailable: boolean;
```

`true` on iOS, the iOS simulator, Mac Catalyst and Android; `false` elsewhere. Rust:
`matches!(os(), Os::Ios | Os::Android)`. A Mac has no settings page of the app's own, so on Mac Catalyst `isAvailable`
is `true` while [`AppSettings.available()`](#appsettings) is `false`.

## TabBar

A tab bar switches between the top-level sections of an app: records and stats, inbox and settings. `TabBar` is the
system's own bar, so it looks and behaves as the system's apps do: `UITabBar` on iOS and iPadOS (Liquid Glass and its
selection on iOS 26), Material 3 Expressive's navigation bar on Android, light and dark. The app gives the
tabs (`items`), says which one is selected (`selectedIndex`), hears the user's choice (`onChange`), places the bar with
its `class` and `style`, and shows the selected section's content itself. For tabs inside a page, and on every
platform, use `nsh/base`'s [Tabs](../elements/tabs.md).

```tsx tabs
import { mount, signal, Text, View } from "nsh";
import { TabBar } from "nsh/mobile";
import { platform } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const section = signal(0);
  return (
    <View class="flex-1">
      <Text>{section() === 0 ? "Records" : "Stats"}</Text>
      <TabBar
        items={[
          { title: "Records", icon: platform.select({ ios: "list.bullet", android: "ic_records" }) },
          { title: "Stats", icon: platform.select({ ios: "chart.bar", android: "ic_stats" }) },
        ]}
        selectedIndex={section()}
        onChange={({ index }) => section.set(index)}
        class="absolute inset-x-0 bottom-0"
      />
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
use nsh_core::{
    mobile::{TabBarItem, tab_bar},
    prelude::*,
};

fn sections() -> impl IntoElement {
    let section = signal(0u32);
    view()
        .flex_1()
        .child(text(move || match section.get() {
            0 => "Records",
            _ => "Stats",
        }))
        .child(
            tab_bar()
                .items(vec![
                    TabBarItem::new("Records").icon("list.bullet"),
                    TabBarItem::new("Stats").icon("chart.bar"),
                ])
                .selected_index(section)
                .on_change(move |index: &u32| section.set(*index))
                .absolute()
                .left_0()
                .right_0()
                .bottom_0(),
        )
}
```

`TabBar` comes from `nsh/mobile`, `nsh_core::mobile` in Rust. The selection is the app's: a
tap reports `onChange` with the tab's index (`{ index }`), the bar shows the choice at once, as the system's does, and the app shows
that section and passes the index back as `selectedIndex`. Its height is the system's where the style leaves it open.
A bar out of sight — `hidden`, or a pushed page's `hidesBottomBarWhenPushed` — takes no touches: a press in the
strip it leaves reaches the views below, so a control the app draws there (a floating action bar) works.
In Rust, `tab_bar()` makes one, with a setter per prop (`.items(..)`, `.selected_index(..)`), a listener per event
(`.on_change(..)`) and the typed style methods; `TabBarItem::new(title).icon(name).selected_icon(name).badge(text)` makes a tab.

### Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `items` | `.items(..)` | `TabBarItem[]` | `[]` | The tabs, in order. |
| `selectedIndex` | `.selected_index(..)` | `number` | `0` | The selected tab, by index; an index past the tabs selects none. |
| `hidden` | `.hidden(..)` | `boolean` | `false` | iOS and Android: hides the bar without a transition. The app owns this value across pushes and pops; on iOS it shows when both this prop and the visible stack’s `hidesBottomBarWhenPushed` request are false. Out of sight, it takes no touches. |
| `labelVisibility` | `.label_visibility(..)` | `"visible" \| "hidden"` | `"visible"` | Whether each tab's label (its `title`) shows under its icon. `"hidden"` shows the icons alone, each centered in its tab, for a bar whose icons say enough on their own. The bar keeps its height, and each tab's title is still what VoiceOver and TalkBack say for it. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | none | Where the bar is: its position and size. Its look is the system's, with the selected tab in the theme's `primary`. On Android a background color (`bg-*`, `backgroundColor`) is the bar's color: give it the color of the page shown, and it changes with it. |
| `testID` | `.test_id(..)` | `string` | none | Finds the bar in tests and `nsh test --trace`. |

#### TabBarItem

| Field | Rust | Type | Description |
|---|---|---|---|
| `title` | `TabBarItem::new(title)` | `string` | The tab's title, which screen readers say. |
| `icon` | `.icon(name)`, `.icon(TabIcon::svg(markup))` | `string \| TabIcon` | The tab's icon. A string is the platform's name for it: an [SF Symbol](https://developer.apple.com/sf-symbols/) on iOS (`"house"`), a drawable of the app on Android (`android/res/drawable/home.xml` next to `nsh.json` is `"home"`, `"android:ic_menu_search"` the system's). `nsh package --target android` compiles `android/res/` into the APK, laid out as a Gradle module's `src/main/res/` (vector drawables, PNGs per density); the `nsh run` development host has only the system's. `platform.select` picks one per platform. `<Icon svg={markup} />` is an SVG document, the same on both platforms (see below); `<Icon symbol="house" />` is the same as `"house"`. |
| `selectedIcon` | `.selected_icon(name)`, `.selected_icon(TabIcon::svg(markup))` | `string \| TabIcon` | The tab's icon while it is selected, written as `icon` is: a filled form of an outlined icon, for example. The bar swaps the two itself as the selection moves, so `items` stays the same. Left out (the default), `icon` shows in both states. A tab with only `selectedIcon` shows no icon until it is selected. |
| `badge` | `.badge(text)` | `string` | The tab's badge: a text such as `"3"` or `"New"`, or `""` for a badge with no text, a small dot by the icon; left out (the default), none. In the system's badge look; screen readers say it with the tab's title: its text, or for `""` the dot (VoiceOver reads it as a symbol; on Android the system's "New notification", in the device's language). |

`Icon` describes a tab's icon: a platform symbol (`symbol`) or an SVG document (`svg`). The bar fits an SVG into its icon slot at the display scale (24 pt on iOS, 24 dp on Android) and tints it through its alpha for the tab's selection and appearance, as it does symbols. `Icon` takes no size or color: the bar decides both. It is only a tab's icon and renders nothing elsewhere.

Pass both `svg` and `symbol` to show the named icon while the SVG loads or if it cannot be drawn. Rust uses `TabIcon::svg_with_fallback(markup, symbol)`.

```tsx
import { Icon, TabBar } from "nsh/mobile";

const library =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 4h4v16H4zM10 4h4v16h-4zM16 4h4v16h-4z"/></svg>';

<TabBar items={[
  { title: "Library", icon: <Icon svg={library} /> },
  { title: "Search", icon: "magnifyingglass" },
]} />
```

In Rust, `TabIcon::svg(include_str!("library.svg"))` is an SVG icon, and a name (`.icon("house")`, or `TabIcon::symbol("house")`) a symbol:

```rust
use nsh_core::mobile::{TabBarItem, TabIcon};

let items = vec![
    TabBarItem::new("Library").icon(TabIcon::svg(include_str!("library.svg"))),
    TabBarItem::new("Search").icon("magnifyingglass"),
];
```

Give a tab a `selectedIcon` to show another icon while it is selected, iOS's `selectedImage` and Android's selected state. Pass it instead of changing `icon` by `selectedIndex`: the bar keeps both icons and switches them with its own selection animation.

```tsx
const libraryFilled =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M3 3h18v18H3z"/></svg>';

<TabBar
  items={[
    { title: "Home", icon: "house", selectedIcon: "house.fill" },
    { title: "Library", icon: <Icon svg={library} />, selectedIcon: <Icon svg={libraryFilled} /> },
  ]}
  selectedIndex={selected()}
  onChange={({ index }) => selected.set(index)}
/>
```

While a selected SVG is being drawn, the tab shows its `symbol`, else `icon`.

The bar keeps the drawn SVG icons while the tabs change, so a new badge or title does not draw them again.

### Events

| Event | Rust | Description |
|---|---|---|
| `onChange` | `.on_change(\|index: &u32\| ..)` | The user chose a tab: `{ index }`, its index. The bar shows the choice at once; the app shows the tab's content and sets `selectedIndex`. |

### Platform notes

- **iOS and Mac Catalyst**: `UITabBar`, with the system's appearance for the iOS version: the floating Liquid Glass
  bar and its selection on iOS 26. The theme's `primary` is the bar's `tintColor`, the selected
  tab's color; the other tabs keep the system's. A badge is the item's `badgeValue`: a text in full, `""` a
  small dot in the badge's red, where the system puts badges, as small as Android's. The bar keeps the system's material; a background color
  on the element is drawn behind it, as any element's, so a color meant for Android's bar goes under `android:`
  (`android:bg-…`).
- **Android**: Material 3 Expressive's short navigation bar (64 dp, taller when a larger text size needs it), made
  of the platform's views: an icon in its active indicator over each label, a ripple on press, light or dark as the
  app's appearance. The bar's color is the element's background color (`class`, `style`), which an app sets to the
  color of the page shown: it changes at once when the page does, light and dark. Without one it is the theme's
  `background`, then the system's dynamic colors on Android 12 and later and Material's baseline colors before. The
  bar is always opaque: a translucent color is blended over the one it replaces, and a transparent theme
  `background` leaves the system's. Out of sight (`hidden`, `hidesBottomBarWhenPushed`) the bar takes the element's
  look with it once it has slid out, so the strip it leaves shows the page below. At the bottom of the window it reaches under the navigation bar, taller by its inset, as Material's does, and the navigation bar shows the tab bar's color
  with three-button navigation as with gestures. The bar tints both SVGs and drawables using their alpha. The selected tab's icon and label
  take the theme's `primary`, over an active indicator of it at 12% opacity; the other tabs keep the system's. A badge
  is Material 3's: `""` the small badge (a dot) at the icon's corner, a text the large badge from the icon's middle,
  in its error colors, ending in an ellipsis past the active indicator. The large badge holds a short text, a count
  or a word of up to four characters, as Material's does: a longer one is cut (`"Updated"` shows as "Up…"), where iOS
  shows it whole. TalkBack says `""` as the system's "New notification".
- **Desktops (macOS, Windows, Linux, GPUI) and the web**: the sections show with [Tabs](../elements/tabs.md), in the app's
  look. `TabBar` takes no room there, so one layout holds both, picked by `platform.os`
  ([`nsh`'s device API](./nsh.md#device)).

## InputAccessoryView

On iOS and Mac Catalyst; on Android it is an empty hidden view.

```ts
function InputAccessoryView(props: InputAccessoryViewProps): JSX.Element;

interface InputAccessoryViewProps {
  nativeID: string;
  style?: StyleProp<ViewStyle>;
  class?: string;
  children?: JSX.Element;
}
```

A bar over the keyboard (UIKit's `inputAccessoryView`), shown while an input whose `ios={{ inputAccessoryViewID }}` matches its `nativeID` has focus. Rust: `input_accessory_view(native_id)`, shown for the inputs whose `.input_accessory(native_id)` matches. It is as wide as the window and as tall as its content, and moves with the keyboard natively.

| Prop | Type | Rust | Description |
|---|---|---|---|
| `nativeID` | `string` | `input_accessory_view(native_id)` | Inputs with this `inputAccessoryViewID` show the bar. |
| `style` | `StyleProp<ViewStyle>` | `Styled` methods (`.bg(…)`) | The bar's style (its background, for example). |
| `class` | `string` | | Tailwind classes. |
| `children` | `JSX.Element` | `.child(…)` | The bar's content. |

It renders nothing where it is placed in the tree, and nothing at all on Android, so you can place it next to the input it belongs to.

```tsx tabs
import { type InputRef, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { InputAccessoryView } from "nsh/mobile";

function Note() {
  const text = signal("");
  let input: InputRef | undefined;
  return (
    <View>
      <Input
        ref={(n) => (input = n)}
        value={text()}
        onChange={({ value }) => text.set(value)}
        placeholder="Write a note"
        ios={{ inputAccessoryViewID: "note-bar" }}
      />
      <InputAccessoryView nativeID="note-bar" style={{ backgroundColor: "#f1f5f9" }}>
        <View style={{ flexDirection: "row", alignItems: "center", padding: 10 }}>
          <Text style={{ flex: 1, color: "#64748b" }}>{text().length} characters</Text>
          <Text onPress={() => input?.blur()} style={{ fontWeight: "600" }}>Done</Text>
        </View>
      </InputAccessoryView>
    </View>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

#[component]
fn Note() -> impl IntoElement {
    let note = signal(String::new());
    let field = element_ref();
    view()
        .child(
            input()
                .element_ref(&field)
                .value(note)
                .on_change(move |value: &str| note.set(value.to_string()))
                .placeholder("Write a note")
                .input_accessory("note-bar"),
        )
        .child(
            input_accessory_view("note-bar").bg(rgb(0xf1f5f9)).child(
                view()
                    .flex_row()
                    .items_center()
                    .p(px(10.0))
                    .child(
                        text(move || format!("{} characters", note.with(|n| n.chars().count())))
                            .flex_1()
                            .text_color(rgb(0x64748b)),
                    )
                    .child(text("Done").font_weight(FontWeight::SEMIBOLD).on_press(move || field.blur())),
            ),
        )
}
```

See also [Forms and keyboard](../docs/forms-and-keyboard.md).

## BackHandler

On Android; on iOS its listeners are kept and never called, and `exitApp()` returns at once.

```ts
const BackHandler: {
  on(event: "press", listener: () => boolean | void): () => void;
  on(event: "progress", listener: (event: BackProgressEvent) => void): () => void;
  exitApp(): void;
};

interface BackProgressEvent {
  phase: "start" | "move" | "end" | "cancel";
  progress: number;
  edge?: "left" | "right";
}
```

The system back button and back gesture. Dialogs handle the back press first (a dialog closes); then `BackHandler`'s listeners run, the most recently added first; when none of them handles it, the top navigation stack pops, and with no page to go back to the app exits.

| Member | Rust | Description |
|---|---|---|
| `on("press", listener)` | `on_back_press(listener)` | `listener` returns `true` when it handled the press. Returns a function that stops listening; a listener added while a component renders (or an effect runs) stops with it, in TSX and Rust alike. |
| `on("progress", listener)` | `on_back_progress(listener)` | Follows the back gesture on Android 14 and later: `listener` hears each step of a gesture no dialog takes, `start`, `move`, then `end` (the press follows) or `cancel`, with the `progress` from 0 to 1 and the `edge` the swipe started at. While one listens, the stacks leave the gesture to the app and do not preview their pop. See [Following the back gesture](../docs/navigation.md#following-the-back-gesture). |
| `exitApp()` | the listener returns `false` | Leaves the app. A Rust listener that returns `false` lets the press go on, so the stack goes back or the app exits. |

```tsx tabs
import { signal } from "nsh";
import { BackHandler } from "nsh/mobile";
import { AlertDialog } from "nsh/base";

function Editor() {
  const dirty = signal(false);
  // Stops listening when Editor goes.
  BackHandler.on("press", () => {
    if (!dirty()) return false; // let the app go back or exit
    AlertDialog.show({
      title: "Discard changes?",
      actions: [{ label: "Keep", role: "cancel", id: "keep" }, { label: "Discard", role: "destructive", id: "discard" }],
    }).then(({ action }) => action === "discard" && BackHandler.exitApp());
    return true;
  });
  // ...
}
```

```rust tabs
use nsh_base::alert_dialog;
use nsh_core::prelude::*;

#[component]
fn Editor() -> impl IntoElement {
    let dirty = signal(false);
    on_back_press(move || {
        if !dirty.get_untracked() {
            return false; // let the app go back or exit
        }
        spawn(async move {
            let answer = alert_dialog().title("Discard changes?").cancel("keep", "Keep").destructive("discard", "Discard").show().await;
            if answer.is_ok_and(|r| r.action.as_deref() == Some("discard")) {
                dirty.set(false); // the next back press leaves
            }
        });
        true
    });
    // ...
}
```

> [!NOTE]
> The listener runs after the system has delivered the press: the main thread never waits for the app's code. While at least one listener is registered, NSH takes back presses that dialogs leave, and goes back in the top stack or exits the app itself when no listener returns `true`.

## AppSettings

On iOS and Android; elsewhere `open` rejects at once.

```ts
const AppSettings: {
  open(): Promise<AppSettingsResult>;
  available(): Promise<boolean>;
};

interface AppSettingsResult {
  opened: boolean;
}
```

Opens the app's own page in the system's settings, where the user turns back on a permission they denied (the camera, photos, notifications): once denied, only the system's settings change it, so an explanation of why the app needs it usually comes with an "Open Settings" button. iOS opens the app's page in the Settings app, Android its App info page; an embedded view opens the embedding app's page.

| Member | Rust | Description |
|---|---|---|
| `open()` | `open_app_settings()` | Opens the page; resolves with `{ opened }`, whether the system opened it. |
| `available()` | `app_settings_available()` | Whether `open()` opens the page here; ask it before showing the button. |

- Where there is no page of the app's own (macOS, Windows, Linux, the web, a terminal, `nsh test`, and an iPhone or iPad app running on a Mac, Mac Catalyst included), `available()` resolves `false` and `open()` rejects with an `Error` whose `code` is `"ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"` (Rust: `AppSettingsError::Unavailable`). On macOS, an app that wants a particular privacy pane opens it with [`openUrl`](./nsh.md#openurl).
- It acts on the application as a whole: an app that declares capabilities needs `"application": true` (see [Sandbox and capabilities](../docs/sandbox-and-capabilities.md#application)). Without it `available()` resolves `false` and `open()` rejects with `"ERR_ACCESS_DENIED"`, `permission` `"application"` (Rust: `AppSettingsError::Denied`).
- `open()` never throws: every failure rejects. In Rust, both are answers to await in a task (or to drop).

```tsx tabs
import { Text, View, signal } from "nsh";
import { AppSettings } from "nsh/mobile";

function OpenSettingsButton() {
  const canOpen = signal(false);
  AppSettings.available().then(canOpen.set);
  return (
    <If when={canOpen()}>
      <View onPress={() => AppSettings.open()}>
        <Text>Open Settings</Text>
      </View>
    </If>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

fn open_settings_button() -> impl IntoElement {
    let can_open = signal(false);
    spawn(async move { can_open.set(app_settings_available().await) });
    when(move || can_open.get(), || {
        view()
            .child(text("Open Settings"))
            .on_press(|_| drop(open_app_settings()))
    })
}
```

## Haptics

On iOS, Android and macOS; elsewhere its calls return at once.

```ts
const Haptics: {
  selection(): void;
  impact(style?: "light" | "medium" | "heavy" | "soft" | "rigid"): void;
  notification(kind?: "success" | "warning" | "error"): void;
};
```

The device plays a haptic under the user's finger: a selection that changed, an element that collided, a task that ended. On iOS it is a feedback generator's (`UISelectionFeedbackGenerator`, `UIImpactFeedbackGenerator`, `UINotificationFeedbackGenerator`); on Android, the view's haptic feedback; on macOS, the trackpad's (`NSHapticFeedbackManager`). Nothing plays on a device without haptics, nor when the user turned them off (Android's touch feedback setting, iOS's system haptics, macOS's "Force Click and haptic feedback", which the system applies itself).

| Member | Rust | Description |
|---|---|---|
| `selection()` | `haptic(Haptic::Selection)` | A selection changed: a picker's value, a segment, a slider's step. |
| `impact(style)` | `haptic(Haptic::Impact(HapticImpact::Medium))`, ... | An element collided; `style` is its weight, `"medium"` by default. |
| `notification(kind)` | `haptic(Haptic::Notification(HapticNotification::Success))`, ... | A task succeeded, produced a warning or failed; `"success"` by default. |

On macOS a selection is the alignment tick (`NSHapticFeedbackPattern.alignment`), a successful notification is the level change, and every other haptic is the generic tap, whatever its weight. The trackpad plays only while a finger rests on it, so a haptic from a key press or a timer is silent.

A name it does not know throws a `TypeError`. Android has no constant for every haptic: it plays the closest one (`CONFIRM` and `REJECT` for success and error, from Android 11; a long press for a warning and, before Android 11, for an error).

```tsx tabs
import { Text, View } from "nsh";
import { Haptics } from "nsh/mobile";

function SaveButton() {
  return (
    <View
      onPress={async () => {
        const saved = await save();
        Haptics.notification(saved ? "success" : "error");
      }}
    >
      <Text>Save</Text>
    </View>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

fn save_button() -> impl IntoElement {
    view().child(text("Save")).on_press(|_| {
        spawn(async {
            let saved = save().await;
            haptic(if saved.is_ok() {
                Haptic::Notification(HapticNotification::Success)
            } else {
                Haptic::Notification(HapticNotification::Error)
            });
        });
    })
}
```

The status bar is set by the `statusBar` of [pages and dialogs](./nsh-base.md#status-bar) from `nsh/base`, on iOS and Android alike.
