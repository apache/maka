---
title: 原生组件
description: 在 NSH 应用中使用宿主应用的视图（地图、播放器、任意 UIView 或 Android View），支持 props、事件、命令和尺寸上报。
order: 30
group: rust
---

# 原生组件

原生组件是由**嵌入方应用**按名称注册的视图：地图、相机预览、图表库，或者 iOS 上任意的 `UIView`、Android 上任意的
`android.view.View`、macOS 上任意的 `NSView`、Linux 上任意的 `gtk::Widget`，或者 Windows 上的 Direct2D 绘制或子 `HWND`。NSH 应用像使用其他元素一样使用它：Rust 应用用 `nsh_core::prelude` 的 `native(name)` 创建它，TSX 应用用 [`nativeComponent`](../modules/nsh.md#nativecomponent-and-nativemodule) 提供的 `nativeComponent()` 声明它。NSH
会把它和应用的其余部分一起布局，向它发送 props，把它的事件交给对应的处理函数，并转发通过 `ref` 发出的命令。

NSH 本身就用系统原生视图渲染，所以原生组件只是同一视图层级里多出来的一个子视图：不存在层级叠放问题，它会像 `<View>`
一样被裁剪、随内容滚动并接收触摸。

> [!NOTE]
> 原生组件由嵌入 NSH 的应用注册（[iOS](./ios.md)、[Android](./android.md)、[macOS](./macos.md#嵌入-mac-应用)、[Linux](./linux.md#嵌入-gtk-应用)、[Windows](./windows.md#嵌入-win32-应用)、[GPUI](./gpui.md#嵌入-gpui-应用)，以及 Web 页面，见[在网页上注册](#在网页上注册javascript)）；
> 在 Windows、macOS、Linux、iOS、Android 和终端里也可以由应用自己的 Rust crate 注册，开发宿主和打包出的应用（`nsh package`）会注册这些组件（见[从应用的 crate 注册](#从应用的-crate-注册)）。
> 没有任何地方注册的名称会渲染成一个空视图（并记录一次“未知名称”日志）。

## 整体流程

1. 宿主应用在它的 `NshAppView`（iOS）或 `NshView`（Android）上以某个名称（如 `"embed.badge"`）注册一个工厂。
   每个视图都有自己的注册表，没有任何全局状态。
2. NSH 应用为这个名称声明一个组件，列出它用到的 props 和事件。
3. 元素创建时，NSH 先创建一个容器视图（和普通视图一样负责装饰、定位和命中测试），再向工厂请求一个组件，并把组件的视图放进容器、铺满容器。
4. 组件创建后会立即收到所有 props，之后每当某个 prop 变化时再收到该 prop。
5. 组件可以发出事件、上报自身尺寸；应用通过 `ref` 调用它的命令。

## 在应用中使用组件

在 Rust 中，`native(name)` 创建这个元素：`.prop(name, value)` 给它一个 prop（`serde_json::Value`，或者它的 signal 或闭包，变化时重新发送），
`.on_native_event(..)` 以 `NativeEvent { name, data }` 接收它的事件，用 `.element_ref(&r)` 挂上的 `element_ref()` 的方法发送它的命令。
在 TSX 中，`nativeComponent()` 为这个名称声明一个组件，列出它用到的 props 和事件。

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

TSX 版本就是 `examples/embedded/App.tsx`，仓库里的两个嵌入示例运行的都是它。

### `nativeComponent(name, spec)`

```ts
function nativeComponent<P extends object = {}, E extends object = {}>(
  name: string,
  spec: NativeComponentSpec<P, E>,
): (props: NativeComponentProps<P, E>) => JSX.Element;
```

| 参数 | 类型 | 说明 |
|---|---|---|
| `name` | `string` | 宿主应用注册时使用的名称。请加上自己的前缀（`"maps.view"`、`"acme.chart"`），以保证名称唯一。 |
| `spec.props` | `readonly (keyof P & string)[]` | 组件自己的 props。只有这里列出的 props 才会发送到原生端。 |
| `spec.events` | `readonly (keyof E & string)[]` | 组件发出的事件。可选。 |

类型参数描述 props（`P`）以及每个事件的负载（`E`）。返回的组件接受：

- 组件自己的 props `P`；
- 每个事件对应一个处理函数：事件 `tap` 由 `onTap` 处理，`regionChange` 由 `onRegionChange` 处理（首字母大写并加上
  `on` 前缀）；
- `<View>` 能接受的一切（children 除外）：`style`、`class` / `classList`（[Tailwind](./tailwind.md)）、布局、
  无障碍 props、`testID`、`onLayout`、`ref`。这些作用于 NSH 绘制的容器，而不是组件本身。

原生组件是叶子节点：它不接受 children。

## Props

每个自有 prop 都以 JSON 形式发送，所以它的值可以是任意 JSON 值：字符串、数字、布尔值、`null`、数组和普通对象。props
和其他属性一样是响应式的：当 Rust 中 prop 的闭包（`.prop("text", move || json!(label.get()))`）或 TSX 的 `text={label()}` 读取了一个 signal，signal 变化时（且仅在此时）新值才会被发送。

| 应用中发生了什么 | 组件收到什么 |
|---|---|
| 元素被创建 | 组件创建后立即收到所有已设置的自有 prop |
| 某个 prop 的值变化 | 该 prop 及其新值 |
| 某个 prop 变为 `undefined` | 该 prop，但没有值（Swift 中为 `nil`，Java 中为 `null`） |
| 绑定到动画值的 prop 变化 | `setAnimatedNumber` / `setAnimatedColor`，在值变化的那些帧 |

Props 携带 JSON 值；接口只传数据（函数和类实例留在应用中）。

### props 如何到达

- **一次一个 prop。** `setProp` 每个 prop 调用一次，不会同时带几个 prop。同一次更新中两个 prop 变化时，组件收到两次调用。
- **没有设置顺序。** 不要依赖应用书写 prop 的顺序，也不要依赖创建时或同一次更新中各次调用的顺序。需要两个 prop 才能行动的组件（纬度和经度）在每次调用之后都必须是正确的。
- **相等的值会被丢弃。** 把 prop 设为它已有的值不会发送任何东西，所以组件无法区分“再次设置”和“没有变化”。

下面两种模式覆盖这些规则没有涉及的情况。组件每次都必须响应的值，即使它没有变化（把地图再次居中到同一个点、重播一段声音），用[命令](#命令)：命令不会被去重，并且在它之前做出的 prop 变更之后运行。组件必须一起读取的 props 做成一个对象值的 prop，它作为一次调用、带着一致的值到达：

```tsx
// 不要：<MapView latitude={lat()} longitude={lng()} />，它会以任意顺序到达两次调用。
<MapView center={{ latitude: lat(), longitude: lng() }} />;
map?.command("recenter"); // 对同一个 center 再次生效
```

### 动画 props

prop 也可以是一个动画值：`AnimatedValue`，或由它派生的节点（`interpolate`、滚动视图的 `scrollValue` 或
`pullValue`）。这时它不会以 JSON 发送：NSH 会绑定它，值每一帧变化时都会在 UI 线程直接交给组件，不经过 JS，所以组件能跟着拖动或下拉刷新。

```tsx
const pull = createAnimatedValue(0);
<Scroll pullValue={pull} refreshIndicator={{ height: 72 }} refreshing={refreshing()} onRefresh={refresh}>
  <Spinner progress={pull.interpolate({ inputRange: [0, 72], outputRange: [0, 1] })} />
</Scroll>
```

组件通过 `setAnimatedNumber(name, value)` 收到数值，通过 `setAnimatedColor(name, argb)` 收到颜色（`0xAARRGGBB`）；两者默认都以该数值调用
`setProp`，所以没有实现它们的组件也能收到值。Rust 组件实现 `set_animated_number` 和 `set_animated_color`，Rust 代码用
`native(name).bind_animated_prop("progress", &value)` 绑定 prop。重新给该 prop 一个普通值即解除绑定，并发送这个值。Web 上的组件不接收动画 prop。

## 事件

组件按名称发出事件，可附带一个 JSON 负载。NSH 把它投递到引擎线程，并用该负载调用对应的处理函数（在 Rust 中是那个 `on_native_event` 监听函数，带着事件的 `name` 和 `data`）：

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

事件是异步的：主线程从不等待应用的代码。如果组件必须当场做出决定（这个手势能否开始、这个区域能否改变），就只能在原生端根据之前收到的
props 来决定。

## 命令

命令式调用（缩放到某个点、开始播放、播放一段动画）通过元素的 ref 发起（Rust 中是 `element_ref()`，TSX 中是 `ref`）：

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

`command(name, args)`（TSX：`command(name, args?)`）把名称和参数（任意 JSON 值）发送给组件的 `command` 方法。命令会和在它之前做出的变更按顺序应用，所以紧跟在
prop 变更之后发出的命令能看到新的 prop。

## 尺寸

容器的布局方式与 `<View>` 相同：

- 样式给出了某个维度时（`width`、`height`、`flex: 1`、`alignSelf: "stretch"` 等），以样式为准。
- 样式未确定某个维度时，容器采用组件通过 `setSize` 上报的尺寸，就像图片采用它的固有尺寸一样。从不上报尺寸的组件在未确定的维度上尺寸为 0。

每当内容变化时，以点（iOS）或 dp（Android）为单位上报尺寸。上面的 badge 每次 `text` 变化时都会测量标签，并上报标签尺寸加上内边距，因此
`alignSelf: "flex-start"` 能让 badge 恰好与文字等宽。

## 键盘焦点

组件默认不是 Tab 停靠点。在元素上设置 `focusable`，它才进入 Tab 顺序：

```tsx
<DatePicker focusable value={date} />
```

NSH 的键盘焦点到达组件时，会调用 Rust 的 `NativeComponent::focus(direction)`（Java 为 `NshComponent.focus(int direction)`）。
Tab 进入时 `direction` 为 `FocusDirection::Forward`，Shift + Tab 为 `Backward`，`ref.focus()` 或点按为 `Programmatic`。
有自己原生控件的组件把焦点交给第一个、最后一个或当前的控件，并返回 `true`。焦点离开时调用 `blur()`。

组件自己的控件拿着按键时，Tab 离开最后一个控件后由组件交还焦点：`ComponentContext::focus_next()` 把 NSH 的焦点移到组件之后的停靠点，
`focus_previous()` 移到之前的停靠点（Java 为 `NshComponentContext.focusNext()` / `focusPrevious()`）。两者可在任意线程调用。

```rust
impl NativeComponent for DatePicker {
    fn focus(&mut self, direction: FocusDirection) -> bool {
        // Windows：对选择器窗口里的第一个或最后一个字段调用 SetFocus。
        self.focus_field(direction == FocusDirection::Backward);
        true
    }
}
// 在选择器自己的 Tab 处理里，越过最后一个字段时：
// self.context.focus_next();
```

Android 上的 Rust 方法和该 trait 的其他方法一样，还多一个 `JNIEnv` 参数。

## 在 iOS 上注册（Swift）

实现 `NshComponent`，并在 `NshAppView` 上注册一个工厂：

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

（`UIColor(hex:)` 是示例里的一个小工具函数，不属于 NativeShell。）

| API | 说明 |
|---|---|
| `NshAppView.register(component:_:)` | 以某个名称注册一个工厂 `(NshComponentContext) -> NshComponent`。此后每创建一个元素，它就生成一个组件。重复注册同一名称会替换工厂。 |
| `protocol NshComponent` | `var view: UIView`（铺满容器）、`setProp(_:_:)`、`command(_:_:)`（可选：默认实现忽略命令）。隔离在 main actor 上。 |
| `setProp(_ name: String, _ value: Any?)` | 值是 Foundation 的 JSON 对象：`String`、`NSNumber`、`[Any]`、`[String: Any]`、`NSNull`；prop 被移除时为 `nil`。 |
| `NshComponentContext.emit(_:_:)` | 发出一个事件；数据必须是 `JSONSerialization` 能接受的值（或 `nil`）。线程安全。 |
| `NshComponentContext.setSize(_:)` | 以点为单位上报组件自身的尺寸。线程安全。 |

## 在 Android 上注册（Java / Kotlin）

实现 `com.longbridge.nsh.NshComponent`，并在 `NshView` 上注册一个工厂：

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

用 Kotlin 写法相同：

```kotlin
nsh.registerComponent("embed.badge") { context -> Badge(context) }
```

| API | 说明 |
|---|---|
| `NshView.registerComponent(String name, NshComponent.Factory factory)` | 以某个名称注册一个工厂；此后每创建一个元素，它就生成一个组件（UI 线程）。 |
| `interface NshComponent` | `View view()`、`void setProp(String, Object)`、`default void command(String, Object)`、`default void destroy()`（元素已移除：被移除，或它的应用被 `NshView.destroy()` 停止、被再次加载替换；每个组件调用一次）。在 UI 线程上调用。 |
| `setProp` 的值 | `String`、`Number`、`Boolean`、`java.util.List`、`java.util.Map`；被移除时（或 JSON `null`）为 `null`。 |
| `NshComponentContext.getContext()` | 组件所在 `NshView` 的 context（即其 Activity 的），用于创建组件的视图、读取资源和获取系统服务；生命周期比组件长的对象应持有它的 `getApplicationContext()`。在 Native Shell 自己的 Activity 中，它是包着 Activity 的 `ContextWrapper`：系统因配置变化重建 Activity 时，应用继续运行，它随之换到新的 Activity；需要 `Activity` 时通过 `getBaseContext()` 取得，不要持有。可在任意线程调用。 |
| `NshComponentContext.emit(String event, Object data)` | 发出一个事件；`data` 使用同样的 Java 类型，或 `null`。可在任意线程调用。 |
| `NshComponentContext.setSize(float width, float height)` | 以 dp 为单位上报组件自身的尺寸。可在任意线程调用。 |

## 在网页上注册（JavaScript）

Web 后端没有原生视图层，页面在应用运行之前用 `player.registerComponent(name, factory)` 在播放器上按名称注册组件，就像原生应用在自己的视图上注册一样。
工厂收到 `ctx`，返回一个对象：`element` 是组件的 DOM 元素，NSH 把它放进容器并铺满（加上 `nsh-fill`）。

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

发布出去的应用页面没有自己的 `createPlayer`：它的[宿主模块](./web.md#宿主的函数)在应用启动前，在拿到的播放器上注册组件。
`nsh run --target web` 运行同一个模块；无界面的 `nsh test` 接受注册，但视图保持为空。

```js
// host.js（nsh.json 的 `web.host`）
export function createHost(player) {
  player.registerComponent("embed.badge", (ctx) => makeBadge(ctx));
  return { call: (name, args) => callHost(name, args) };
}
```

| 接口 | 说明 |
|---|---|
| `player.registerComponent(name, factory)` | 为之后创建的元素注册 `factory`，替换同名的；名称以 `nsh/` 开头或工厂不是函数时抛出异常。 |
| `factory(ctx)` | 元素创建时调用，返回 `{ element, setProp, command?, destroy? }`；抛错或没有 `element` 时视图保持为空，并记录一条错误。 |
| `setProp(name, value)` | 创建后立即收到全部 props，之后每次变化收到变化的那个；值是 JSON 值，被移除时为 `undefined`。 |
| `command(name, args)` | 应用通过 `ref.command(name, args)` 调用。 |
| `destroy()` | 元素被移除或应用停止时调用，之后 NSH 移除 `element`。 |
| `ctx.emit(name, data)` | 发出一个事件，应用的 `on<Name>` 收到 `data`。`destroy` 之后调用无效。 |
| `ctx.setSize(width, height)` | 以 CSS 像素上报组件自身的尺寸。 |

Web 上的组件不接收动画 prop（`setAnimatedNumber` / `setAnimatedColor`），页面不能注册 `nsh/` 下的名称。

## 从 Rust 注册

从 Rust 嵌入 iOS 运行时（`nsh-platform-ios`）的应用，在 `AppView` 上注册一个 `NativeComponent`：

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

`ComponentContext::emit(name, data)` 发送一个事件（`data` 是 `serde_json::Value`），`set_size(width, height)`
上报尺寸；两者都可以在任意线程调用。

## 在 macOS 上注册（Rust）

在 macOS 上，组件是一个 `NSView`，注册在 `nsh-platform-macos` 的 [`AppView`](./macos.md#嵌入-mac-应用) 上：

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
        // 可选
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

视图会铺满 NSH 布局出的容器；与 iOS 一样，`ComponentContext::emit` 和 `set_size`（单位为点）可在任意线程调用。请在
`AppView::load` 之前注册；注册表属于一个 `AppView`（以及用同一个 `AppOptions` 创建的视图）。

## 在 Linux 上注册（Rust）

在 Linux 上，组件是一个 GTK 控件，注册在 `nsh-platform-linux` 的 [`AppView`](./linux.md#嵌入-gtk-应用) 上：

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

控件会铺满 NSH 布局出的容器；与 iOS 一样，`ComponentContext::emit` 和 `set_size`（单位为点）可在任意线程调用。请在
`AppView::load` 之前注册。注册表属于一个 `AppView`（以及用同一个 `AppOptions` 创建的视图，注册表就是它的 `components` 字段）。

## 在 Windows 上注册（Rust）

在 Windows 上，NSH 用 Direct2D 自己绘制所有视图，因此组件要么用 Direct2D 绘制在它的容器里（`draw`），要么提供一个自己的窗口
（`window`：地图控件、第三方视图），注册在 `nsh-platform-windows` 的 [`AppView`](./windows.md#嵌入-win32-应用) 上：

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

/// 一个按 `on` 属性填充颜色的方块。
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
        // 可选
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

`draw` 在窗口的每一帧都会调用，坐标为视图自身的坐标（点），并裁剪到视图边界；显示的内容变化时调用 `ComponentContext::redraw`。
绘制出来的组件会像普通视图一样被遮挡、裁剪和变换，触摸由它的容器接收。通过 `window` 返回子窗口的组件会随视图移动、裁剪和隐藏，
自己接收输入，并位于 NSH 绘制的所有内容之上（绘制在它上方的 NSH 内容会被遮住，和 Web 视图一样）。`ComponentContext::emit`、`set_size`（单位为点）和 `redraw` 可以在任意线程调用。请在 `AppView::load` 之前注册；注册表属于一个 `AppView`（以及用同一个 `AppOptions` 创建的视图）。

提供合成 visual 的组件（`composed()` / `visual()` / `placed(&mut self, at: Option<Placement>)`）收到的 `Placement::size`、`clip` 和 `radii` 已经是物理像素，无需再乘缩放比即可确定 swap chain 尺寸。如果组件需要所在窗口的逻辑点到物理像素的缩放比（用于文字、线宽或把 `Pointer` 的点坐标换算成像素），可以通过 `currentWindow()` 搭配 `pixelRatio()` 兜底作为 prop 传入（Rust 侧对应 `current_window().state()` 的 `scale_factor`，回退到 `pixel_ratio()`），或在传给 `run_on_main_thread` 的回调中用应用传入的元素 `ref` 节点读取 `nsh_platform_windows::element_bounds(node)`：

```tsx
import { pixelRatio } from "nsh";
import { currentWindow } from "nsh/desktop";

function Preview() {
  const win = currentWindow(); // 渲染期间读取当前窗口
  return <MyComponent scale={win.state()?.scaleFactor ?? pixelRatio()} />;
}
```

`currentWindow()` 会跟随视图树返回各自所在窗口的缩放比，窗口跨屏改变 DPI 时 `state()` 会响应式更新。在嵌入宿主应用的 `AppView` 中（以及窗口首次显示之前），`state()` 为 `null`，此时由 `pixelRatio()` 提供视图缩放比；如果宿主应用设置了界面缩放（`set_ui_scale`），`pixelRatio()` 会包含该缩放，而 `element_bounds` 返回不含界面缩放的缩放比。由于该 prop 可能比 `placed` 早一帧或晚一帧到达，组件应在 `set_prop("scale", ..)` 更新时触发重绘。

组件还可以通过 `wheel` 接收落在它上面的鼠标滚轮和触控板滚动（比如图片查看器用它来缩放）。它收到的 `Wheel` 包含指针位置
（`x`、`y`，组件自身坐标，单位为点）、以点为单位的距离（`dx`、`dy`，向右、向下为正，和滚动视图移动内容的方向一致）、以滚轮刻度
为单位的距离（`notches_x`、`notches_y`，精确触控板和高分辨率滚轮会给出小数）、是否为细粒度滚动（`precise`），以及按下的修饰键
（`shift`、`ctrl`、`alt`）。接收了这次滚动就返回 `true`；其余的滚动交给外层的滚动视图，默认全部交给它们。滚动视图已经开始的
一次滚动会一直留在那个视图上。Ctrl + 滚轮也是精确触控板的捏合手势，Shift + 滚轮按滚轮原本发送的方向到达（`dy`，`shift` 为真）：

```rust
use nsh_platform_windows::Wheel;

impl NativeComponent for ImageView {
    // draw、set_prop……

    fn wheel(&mut self, event: &Wheel) -> bool {
        if !event.ctrl {
            return false; // 交给外层的滚动视图
        }
        // 每个刻度缩放 √2 倍，以指针为中心。
        let factor = 2f32.powf(-event.notches_y / 2.0);
        self.zoom_about(event.x, event.y, factor);
        self.context.redraw();
        true
    }
}
```

绘制型组件也可以在自己有可命中内容的地方（比如画在图片上的标注）接收按下、移动和松开。`hit` 对每个点询问，默认返回
`false`，此时按下仍交给视图的处理器（`onPress`、`onMouseMove`）。返回 `true` 的地方，`pointer` 会收到 `Pointer`
（`kind`：`Down`、`Move`、`Up`、`Cancel`、`Leave`；`x`、`y` 为组件坐标的点；`clicks`；`shift`、`ctrl`、`alt`）：它接下的按下之后，
移动和松开会一直送给它直到松开，即使移出边界；没有按键时，鼠标在它命中的区域上移动时收到移动，离开时收到 `Leave`。它返回
`false` 的按下会交给下面的视图。只有左键会送给它，右键和上下文菜单仍归视图。`cursor` 设置它命中区域上的光标：

```rust
use nsh_platform_windows::{Cursor, Pointer, PointerKind};

impl NativeComponent for ImageView {
    // draw、set_prop、wheel ……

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

## 在 Android 上注册（Rust）

在 Android 上，组件是通过 JNI 创建的 `View`，注册到[应用 crate](#从应用的-crate-注册) 的 `Components` 上。组件若要在自己里面运行
另一个应用（例如小程序），就持有一个 `AppView`，它是 [`NshView`](./android.md#nshview) 的 Rust 一侧：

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
        // 小程序的 `host.call("greet", { name })`。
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

`SurfaceOptions` 还可以设置小程序的限额、授予的能力、数据和缓存目录以及原生组件；`AppView` 另有 `run`（运行 Rust 应用的根组件）、
`set_theme_overrides`、`set_locale`、`set_font_scale` 和 `set_additional_safe_area_insets`。请在 UI 线程上创建、使用和释放它，
组件的方法就在该线程上运行。释放 `AppView` 会停止其中的应用。

## 在 GPUI 上注册（Rust）

在 GPUI 应用里，组件本身就是 GPUI 内容：`render` 返回要绘制的元素，NSH 按容器的位置和大小为它布局，并在绘制容器的地方绘制它。
组件注册在 `nsh-platform-gpui` 的 [`AppView`](./gpui.md#嵌入-gpui-应用) 上：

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

容器可见时，界面每绘制一帧都会调用 `render`。组件显示的内容变化时，调用 `ComponentContext::redraw`。如果元素显示的是一个
`Entity`，它收到 notify 后会自己重绘。`set_prop` 和 `command` 会拿到组件所在的 `Window` 和 `App`，所以组件可以包装一个现有的视图
`Entity`，并在这两个方法里更新它。

需要键盘输入的组件从 `focus_handle()` 返回焦点句柄，这样就能加入 Tab 顺序。只负责显示的组件让 `takes_pointer()` 返回 `false`，
鼠标事件就仍归它上方的 NSH 内容。`emit`、`set_size` 和 `redraw` 可以在任意线程调用。

`register_component` 只对调用之后创建的元素生效，所以要在应用创建这个组件的元素之前注册。每个 `AppView` 都有自己的注册表。

## 从应用的 crate 注册

带有自己 Rust crate 的应用（`nsh.json` 的 `"rust"`，见 [Rust](./rust.md)）可以在这个 crate 里注册原生组件，NSH 为应用构建的宿主都会用到它们：
`nsh run` 和 `nsh test --target` 的开发宿主，以及 `nsh package` 打包出的应用。在 crate 根（`lib.rs`）放一个带
`#[native_components(<platform>)]` 的函数，把组件注册到该平台的 `Components` 上；宿主创建每个视图时都会调用它，就像嵌入应用在自己的 `AppView` 上注册一样：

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

平台可以是 `windows`、`macos`、`linux`、`ios` 或 `android`，对应的组件分别来自 `nsh_platform_windows`、`nsh_platform_macos`、
`nsh_platform_linux`、`nsh_platform_ios`（见上面各节）以及 `nsh-platform-android`（`nsh::Components`、`nsh::NativeComponent` 及其 JNI 接口）。这个函数只在它的平台上编译，所以 crate 为支持的每个平台各写一个，注册相同的名称，
并且只在对应平台上依赖该平台的 crate，版本和来源与它的其他 NSH crate（`nsh-core` 等）相同（CLI 会检查它们是否一致）：

```toml
[target.'cfg(windows)'.dependencies]
nsh-platform-windows = { version = "0.6", default-features = false }

[target.'cfg(target_os = "macos")'.dependencies]
nsh-platform-macos = { version = "0.6", default-features = false }

[target.'cfg(target_os = "android")'.dependencies]
nsh-platform-android = { version = "0.6", default-features = false }
```

宿主在创建每个视图时注册 crate 的组件，早于持有该视图的代码自己的注册：之后在视图上注册的同名组件（`AppView::register_component`）会替换 crate 的。

如果 nshm 用到另一个 nshm 的原生组件，要在自己的 `nsh.json` 里列出那个 nshm，这样每个应用都会注册该组件（[依赖](./nshm.md#依赖)）。

在[终端](./tui.md)里（`nsh run --target tui`、`nsh test --target tui`、`nsh package --target tui`），平台是 `tui`，组件来自
`nsh_platform_tui`：`NativeComponent` 把一个 ratatui 组件绘制到它所在区域的 Cell 中。终端在 Linux、macOS 和 Windows 上运行，
所以这个函数在这三个系统上都会编译，与该桌面平台自己的函数并存：请给它另起一个名字，并在这些系统上依赖 `nsh-platform-tui`：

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

## 规则与限制

- **先注册，再加载。** 工厂只对注册之后创建的元素生效。请在 `loadBundle` / `loadAssetBundle` / `run` 之前注册所有名称，这样第一帧就能找到它们。
- **装饰和触摸归容器管。** 背景、边框、圆角、阴影、不透明度、变换以及 `overflow: "hidden"` 都作用于 NSH 绘制的容器。你的视图铺满容器，并接收落在其中的触摸。
- **能力声明不适用。** 注册的组件是宿主应用自己的代码；应用声明的[能力](./sandbox-and-capabilities.md)限制不了它做什么。如果你嵌入的是不受信任的应用，就只注册那些可以放心让它们使用的组件。
- **接口只传数据。** Props、事件负载和命令参数都以 JSON 文本跨越边界；每次变更时传递标识符和小数据，而不是大块数据。
- **一个 bundle，两个平台。** 在 iOS 和 Android 上用相同的 props 和事件注册相同的名称，同一个 bundle 就能在两个平台上运行。
- **`nsh/` 下的名称属于 NSH。** NSH 自己的组件（`nsh/mobile` 的 `TabBar` 所用的系统标签栏）注册在 `nsh/` 下；请用你的应用或公司来命名自己的组件（`embed.badge`），在 `nsh/` 下注册会记录一条警告，并保留 NSH 的组件。

## 另请参阅

- [`nativeComponent` 参考](../modules/nsh.md#nativecomponent-and-nativemodule)
- [嵌入 iOS 应用](./ios.md)和[嵌入 Android 应用](./android.md)
- [架构](./architecture.md)：props 和事件如何跨线程传递
