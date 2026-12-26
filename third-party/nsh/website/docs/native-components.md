---
title: Native Components
description: Use views of the host app (maps, players, any UIView or Android View) inside an NSH app, with props, events, commands and sizing.
order: 30
group: rust
---

# Native Components

A native component is a view the **embedding app** registers by name: a map, a camera preview, a chart library, any
`UIView` on iOS, `android.view.View` on Android, `NSView` on macOS, `gtk::Widget` on Linux, or Direct2D drawing or a
child `HWND` on Windows. The NSH app uses it like any other element: a Rust app makes it with `native(name)` from
`nsh_core::prelude`, a TSX app declares it with `nativeComponent()` from [`nsh`](../modules/nsh.md#nativecomponent-and-nativemodule). NSH lays it out with the rest of the
app, sends it props, delivers its events to handlers and forwards commands from a `ref`.

Because NSH renders with the system's own views, a native component is just one more subview in the same hierarchy:
there is no layering problem, it clips, scrolls and receives touches like a `<View>`.

> [!NOTE]
> Native components are registered by the app that embeds NSH ([iOS](./ios.md), [Android](./android.md),
> [macOS](./macos.md#embedding-in-a-mac-app), [Linux](./linux.md#embedding-in-a-gtk-app),
> [Windows](./windows.md#embedding-in-a-win32-app), [GPUI](./gpui.md#embedding-in-a-gpui-app), and web pages:
> [Registering on the web](#registering-on-the-web-javascript)), or on Windows, macOS, Linux, iOS, Android and in the terminal by the app's own Rust crate,
> whose components the development host and the packaged app (`nsh package`) register
> ([Registering from the app's crate](#registering-from-the-apps-crate)). A name nothing registered renders an empty
> view (the name is logged once as unknown).

## How it fits together

1. The host app registers a factory under a name, such as `"embed.badge"`, on its `NshAppView` (iOS) or `NshView`
   (Android). Each view has its own registry; there is nothing global.
2. The NSH app declares a component for that name with the props and events it uses.
3. When the element is created, NSH creates a container view (decorated, framed and hit-tested like any view), then
   asks the factory for a component and puts the component's view inside the container, filling it.
4. The component receives every prop right after it is made, then each prop again when it changes.
5. The component emits events and may report its own size; the app calls its commands through a `ref`.

## Using the component in the app

In Rust, `native(name)` makes the element: `.prop(name, value)` gives it a prop (a `serde_json::Value`, or a signal or a
closure of one, sent again when it changes), `.on_native_event(..)` hears its events as `NativeEvent { name, data }`, and the methods of an
`element_ref()` put on it with `.element_ref(&r)` send its commands. In TSX, `nativeComponent()` declares a component
for the name with the props and events it uses.

```tsx tabs
import { mount, type NativeComponentRef, signal, Text, View } from "nsh";
import { nativeComponent } from "nsh";
import { Window } from "nsh/desktop";

/** The host app's badge: a label it draws, sized to its text. */
const Badge = nativeComponent<{ text: string; color?: string }, { tap: { count: number } }>("embed.badge", {
  props: ["text", "color"],
  events: ["tap"],
});

const colors = ["#8250df", "#0969da", "#1a7f37", "#cf222e"];

function App() {
  const taps = signal(0);
  let badge: NativeComponentRef | undefined;
  return (
    <View style={{ flex: 1, padding: 20, paddingTop: "calc(env(safe-area-inset-top) + 20px)", paddingBottom: "calc(env(safe-area-inset-bottom) + 20px)", gap: 16, backgroundColor: "#f6f8fa" }}>
      <Text style={{ fontSize: 22, fontWeight: "700" }}>Rendered by nsh</Text>
      <Badge
        ref={(node) => (badge = node)}
        text={taps() === 0 ? "Tap the native badge" : `Tapped ${taps()}×`}
        color={colors[taps() % colors.length]}
        onTap={(e) => {
          taps.set(e.count);
          badge?.command("pulse");
        }}
        style={{ alignSelf: "flex-start", borderRadius: 8, overflow: "hidden" }}
      />
      <Text>{`JS saw ${taps()} taps`}</Text>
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
use serde_json::json;

const COLORS: [&str; 4] = ["#8250df", "#0969da", "#1a7f37", "#cf222e"];

#[component]
pub fn App() -> impl IntoElement {
    let taps = signal(0_u64);
    let badge = element_ref();
    view()
        .flex_1()
        .p(px(20.0))
        .pt_safe_area_plus(px(20.0))
        .pb_safe_area_plus(px(20.0))
        .gap(px(16.0))
        .bg(rgb(0xf6f8fa))
        .child(text("Rendered by nsh").text_size(px(22.0)).font_weight(FontWeight::BOLD))
        .child(
            // The host app's badge: a label it draws, sized to its text.
            native("embed.badge")
                .element_ref(&badge)
                .prop("text", move || match taps.get() {
                    0 => json!("Tap the native badge"),
                    n => json!(format!("Tapped {n}×")),
                })
                .prop("color", move || json!(COLORS[taps.get() as usize % COLORS.len()]))
                .on_native_event(move |e: &NativeEvent| {
                    if &*e.name == "tap" {
                        taps.set(e.data["count"].as_u64().unwrap_or(0));
                        badge.command("pulse", json!(null));
                    }
                })
                .self_start()
                .rounded(px(8.0))
                .overflow_hidden(),
        )
        .child(text(move || format!("Rust saw {} taps", taps.get())))
}
```

The TSX version is `examples/embedded/App.tsx`, which both embedding samples in the repository run.

### `nativeComponent(name, spec)`

```ts
function nativeComponent<P extends object = {}, E extends object = {}>(
  name: string,
  spec: NativeComponentSpec<P, E>,
): (props: NativeComponentProps<P, E>) => JSX.Element;
```

| Parameter | Type | Description |
|---|---|---|
| `name` | `string` | The name the host app registered. Use a prefix of your own (`"maps.view"`, `"acme.chart"`) so names stay unique. |
| `spec.props` | `readonly (keyof P & string)[]` | The component's own props. Only the props listed here are sent to the native side. |
| `spec.events` | `readonly (keyof E & string)[]` | The events it emits. Optional. |

The type parameters describe the props (`P`) and the payload of each event (`E`). The returned component accepts:

- the component's own props `P`;
- a handler per event: event `tap` is handled by `onTap`, `regionChange` by `onRegionChange` (the first letter is
  capitalized and `on` prepended);
- everything a `<View>` takes except children: `style`, `class` / `classList` ([Tailwind](./tailwind.md)), layout,
  accessibility props, `testID`, `onLayout`, `ref`. These belong to the container NSH draws, not to the component.

A native component is a leaf: it takes no children.

## Props

Each own prop is sent as JSON, so its value can be any JSON value: strings, numbers, booleans, `null`, arrays and
plain objects. Props are reactive like any other: when a Rust prop's closure (`.prop("text", move || json!(label.get()))`)
or a TSX `text={label()}` reads a signal, the new value is sent when the signal changes, and only then.

| What happens in the app | What the component receives |
|---|---|
| The element is created | Every own prop that is set, right after the component is made |
| A prop's value changes | That prop with its new value |
| A prop becomes `undefined` | That prop with no value (`nil` in Swift, `null` in Java) |
| A prop bound to an animated value moves | `setAnimatedNumber` / `setAnimatedColor`, on the frames it changes |

Props carry JSON values; keep the interface to data (functions and class instances stay in the app).

### How props arrive

- **One prop at a time.** `setProp` is called once per prop, never with several together. When two props change in the
  same update, the component gets two calls.
- **In no set order.** Do not rely on the order the app wrote the props in, or on the order of the calls at creation
  or in one update. A component that needs two props to act (a latitude and a longitude) must be correct after each
  call alone.
- **Equal values are dropped.** Setting a prop to the value it already has sends nothing, so the component cannot tell
  "set again" from "unchanged".

Two patterns cover what these rules leave out. A value the component must act on every time, even when it is the same
(re-center the map on the same point, replay a sound), is a [command](#commands): commands are not deduplicated and run
after the prop changes made before them. Props the component must read together are one object-valued prop, which
arrives as one call with a consistent value:

```tsx
// Not: <MapView latitude={lat()} longitude={lng()} />, which arrives as two calls in either order.
<MapView center={{ latitude: lat(), longitude: lng() }} />;
map?.command("recenter"); // acts again on the same center
```

### Animated props

A prop can also be an animated value: an `AnimatedValue`, or a node derived from one (`interpolate`, a scroll view's
`scrollValue` or `pullValue`). It is then not sent as JSON: NSH binds it, and the component is handed the value on the UI
thread on every frame it changes, without going through JS, so it can follow a drag or a pull to refresh.

```tsx
const pull = createAnimatedValue(0);
<Scroll pullValue={pull} refreshIndicator={{ height: 72 }} refreshing={refreshing()} onRefresh={refresh}>
  <Spinner progress={pull.interpolate({ inputRange: [0, 72], outputRange: [0, 1] })} />
</Scroll>
```

The component receives numbers with `setAnimatedNumber(name, value)` and colors with `setAnimatedColor(name, argb)`
(`0xAARRGGBB`); by default both call `setProp` with the number, so a component that does not implement them still
gets the value. Rust components implement `set_animated_number` and `set_animated_color`, and Rust code binds a prop
with `native(name).bind_animated_prop("progress", &value)`. Giving the prop a plain value again unbinds it and sends that
value. Components on the web get no animated props.

## Events

The component emits an event by name with an optional JSON payload. NSH delivers it to the engine thread and calls the
matching handler with the payload (in Rust, the one `on_native_event` listener with the event's `name` and `data`):

```tsx tabs
const MapView = nativeComponent<
  { latitude: number; longitude: number; zoom?: number },
  { regionChange: { latitude: number; longitude: number }; markerPress: { id: string } }
>("acme.map", {
  props: ["latitude", "longitude", "zoom"],
  events: ["regionChange", "markerPress"],
});

<MapView
  latitude={52.52}
  longitude={13.405}
  onRegionChange={(region) => center.set(region)}
  onMarkerPress={({ id }) => open(id)}
  style={{ flex: 1 }}
/>;
```

```rust tabs
use serde_json::json;

native("acme.map")
    .prop("latitude", json!(52.52))
    .prop("longitude", json!(13.405))
    .on_native_event(move |e: &NativeEvent| match &*e.name {
        "regionChange" => center.set((
            e.data["latitude"].as_f64().unwrap_or_default(),
            e.data["longitude"].as_f64().unwrap_or_default(),
        )),
        "markerPress" => open(e.data["id"].as_str().unwrap_or_default()),
        _ => {}
    })
    .flex_1()
```

Events are asynchronous: the main thread never waits for the app's code. A component that must decide something on the spot (may
this gesture start, may this region change) has to decide it natively, from props it received earlier.

## Commands

Imperative calls (zoom to a point, start playback, pulse an animation) go through the element's ref (`element_ref()` in Rust, `ref` in TSX):

```tsx tabs
let map: NativeComponentRef | undefined;

<MapView ref={(node) => (map = node)} latitude={52.52} longitude={13.405} style={{ flex: 1 }} />;

map?.command("zoomTo", { level: 3 });
```

```rust tabs
let map = element_ref();

native("acme.map")
    .element_ref(&map)
    .prop("latitude", json!(52.52))
    .prop("longitude", json!(13.405))
    .flex_1()

map.command("zoomTo", json!({ "level": 3 }));
```

`command(name, args)` (TSX: `command(name, args?)`) sends the name and the arguments (any JSON value) to the component's `command` method. Commands
are applied in order with the changes made before them, so a command issued right after a prop change sees the new prop.

## Sizing

The container is laid out like a `<View>`:

- Where the style gives a dimension (`width`, `height`, `flex: 1`, `alignSelf: "stretch"`, ...), that dimension wins.
- Where the style leaves a dimension open, the container takes the size the component reported with `setSize`, like an
  image takes its natural size. A component that never reports a size measures 0 along open dimensions.

Report the size in points (iOS) or dp (Android) whenever the content changes. The badge above measures its label each
time `text` changes and reports the label's size plus padding, so `alignSelf: "flex-start"` makes the badge exactly as
wide as its text.

## Keyboard focus

A component is not a Tab stop by default. Set `focusable` on its element to put it in the Tab order:

```tsx
<DatePicker focusable value={date} />
```

When NSH's keyboard focus reaches the component, the Rust `NativeComponent::focus(direction)` is called (Java:
`NshComponent.focus(int direction)`). `direction` is `FocusDirection::Forward` for Tab, `Backward` for Shift + Tab and
`Programmatic` for `ref.focus()` or a press. A component with native controls of its own focuses its first, last or
current control and returns `true`. `blur()` is called when the focus leaves it.

While one of its own controls has the keys, the component hands the focus back when Tab leaves its last control:
`ComponentContext::focus_next()` moves NSH's focus to the stop after the component, `focus_previous()` to the one before
it (Java: `NshComponentContext.focusNext()` / `focusPrevious()`). Both work from any thread.

```rust
impl NativeComponent for DatePicker {
    fn focus(&mut self, direction: FocusDirection) -> bool {
        // Windows: SetFocus on the first or last field of the picker's window.
        self.focus_field(direction == FocusDirection::Backward);
        true
    }
}
// In the picker's own Tab handling, past its last field:
// self.context.focus_next();
```

On Android the Rust methods also take the `JNIEnv`, as the other methods of its trait do.

## Registering on iOS (Swift)

Implement `NshComponent` and register a factory on the `NshAppView`:

```swift
import NativeShell
import UIKit

/// `embed.badge`: props `text` and `color`; emits `tap`; command `pulse`.
final class Badge: NshComponent {
    let view = UIView()
    private let label = UILabel()
    private let context: NshComponentContext
    private var taps = 0

    init(_ context: NshComponentContext) {
        self.context = context
        label.textColor = .white
        label.font = .boldSystemFont(ofSize: 17)
        label.textAlignment = .center
        label.frame = view.bounds
        label.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(label)
        view.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
    }

    func setProp(_ name: String, _ value: Any?) {
        switch name {
        case "text":
            label.text = value as? String
            let size = label.intrinsicContentSize
            context.setSize(CGSize(width: size.width + 32, height: size.height + 20))
        case "color":
            view.backgroundColor = (value as? String).flatMap(UIColor.init(hex:)) ?? .systemPurple
        default:
            break
        }
    }

    func command(_ name: String, _ args: Any?) {
        guard name == "pulse" else { return }
        view.alpha = 0.3
        UIView.animate(withDuration: 0.6) { self.view.alpha = 1 }
    }

    @objc private func tapped() {
        taps += 1
        context.emit("tap", ["count": taps])
    }
}

// Before loading the bundle:
app.register(component: "embed.badge") { context in Badge(context) }
```

(`UIColor(hex:)` is a small helper of the sample, not part of NativeShell.)

| API | Description |
|---|---|
| `NshAppView.register(component:_:)` | Registers a factory `(NshComponentContext) -> NshComponent` under a name. It makes one component per element created from then on. Registering a name again replaces the factory. |
| `protocol NshComponent` | `var view: UIView` (fills the container), `setProp(_:_:)`, `command(_:_:)` (optional: the default ignores commands). Main-actor isolated. |
| `setProp(_ name: String, _ value: Any?)` | Values are Foundation JSON objects: `String`, `NSNumber`, `[Any]`, `[String: Any]`, `NSNull`; `nil` when the prop was removed. |
| `NshComponentContext.emit(_:_:)` | Emits an event; the data must be something `JSONSerialization` accepts (or `nil`). Thread-safe. |
| `NshComponentContext.setSize(_:)` | Reports the component's own size in points. Thread-safe. |

## Registering on Android (Java / Kotlin)

Implement `com.longbridge.nsh.NshComponent` and register a factory on the `NshView`:

```java
import com.longbridge.nsh.NshComponent;
import com.longbridge.nsh.NshComponentContext;

final class Badge implements NshComponent {
    private final TextView label;
    private final NshComponentContext context;
    private final float density;
    private int taps;

    Badge(NshComponentContext context) {
        this.context = context;
        Context app = context.getContext();
        density = app.getResources().getDisplayMetrics().density;
        label = new TextView(app);
        label.setTextColor(Color.WHITE);
        label.setTextSize(17);
        label.setGravity(Gravity.CENTER);
        label.setOnClickListener(v -> context.emit("tap", Collections.singletonMap("count", ++taps)));
    }

    @Override
    public View view() {
        return label;
    }

    @Override
    public void setProp(String name, Object value) {
        if (name.equals("text")) {
            label.setText(value instanceof String ? (String) value : "");
            label.measure(0, 0);
            // Sizes are in dp.
            context.setSize(label.getMeasuredWidth() / density + 32, label.getMeasuredHeight() / density + 12);
        } else if (name.equals("color")) {
            label.setBackgroundColor(value instanceof String ? Color.parseColor((String) value) : 0xff8250df);
        }
    }

    @Override
    public void command(String name, Object args) {
        if (!name.equals("pulse")) return;
        label.setAlpha(0.3f);
        label.animate().alpha(1).setDuration(600).start();
    }
}

// Before loading the bundle:
nsh.registerComponent("embed.badge", Badge::new);
```

The same in Kotlin:

```kotlin
nsh.registerComponent("embed.badge") { context -> Badge(context) }
```

| API | Description |
|---|---|
| `NshView.registerComponent(String name, NshComponent.Factory factory)` | Registers a factory under a name; it makes one component per element created from then on (UI thread). |
| `interface NshComponent` | `View view()`, `void setProp(String, Object)`, `default void command(String, Object)`, `default void destroy()` (the element is gone: removed, or its app stopped by `NshView.destroy()` or replaced by another load; called once per component). Called on the UI thread. |
| `setProp` values | `String`, `Number`, `Boolean`, `java.util.List`, `java.util.Map`, or `null` when removed (or JSON `null`). |
| `NshComponentContext.getContext()` | The context of the `NshView` the component is in (its activity's), for the component's views, resources and system services; keep its `getApplicationContext()` in what outlives the component. In Native Shell's own activities it wraps the activity (`ContextWrapper`) and moves to the activity Android makes again for a configuration change while the app keeps running: reach the `Activity` through `getBaseContext()` when needed, and keep none. Any thread. |
| `NshComponentContext.emit(String event, Object data)` | Emits an event; `data` as the same Java types, or `null`. Any thread. |
| `NshComponentContext.setSize(float width, float height)` | Reports the component's own size in dp. Any thread. |

## Registering on the web (JavaScript)

The web backend has no native view layer: the page registers components by name on the player with
`player.registerComponent(name, factory)` before the app runs, as a native app registers them on its view. A factory
gets `ctx` and returns an object whose `element` (a DOM element) NSH puts in the container and fills it with (it gets
`nsh-fill`).

```js
const player = await createPlayer(container);
player.registerComponent("embed.badge", (ctx) => {
  const element = document.createElement("button");
  let count = 0;
  element.onclick = () => ctx.emit("tap", { count: ++count });
  return {
    element,
    setProp(name, value) {
      if (name === "text") element.textContent = value ?? "";
      if (name === "color") element.style.background = value ?? "";
    },
    command(name, args) {
      if (name === "reset") count = 0;
    },
    destroy() {},
  };
});
await player.runModule("app.js");
```

A published app's page has no `createPlayer` of its own: its [host module](./web.md#the-hosts-functions) registers its
components on the player it gets, before the app starts. `nsh run --target web` runs the same module; headless
`nsh test` runs take the registration and leave the view empty.

```js
// host.js (`web.host` in nsh.json)
export function createHost(player) {
  player.registerComponent("embed.badge", (ctx) => makeBadge(ctx));
  return { call: (name, args) => callHost(name, args) };
}
```

| API | |
|---|---|
| `player.registerComponent(name, factory)` | Registers `factory` for elements created from then on, replacing one of that name; throws for a name starting with `nsh/` or a factory that is not a function. |
| `factory(ctx)` | Called as the element is created; returns `{ element, setProp, command?, destroy? }`. When it throws or returns no `element`, the view stays empty and an error is logged. |
| `setProp(name, value)` | Gets every prop once created, then each one that changes; values are JSON values, `undefined` when removed. |
| `command(name, args)` | What the app's `ref.command(name, args)` calls. |
| `destroy()` | Called when the element is removed or the app stops; NSH then removes `element`. |
| `ctx.emit(name, data)` | Emits an event: the app's `on<Name>` gets `data`. Does nothing after `destroy`. |
| `ctx.setSize(width, height)` | Reports the component's own size in CSS pixels. |

Web components get no animated props (`setAnimatedNumber` / `setAnimatedColor`), and a page cannot register `nsh/` names.

## Registering from Rust

Apps that embed the iOS runtime from Rust (`nsh-platform-ios`) register a `NativeComponent` on an `AppView`:

```rust
use std::rc::Rc;
use nsh_core::JsonValue;
use nsh_platform_ios::{AppView, ComponentContext, NativeComponent};
use objc2_ui_kit::UIView;

struct Badge {
    view: objc2::rc::Retained<UIView>,
    context: ComponentContext,
}

impl NativeComponent for Badge {
    fn view(&self) -> &UIView {
        &self.view
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        // ... update the view, then report its size in points:
        self.context.set_size(120.0, 40.0);
    }

    fn command(&mut self, name: &str, args: &JsonValue) {
        // optional
    }
}

fn register(app: &AppView, make_view: impl Fn() -> objc2::rc::Retained<UIView> + 'static) {
    app.register_component(
        "embed.badge",
        Rc::new(move |context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Badge { view: make_view(), context })
        }),
    );
}
```

`ComponentContext::emit(name, data)` sends an event (`data` is a `serde_json::Value`) and `set_size(width, height)`
reports the size; both work from any thread.

## Registering on macOS (Rust)

On macOS the component is an `NSView`, registered on the [`AppView`](./macos.md#embedding-in-a-mac-app) of
`nsh-platform-macos`:

```rust
use std::rc::Rc;
use nsh_core::JsonValue;
use nsh_platform_macos::{
    objc2::{rc::Retained, MainThreadMarker},
    objc2_app_kit::{NSTextField, NSView},
    objc2_foundation::NSString,
    AppView, ComponentContext, NativeComponent,
};

struct Badge {
    label: Retained<NSTextField>,
    context: ComponentContext,
}

impl NativeComponent for Badge {
    fn view(&self) -> Retained<NSView> {
        Retained::into_super(Retained::into_super(self.label.clone()))
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "text" {
            let text = value.and_then(|v| v.as_str()).unwrap_or("");
            self.label.setStringValue(&NSString::from_str(text));
            self.context.set_size(120.0, 40.0);
        }
    }

    fn command(&mut self, name: &str, args: &JsonValue) {
        // optional
    }
}

fn register(app: &AppView, mtm: MainThreadMarker) {
    app.register_component(
        "embed.badge",
        Rc::new(move |context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Badge { label: NSTextField::labelWithString(&NSString::new(), mtm), context })
        }),
    );
}
```

The view fills the container NSH lays out; `ComponentContext::emit` and `set_size` (points) work from any thread, as
on iOS. Register before `AppView::load`; a registry belongs to one `AppView` (and the views made from the same
`AppOptions`).

## Registering on Linux (Rust)

On Linux the component is a GTK widget, registered on the [`AppView`](./linux.md#embedding-in-a-gtk-app) of
`nsh-platform-linux`:

```rust
use std::rc::Rc;
use nsh_core::JsonValue;
use nsh_platform_linux::{gtk4 as gtk, AppView, ComponentContext, NativeComponent};
use gtk::prelude::*;

struct Badge {
    label: gtk::Label,
    context: ComponentContext,
}

impl NativeComponent for Badge {
    fn widget(&self) -> gtk::Widget {
        self.label.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "text" {
            self.label.set_text(value.and_then(|v| v.as_str()).unwrap_or(""));
            self.context.set_size(120.0, 40.0);
        }
    }

    fn command(&mut self, name: &str, args: &JsonValue) {
        // optional
    }
}

fn register(app: &AppView) {
    app.register_component(
        "embed.badge",
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Badge { label: gtk::Label::new(None), context })
        }),
    );
}
```

The widget fills the container NSH lays out; `ComponentContext::emit` and `set_size` (points) work from any thread,
as on iOS. Register before `AppView::load`. A registry belongs to one `AppView` (and the views made from the same
`AppOptions`, whose `components` field it is).

## Registering on Windows (Rust)

For middle-button panning, implement `hit` over the viewport and check
`Pointer::button` in `pointer`. Return `true` on middle-button down to keep
receiving moves outside the viewport until release or cancellation. Return
`false` on other non-primary presses to keep the view's usual handling.

A component that returns a child window from `window()` can implement
`window_placed(&mut self, at: Option<WindowPlacement>)`. NSH calls it when the placement
changes. The full `bounds` and the clipped rectangle `visible` are in the parent window's
client pixels. Divide by `scale` for points. The host rounds the corners by `radius` pixels.
Pause the renderer on `None` and resume on `Some`. NSH moves and clips the window itself.

A composed component (`composed()` / `visual()` / `placed(&mut self, at: Option<Placement>)`)
receives `Placement::size`, `clip` and `radii` in physical pixels already, so no scale is
needed to size a swap chain. When a composed component needs the window's points-to-pixels
scale (for text, line widths or mapping `Pointer` positions from points to pixels), pass it
as a prop from `currentWindow()` with `pixelRatio()` as the fallback (in Rust:
`current_window().state()` / `scale_factor`, falling back to `pixel_ratio()`), or read
`nsh_platform_windows::element_bounds(node)` inside a function passed to `run_on_main_thread`
(where `node` is the element's `ref` node passed in by the app):

```tsx
import { pixelRatio } from "nsh";
import { currentWindow } from "nsh/desktop";

function Preview() {
  const win = currentWindow(); // while rendering
  return <MyComponent scale={win.state()?.scaleFactor ?? pixelRatio()} />;
}
```

`currentWindow()` follows the tree, so each window reports its own scale and `state()` updates
when the window moves to a monitor with another scale. In an embedded `AppView` (and before a
window first shows), `state()` is `null`, so `pixelRatio()` supplies the view's scale instead.
If the host app sets an interface zoom (`set_ui_scale`), `pixelRatio()` includes it while
`element_bounds` returns the scale without it. Because the prop can arrive a frame before or
after `placed`, redraw when `set_prop("scale", ..)` changes.

On Windows NSH draws every view itself with Direct2D, so a component either draws into its container with Direct2D
(`draw`) or brings a window of its own (`window`: a map control, a third-party view), registered on the
[`AppView`](./windows.md#embedding-in-a-win32-app) of `nsh-platform-windows`:

```rust
use std::rc::Rc;
use nsh_core::JsonValue;
use nsh_platform_windows::{
    windows::Win32::Graphics::Direct2D::{
        Common::{D2D1_COLOR_F, D2D_RECT_F},
        ID2D1DeviceContext,
    },
    AppView, ComponentContext, NativeComponent,
};

/// A box filled with the color of its `on` prop.
struct Badge {
    on: bool,
    context: ComponentContext,
}

impl NativeComponent for Badge {
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let color = if self.on {
            D2D1_COLOR_F { r: 0.2, g: 0.7, b: 0.3, a: 1.0 }
        } else {
            D2D1_COLOR_F { r: 0.6, g: 0.6, b: 0.6, a: 1.0 }
        };
        // SAFETY: Direct2D calls on the context nsh draws with.
        unsafe {
            if let Ok(brush) = dc.CreateSolidColorBrush(&color, None) {
                let rect = D2D_RECT_F { left: 0.0, top: 0.0, right: size.0, bottom: size.1 };
                dc.FillRectangle(&rect, &brush);
            }
        }
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "on" {
            self.on = value.and_then(|v| v.as_bool()).unwrap_or(false);
            self.context.set_size(120.0, 40.0);
            self.context.redraw();
        }
    }

    fn command(&mut self, name: &str, args: &JsonValue) {
        // optional
    }
}

fn register(app: &AppView) {
    app.register_component(
        "embed.badge",
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Badge { on: false, context })
        }),
    );
}
```

`draw` runs with every frame of the window, in the view's coordinates (points), clipped to its bounds; call
`ComponentContext::redraw` when what it shows changes. A drawn component is covered, clipped and transformed like any
view, and its container gets the touches. A component that returns a child window from `window` is moved, clipped and
hidden with its view, receives its own input, and sits above everything NSH draws (NSH content over it is hidden, as
with web views). `ComponentContext::emit`, `set_size` (points) and `redraw` work from any thread. Register before
`AppView::load`; a registry belongs to one `AppView` (and the views made from the same `AppOptions`).

A component also takes the mouse wheel and touchpad scrolls over it with `wheel` (an image viewer zooms with them). The
`Wheel` it gets holds the pointer (`x`, `y`, the component's points), the distance in points (`dx`, `dy`, positive
toward the right and down, as scroll views move their content) and in wheel notches (`notches_x`, `notches_y`, with
fractions from precision touchpads and high-resolution wheels), whether it came in fine steps (`precise`) and the
modifiers held (`shift`, `ctrl`, `alt`). It returns `true` for a scroll it took; the scroll views around it scroll with
the rest, and by default with all of them. A scroll a scroll view has begun stays on that view. Ctrl + wheel is also a
precision touchpad's pinch, and Shift + wheel arrives as the wheel sent it (`dy`, with `shift`):

```rust
use nsh_platform_windows::Wheel;

impl NativeComponent for ImageView {
    // draw, set_prop, ...

    fn wheel(&mut self, event: &Wheel) -> bool {
        if !event.ctrl {
            return false; // the scroll views around it scroll
        }
        // √2 per notch, about the pointer.
        let factor = 2f32.powf(-event.notches_y / 2.0);
        self.zoom_about(event.x, event.y, factor);
        self.context.redraw();
        true
    }
}
```

A drawn component can also take presses, moves and releases where it has something to hit (an annotation it draws
over an image). `hit` is asked for each point and is `false` by default, so presses go to its view's handlers
(`onPress`, `onMouseMove`) as before. Where it returns `true`, `pointer` gets a `Pointer` (`kind`: `Down`, `Move`,
`Up`, `Cancel`, `Leave`; `x`, `y` in the component's points; `clicks`; `shift`, `ctrl`, `alt`): after a press it took,
the moves and the release follow until the release, also outside its bounds; with no button down, moves come while
the mouse is over where it hits, then `Leave`. A press it returns `false` for goes to the views below. Only the left
button reaches it, so right-clicks and context menus stay with its view. `cursor` sets the cursor where it hits:

```rust
use nsh_platform_windows::{Cursor, Pointer, PointerKind};

impl NativeComponent for ImageView {
    // draw, set_prop, wheel, ...

    fn hit(&self, x: f32, y: f32, _size: (f32, f32)) -> bool {
        self.annotation_at(x, y).is_some()
    }

    fn pointer(&mut self, event: &Pointer) -> bool {
        match event.kind {
            PointerKind::Down => self.grab(event.x, event.y),
            PointerKind::Move => self.drag_or_hover(event.x, event.y),
            PointerKind::Up | PointerKind::Cancel => self.release(),
            PointerKind::Leave => self.unhover(),
            _ => {}
        }
        self.context.redraw();
        true
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<Cursor> {
        Some(Cursor::Move)
    }
}
```

## Registering on Android (Rust)

On Android the component is a `View` made over JNI, registered on the `Components` of
[the app's crate](#registering-from-the-apps-crate). To run an app of its own in it, such as a mini app, a component
holds an `AppView`, the Rust side of an [`NshView`](./android.md#nshview):

```rust
use nsh::{
    jni::{objects::GlobalRef, JNIEnv},
    AppView, Bundle, ComponentContext, NativeComponent, SurfaceOptions,
};
use nsh_core::JsonValue;

struct MiniApp {
    app: AppView,
}

impl MiniApp {
    fn new(context: &ComponentContext) -> nsh::jni::errors::Result<MiniApp> {
        let options = SurfaceOptions::default();
        // The mini app's `host.call("greet", { name })`.
        options.host.handle("greet", |call| {
            let name = call.data()["name"].as_str().unwrap_or_default().to_owned();
            call.resolve(format!("hello {name}").into());
        });
        let app = context.with_env(|env| AppView::new(env, context.android_context().as_obj(), options))?;
        Ok(MiniApp { app })
    }
}

impl NativeComponent for MiniApp {
    fn view(&self) -> &GlobalRef {
        self.app.view()
    }

    fn set_prop(&mut self, _: &mut JNIEnv<'_>, name: &str, value: Option<&JsonValue>) {
        if let ("bundle", Some(path)) = (name, value.and_then(|v| v.as_str())) {
            match Bundle::read(path.as_ref()) {
                Ok(bundle) => self.app.load(bundle),
                Err(err) => log::error!("cannot read {path}: {err}"),
            }
        }
    }
}
```

`SurfaceOptions` also sets the mini app's limits, granted capabilities, data and cache directories and native
components, and `AppView` has `run` (a Rust app's root), `set_theme_overrides`, `set_locale`, `set_font_scale` and
`set_additional_safe_area_insets`. Make, use and drop it on the UI thread, where a component's methods run. Dropping it
stops the app.

## Registering on GPUI (Rust)

In a GPUI app the component is GPUI content: `render` returns the element to draw, laid out at the container's box and
painted where NSH draws the container. Register it on the [`AppView`](./gpui.md#embedding-in-a-gpui-app) of
`nsh-platform-gpui`:

```rust
use std::rc::Rc;
use nsh_platform_gpui::{
    AppView, ComponentContext, NativeComponent,
    gpui::{
        AnyElement, App, InteractiveElement, IntoElement, ParentElement,
        StatefulInteractiveElement, Styled, Window, div, rgb,
    },
};
use serde_json::{Value as JsonValue, json};

struct Badge {
    context: ComponentContext,
    text: String,
}

impl NativeComponent for Badge {
    fn render(&mut self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        let context = self.context.clone();
        Some(
            div()
                .id("badge")
                .size_full()
                .bg(rgb(0x8250df))
                .text_color(rgb(0xffffff))
                .child(self.text.clone())
                .on_click(move |_, _, _| context.emit("tap", json!({})))
                .into_any_element(),
        )
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>, _window: &mut Window, _cx: &mut App) {
        if name == "text" {
            self.text = value.and_then(|v| v.as_str()).unwrap_or("").to_owned();
            self.context.set_size(120.0, 40.0);
            self.context.redraw();
        }
    }
}

fn register(app: &AppView) {
    app.register_component(
        "embed.badge",
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Badge { context, text: String::new() })
        }),
    );
}
```

`render` runs on every frame of the surface while the container is visible; call `ComponentContext::redraw` when what
it shows changes (an `Entity` the element shows redraws by itself when notified). `set_prop` and `command` get the
component's `Window` and `App`, so a component can wrap an existing view `Entity` and update it there. A component that
takes the keyboard returns its `focus_handle()` to join the Tab order; a display-only one returns `false` from
`takes_pointer()` so the NSH content above it keeps the mouse. `emit`, `set_size` and `redraw` work from any thread.
Register the component before the app creates its elements: `register_component` applies only to elements created
after the call. Each `AppView` has its own registry.

## Registering from the app's crate

An app with a Rust crate of its own (`nsh.json` `"rust"`, [Rust](./rust.md)) registers native components in that
crate, so they work in the hosts NSH builds for the app: the development host of `nsh run` and `nsh test --target`, and
the app `nsh package` makes. A function with `#[native_components(<platform>)]` at the crate's root (`lib.rs`) registers
them on that platform's `Components`, and the host calls it for every view it makes, as an embedding app registers on
its `AppView`:

```rust
use std::rc::Rc;
use nsh_core::prelude::*;

#[native_components(windows)]
fn components(components: &nsh_platform_windows::Components) {
    use nsh_platform_windows::{ComponentContext, NativeComponent};
    components.register(
        "embed.badge",
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Badge { on: false, context })
        }),
    );
}
```

The platform is `windows`, `macos`, `linux`, `ios` or `android`, and the components are those of
`nsh_platform_windows`, `nsh_platform_macos`, `nsh_platform_linux`, `nsh_platform_ios` (the sections above) or
`nsh-platform-android` (`nsh::Components`, `nsh::NativeComponent` over JNI). The
function compiles only on its platform, so a crate has one per platform it supports, each registering the same names,
and depends on each platform's crate for that platform only, at the version and from the source of its other NSH
crates (`nsh-core` and the rest; the CLI checks that they all match):

```toml
[target.'cfg(windows)'.dependencies]
nsh-platform-windows = { version = "0.6", default-features = false }

[target.'cfg(target_os = "macos")'.dependencies]
nsh-platform-macos = { version = "0.6", default-features = false }

[target.'cfg(target_os = "android")'.dependencies]
nsh-platform-android = { version = "0.6", default-features = false }
```

The host registers the crate's components when it makes each view, before the code holding the view registers its
own: a name registered on the view after that (`AppView::register_component`) replaces the crate's.

An nshm built on another nshm's native component lists that nshm in its own `nsh.json`, so that every app registers
the component ([Dependencies](./nshm.md#dependencies)).

In the [terminal](./tui.md) (`nsh run --target tui`, `nsh test --target tui`, `nsh package --target tui`) the platform
is `tui` and the components are those of `nsh_platform_tui`: a `NativeComponent` draws a ratatui widget into the Cells
of its area. The terminal runs on Linux, macOS and Windows, so this function compiles on all three, beside the
desktop's own: give it a name of its own, and depend on `nsh-platform-tui` there:

```rust
#[native_components(tui)]
fn tui_components(components: &nsh_platform_tui::Components) {
    components.register("embed.badge", Box::new(|| Box::new(TerminalBadge::default())));
}
```

```toml
[target.'cfg(any(target_os = "linux", target_os = "macos", windows))'.dependencies]
nsh-platform-tui = { version = "0.6", default-features = false }
```

## Rules and limits

- **Register before loading.** Factories apply to elements created after the registration. Register every name before
  `loadBundle` / `loadAssetBundle` / `run`, so the first frame finds them.
- **The container owns decoration and touches.** Background, borders, corner radius, shadows, opacity, transforms and
  `overflow: "hidden"` apply to the container NSH draws. Your view fills it and receives the touches that land inside.
- **Capabilities do not apply.** A registered component is the host app's own code; the
  [capabilities](./sandbox-and-capabilities.md) an app declares do not restrict what it does. If you embed apps you
  do not trust, only register components that are safe for them to use.
- **Keep the interface to data.** Props, event payloads and command arguments cross as JSON text; send identifiers and
  small values, not large blobs, on every change.
- **One bundle, both platforms.** Register the same names with the same props and events on iOS and Android, so one
  bundle runs on both.
- **Names under `nsh/` are NSH's.** NSH's own components (the system's tab bar of `nsh/mobile`'s `TabBar`) are
  registered under `nsh/`; name yours after your app or company (`embed.badge`), and a registration under `nsh/` logs
  a warning and keeps NSH's.

## See also

- [`nativeComponent` reference](../modules/nsh.md#nativecomponent-and-nativemodule)
- [Embedding in iOS apps](./ios.md) and [in Android apps](./android.md)
- [Architecture](./architecture.md): how props and events cross threads
