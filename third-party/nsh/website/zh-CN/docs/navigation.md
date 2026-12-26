---
title: 导航
description: 用 createNavStack、NavStack 和 NavPage 构建原生导航栈，各平台的标题栏，用 popOnBack 把用户留在当前页面，对话框，以及 Android 返回键。
order: 40
group: interaction
---

# 导航

`nsh_base`（TSX：`nsh/base`）提供原生的导航栈和原生的对话框。导航栈（Rust 中是 `nav_stack()`，TSX 中是 `NavStack`）在 iOS 上是 UINavigationController，带有它的标题栏、侧滑返回和大标题；在 Android 上是带工具栏、支持预测性返回的页面栈；在桌面和 Web 上，每个页面显示应用自己绘制的标题栏。路由保存在你的状态中；栈把每个路由渲染为一个页面，只要路由还在栈里，页面就保持挂载，状态也随之保留。

在 Rust 中，在 prelude 旁按名字导入这些构建函数（`use nsh_base::{dialog, nav_page, nav_stack};`；系统提示框是 `nsh_base::alert_dialog()`）。路由是一个 signal，栈的子元素就是它的页面，每个路由一个，按 key 保持（`each`）：放入页面即压入，移出即弹出。在 TSX 中，`createNavStack` 保存路由，`NavStack` 渲染它们。

```tsx tabs
import { mount, Scroll, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";
import { Window } from "nsh/desktop";

type Route = { name: "inbox" } | { name: "message"; id: number };

const nav = createNavStack<Route>([{ name: "inbox" }]);

// 桌面和 Web 上页面的标题栏；iOS 和 Android 显示系统标题栏，取自 `title`。
function Header(props: { title: string }) {
  return (
    <View class="h-12 flex-row items-center gap-3 border-b border-gray-200 px-4">
      <If when={nav.routes().length > 1}>
        <Text role="button" onPress={() => nav.pop()} class="text-blue-600 active:opacity-60">
          Back
        </Text>
      </If>
      <Text style={{ fontSize: 17, fontWeight: "600" }}>{props.title}</Text>
    </View>
  );
}

function Inbox() {
  return (
    <NavPage title="Inbox" header={<Header title="Inbox" />}>
      <Scroll style={{ flex: 1 }}>
        <Each of={[1, 2, 3, 4, 5]}>
          {(id) => (
            <View onPress={() => nav.push({ name: "message", id: id() })} class="p-4 active:bg-gray-100">
              <Text>Message {id()}</Text>
            </View>
          )}
        </Each>
      </Scroll>
    </NavPage>
  );
}

function Message(props: { id: number }) {
  return (
    <NavPage title={`Message ${props.id}`} header={<Header title={`Message ${props.id}`} />}>
      <View style={{ flex: 1, padding: 16 }}>
        <Text>The body of message {props.id}.</Text>
      </View>
    </NavPage>
  );
}

function App() {
  return (
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => {
        switch (route.name) {
          case "inbox":
            return <Inbox />;
          case "message":
            return <Message id={route.id} />;
        }
      }}
    </NavStack>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::{nav_page, nav_stack};
use nsh_core::prelude::*;

#[derive(Debug, Clone, PartialEq)]
enum Route {
    Inbox,
    Message(u32),
}

/// 桌面和 Web 上页面的标题栏；iOS 和 Android 显示系统标题栏，取自 `title`。
fn header(routes: Signal<Vec<Route>>, title: &'static str) -> impl IntoElement {
    view()
        .h(px(48.0))
        .flex_row()
        .items_center()
        .gap_3()
        .border_b_1()
        .border_color(rgb(0xe5e7eb))
        .px_4()
        .child(when(
            move || routes.with(|r| r.len() > 1),
            move || {
                text("Back")
                    .role(AccessibilityRole::Button)
                    .on_press(move || routes.update(|r| { r.pop(); }))
                    .text_color(rgb(0x2563eb))
                    .active(|s| s.opacity(0.6))
            },
        ))
        .child(text(title).text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD))
}

fn inbox(routes: Signal<Vec<Route>>) -> NavPage {
    nav_page()
        .title("Inbox")
        .header(header(routes, "Inbox"))
        .child(scroll().flex_1().children((1..=5).map(move |id| {
            view()
                .on_press(move || routes.update(|r| r.push(Route::Message(id))))
                .p_4()
                .active(|s| s.bg(rgb(0xf3f4f6)))
                .child(text(format!("Message {id}")))
        })))
}

fn message(routes: Signal<Vec<Route>>, id: u32) -> NavPage {
    nav_page()
        .title(format!("Message {id}"))
        .header(header(routes, "Message"))
        .child(view().flex_1().p(px(16.0)).child(text(format!("The body of message {id}."))))
}

#[component]
pub fn App() -> impl IntoElement {
    let routes = signal(vec![Route::Inbox]);
    nav_stack().flex_1().child(each(
        move || routes.get(),
        |route: &Route| format!("{route:?}"),
        move |route, index| {
            let page = match route.get_untracked() {
                Route::Inbox => inbox(routes),
                Route::Message(id) => message(routes, id),
            };
            // 用户以原生方式返回：移除这个路由（以及它上面的路由）。
            page.on_dismiss(move || routes.update(|r| r.truncate(index.get_untracked())))
        },
    ))
}
```

<a id="the-stacks-state"></a>

## 栈的状态

在 Rust 中，路由就是你自己的 signal（`signal(vec![..])`，或整个应用都能访问的 `global::<Routes>()`），压入、弹出和替换就是更新它：`routes.update(|r| r.push(route))`、`r.pop()`、`r.truncate(1)`、`routes.set(..)`。每个页面的 key（这里是路由的 `Debug` 文本）告诉栈哪个页面是哪个，所以路由保留的页面会保留状态；可能重复的路由要给一个唯一的 key。处理每个页面的 `on_dismiss`：用户以原生方式返回了，这个路由（连同它上面的路由）要从你的 signal 中移除。

在 TSX 中，`createNavStack(routes)` 用一个从底到顶的路由数组创建栈的状态。路由可以是任何值（字符串、对象，或者像上面那样的可辨识联合类型），每次 push 都是一个独立的页面，同一个路由 push 两次也一样。状态只创建一次，放在模块顶层或根组件中，在需要导航的页面里导入它。

| 成员 | 说明 |
|---|---|
| `routes()` | 从底到顶的路由（响应式）。 |
| `push(route)` | 压入一个页面。 |
| `pop(count?)` | 弹出 `count` 个页面（默认 1）；至少保留一个。 |
| `popToRoot()` | 回到第一个页面。 |
| `replace(route)` | 替换栈顶页面。 |
| `setRoutes(routes)` | 替换页面，例如登录之后；保留下来的路由（同一个值）保留它的页面和状态。 |
| `remove(route)` | 移除 `route` 最上面的那个页面，无论它在哪个位置。 |

要一开始就处在多层深处，多传几个路由：`createNavStack<Route>([{ name: "inbox" }, { name: "message", id: 3 }])`。

当用户以原生方式离开页面时（标题栏的返回按钮、iOS 侧滑返回、Android 返回键或返回手势、桌面的返回键和鼠标返回键、浏览器的返回按钮），TSX 的栈会自动从状态中移除对应路由，所以 `routes()` 总是与屏幕上的内容一致；Rust 的页面像上面那样用 `on_dismiss` 报告。

路由携带页面需要的数据。gallery 示例应用推送的路由直接保存创建页面的函数，页面很多时路由类型依然很小：

```ts tabs
import { type JSX } from "nsh";
import { createNavStack } from "nsh/base";

export type Route = { name: "home" } | { name: "page"; page: () => JSX.Element };
export const nav = createNavStack<Route>([{ name: "home" }]);

// 在别处： nav.push({ name: "page", page: Settings });
```

```rust tabs
use std::rc::Rc;

use nsh_core::prelude::*;

/// 一个压入的页面：它的 key（在栈中唯一）和创建它的函数。
#[derive(Clone)]
pub struct Route {
    pub key: SharedString,
    pub page: Rc<dyn Fn() -> NavPage>,
}

impl PartialEq for Route {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

/// 压入的页面，从底到顶：整个应用共用一个 signal。
#[derive(Default, Clone)]
pub struct Routes(pub Vec<Route>);

pub fn routes() -> Signal<Routes> {
    global::<Routes>()
}

// 在别处： routes().update(|r| r.0.push(Route { key: "settings".into(), page: Rc::new(settings) }));
```

## NavStack

在 Rust 中，`nav_stack()` 是一个视图，它的子元素就是它的页面，从底到顶；像任何视图一样设置样式（`.flex_1()`）。在 TSX 中：

| 属性 | 类型 | 说明 |
|---|---|---|
| `state` | `NavStackState<R>` | 要显示的路由。 |
| `children` | `(route: R, index: Accessor<number>) => JSX.Element` | 渲染一个路由；返回 `<NavPage>` 以设置它的标题栏。 |
| `style`、`class` | | 栈自身的样式（通常是 `flex: 1`）。 |
| `onChange` | `({ routes }) => void` | 路由变化了：应用压入、弹出、替换或设置了路由，或用户从某个页面返回。它在变化渲染之后运行，栈最初的路由不触发它。 |

渲染函数在每个路由被压入时运行一次；`route` 是原始值，`index()` 是它当前的位置。返回值成为页面内容。返回 `<NavPage>` 可以设置标题栏；返回其他内容时会自动包在一个使用默认选项的页面里。

只要路由还在栈中，页面就保持挂载：返回时，上一个页面与离开时完全相同，包括滚动位置、输入框和 signal。路由离开栈时，页面的 [`cleanup`](./reactivity.md) 处理函数会运行。

应用在 `onChange` 里跟随自己的导航：统计页面、保存路由以便恢复，或者给每个页面一个地址。[`UrlScheme`](../modules/nsh.md#urlscheme) 在每个平台上都保存着应用的地址：应用用 `UrlScheme.url()` 构建最初的路由，在 `onChange` 里用 `UrlScheme.setUrl` 设置顶层页面的地址，在 Web 上它就是浏览器显示的地址。栈说明不了的情况，即在页面相同的记录之间后退或前进，以 `UrlScheme.on("change")` 告诉应用；没有自己页面的地址（标签页、筛选）用 `UrlScheme.setUrl(url, { history: "push" })` 成为这样一条记录。

<a id="navpage-and-the-header"></a>

## NavPage 与标题栏

页面（Rust 中是 `nav_page()`，TSX 中是 `NavPage`）包裹页面内容并携带它的标题栏。iOS 和 Android 显示系统标题栏，由标题和标题栏选项设置。桌面和 Web 显示页面的标题栏插槽（`.header(..)`，TSX 的 `header`），即应用自己的视图，放在页面顶部：与页面同宽，高度由它自己的布局决定，内容位于它下方。像上面的例子那样两者都给，页面在每个平台上都显得自然。所有选项都是响应式的：改变 signal，标题栏随之更新。

在 Rust 中，下表的每个属性都是 `nav_page()` 上蛇形命名的方法：`.title(..)`、`.header(..)`、`.header_visible(..)`、`.header_transparent(..)`、`.header_shadow_visible(..)`、`.header_background_on_scroll(..)`、`.header_style_with(..)`、`.header_style(..)`、`.header_back_visible(..)`、`.header_left(..)`、`.header_right(..)`、`.header_title(..)`、`.header_large_title(..)`、`.header_back_title(..)`、`.header_right_items(..)`、`.animation(ScreenAnimation::Fade)`、`.status_bar(..)`、`.pop_on_swipe(..)`、`.pop_on_back(..)`、`.on_back_press(..)`、`.on_dismiss(..)`；它的子元素就是页面内容。

| 属性 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| `header` | `JSX.Element` | | 桌面和 Web：页面的标题栏，由应用绘制（标题、返回按钮、工具栏按钮）。 |
| `title` | `string` | | iOS 和 Android：系统标题栏的标题。 |
| `headerVisible` | `boolean` | `true` | iOS 和 Android：显示系统标题栏。 |
| `headerTransparent` | `boolean` | `false` | iOS 和 Android：内容延伸到标题栏下方。 |
| `headerShadowVisible` | `boolean` | `true` | iOS：标题栏下方的细线。设为 `false` 时标题栏没有这条线，同 iOS 26 系统自带的标题栏。Android 的标题栏没有这条线。 |
| `headerTitleAlign` | `"left" \| "center"` | `"left"` | Android：标题在标题栏里的位置，靠起始边或在两侧按钮之间居中。iOS：系统导航栏总是居中，忽略此值。 |
| `headerBackgroundOnScroll` | `boolean` | `false` | iOS 和 Android：配合 `headerTransparent`，内容停在顶端时标题栏是透明的，内容滚到标题栏下面后显示标题栏的背景。标题栏跟随从页面顶端开始、露出最多的那个可见滚动视图。其他平台忽略。 |
| `headerStyle` | `{ backgroundColor?, color?, tintColor? }` | | iOS 和 Android：标题栏背景色、标题颜色（`color`）和按钮颜色（`tintColor`）。 |
| `headerClass` | `string` | | 用类名设置同样的颜色：`bg-*`、标题用 `text-*`、按钮用 `tint-*`；`headerStyle` 优先。 |
| `headerBackVisible` | `boolean` | `true` | iOS 和 Android：显示返回按钮。 |
| `headerLeft` | `JSX.Element` | | iOS 和 Android：标题栏开头的视图（替换返回按钮）。它们什么都不显示（宽度为 0）时，标题栏那里没有按钮。 |
| `headerRight` | `JSX.Element` | | iOS 和 Android：标题栏末尾的视图。它们什么都不显示（宽度为 0）时，标题栏那里没有按钮，内容回来时按钮也回来。 |
| `ios={{ headerRightSystemItem }}` | `"add" \| "done" \| "close" \| "edit" \| "compose" \| "search" \| "share" \| "trash" \| "save" \| "cancel"` | | iOS：在标题栏末尾显示 UIKit 自带的按钮（系统的外观、图标或文字），代替 `headerRight` 的视图；按下它就是按下 `headerRight` 里第一个可按的视图，所以那里要放一个。Android 照常显示 `headerRight`。 |
| `ios={{ headerLeftSystemItem }}` | 同 `headerRightSystemItem` | | iOS：同上，放在标题栏开头，按下即按下 `headerLeft`。 |
| `ios={{ headerRightSymbol }}` | `string` | | iOS：在标题栏末尾显示 UIKit 自带的按钮，图标是该名称的 SF Symbol（如 `"slider.horizontal.3"`），代替 `headerRight` 的视图；按下它就是按下 `headerRight` 里第一个可按的视图，VoiceOver 读的也是那个视图的标签。`headerRightSystemItem` 优先；SF Symbols 里没有的名称照常显示 `headerRight`。Android 照常显示 `headerRight`。 |
| `ios={{ zoomTransition }}` | `string` | | iOS 18 及以上：页面从下层页面里、在页面的 `sharedScope` 中带这个 `sharedElement` / `sharedBounds` 键的视图放大进入，返回时缩回到它，与 UIKit 的 `preferredTransition = .zoom` 相同；滑动返回和捏合都跟手。没有正在显示的对应视图、更早的 iOS 和其他平台上，页面按 `animation` 转场。 |
| `ios={{ headerLeftSymbol }}` | `string` | | iOS：同上，放在标题栏开头，按下即按下 `headerLeft`。 |
| `ios={{ headerRightItems }}` | `HeaderItem[]` | | iOS：在标题栏末尾显示多个 UIKit 按钮（第一个在最右侧）。每个按钮展示 `systemItem`、`symbol` 或 `label` 之一（没有系统项和图标时，`label` 是按钮标题；否则是 VoiceOver 标签）；`symbol` 按钮可再加 `title`，显示在同一个按钮里图标的后面（没设 `label` 时 VoiceOver 读它）。iOS 26 起相邻按钮共用一块玻璃胶囊；`sharesBackground: false` 让按钮单独一块（更早的 iOS 忽略它）。`badge` 是按钮角上的角标：一段文字，例如 `"3"` 或 `"New"`，或者 `""` 表示没有文字的角标，即一个小圆点；不设置（默认）则不显示（iOS 26 起；更早的版本在 SF Symbols 有对应角标变体时，让图标按钮显示该变体，例如 `bell` 显示 `bell.badge`，角标为红色，其他按钮不显示角标）。可设可选的 `key`（更新时保持同一个 `UIBarButtonItem`；也是它的无障碍标识，测试用 `id:<key>` 按它）、`disabled`、`onPress`（没有菜单时）和 `menu`（`nsh/desktop` 的 [`MenuItem`](../modules/nsh-desktop.md#menu-items)：`onSelect`、`destructive`、`inline`、`symbol`）。非空列表优先于 `headerRightSystemItem` / `headerRightSymbol`，且不把 `headerRight` 的视图放进 iOS 标题栏（Android、桌面和 Web 仍用 `headerRight` 作后备）。空列表表示未设置。 |
| `ios={{ headerLeftItems }}` | `HeaderItem[]` | | iOS：同上，在标题栏开头（第一个在最左侧，有返回按钮时排在它后面）；非空列表优先于 `headerLeftSystemItem` / `headerLeftSymbol`，且不把 `headerLeft` 的视图放进 iOS 标题栏。 |
| `headerTitle` | `JSX.Element` | | iOS 和 Android：替换标题的视图。 |
| `headerLargeTitle` | `boolean` | `false` | iOS：大标题，内容滚动时缩进标题栏。 |
| `headerBackTitle` | `string` | | 返回到本页面的返回按钮上的文字（iOS；Android 的向上箭头把它读给屏幕阅读器）。 |
| `animation` | `"default" \| "slide" \| "fade" \| "shared" \| "none"` | `"default"` | 页面进入和离开的方式。`"default"` 在移动端是系统自带的转场，在桌面端没有动画；`"slide"` 让页面在桌面端也滑入。 |
| `statusBar` | `{ foreground?, hidden?, animated? }` | | iOS 和 Android：页面在最上层时的状态栏（[状态栏](../modules/nsh-base.md#status-bar)）。 |
| `popOnSwipe` | `boolean` | `true` | 交互式返回手势（iOS 侧滑返回、Android 预测性返回）会返回，页面跟随手指（见[跟随返回手势](#跟随返回手势)）。返回按钮无论如何都会返回。 |
| `popOnBack` | `boolean` | `true` | 每一种返回方式都会弹出页面：返回按钮、Android 返回键、桌面的返回键、浏览器的返回按钮和侧滑。 |
| `onBackPress` | `() => void` | | 用户在页面上按了返回，无论 `popOnBack` 是否让它弹出。 |
| `onDismiss` | `() => void` | | 用户弹出了页面；路由已被移除。 |
| `style`、`class` | | | 页面的内容视图。 |

在 iOS 上，多个系统尾部按钮（可带原生菜单）可以代替 `headerRight`。每个按钮和每个菜单项各自带处理器（`onPress` / `onSelect`）；平台把它们报告为根上的菜单事件，与桌面菜单同一条路径：

```tsx
<NavPage
  title="密钥"
  headerRight={<Text onPress={onEdit}>编辑</Text>}
  ios={{
    headerRightItems: [
      { key: "edit", systemItem: "edit", onPress: onEdit },
      {
        key: "more",
        symbol: "ellipsis.circle",
        label: "More",
        menu: [
          { label: "分享", symbol: "square.and.arrow.up", onSelect: share },
          {
            label: "危险",
            inline: true,
            submenu: [
              { label: "删除", destructive: true, onSelect: remove },
            ],
          },
        ],
      },
    ],
  }}
/>
```

在 TSX 里，菜单展开后，即使你更新或清空了 `headerLeftItems` 或 `headerRightItems`，用户选中菜单项时仍会调用原来那个菜单项的 `onSelect`。页面销毁后，尚未送达的选择不会再触发回调。

在 Rust 里用 `nsh_core::element::header::HeaderItem` 和 `nsh_core::element::desktop::MenuItem` 构建同样的列表：

```rust
use nsh_base::nav_page;
use nsh_core::element::{desktop::MenuItem, header::HeaderItem, HeaderSystemItem};

nav_page()
    .header_right_items(vec![
        HeaderItem::system(HeaderSystemItem::Edit)
            .key("edit")
            .on_press(on_edit),
        HeaderItem::new("Filter").key("filter").on_press(on_filter),
        HeaderItem::symbol("ellipsis.circle")
            .key("more")
            .label("More")
            .menu([
                MenuItem::new("Share")
                    .symbol("square.and.arrow.up")
                    .on_select(share),
                MenuItem::submenu("Danger", [
                    MenuItem::new("Delete").destructive(true).on_select(remove),
                ])
                .inline(true),
            ]),
    ])
```

`headerRight` 仍是 Android、桌面和 Web 的后备。非空的 `headerRightItems` 优先于 `headerRightSystemItem` 和 `headerRightSymbol`。

`headerLeftItems` 在标题栏开头做同样的事，后备是 `headerLeft`。按钮可以同时显示图标和标题，例如菜单按钮后面跟一个单独成块的升级按钮：

```tsx
<NavPage
  headerLeft={<Text onPress={openMenu}>Menu</Text>}
  ios={{
    headerLeftItems: [
      { key: "menu", symbol: "line.3.horizontal", label: "Menu", onPress: openMenu },
      { key: "upgrade", symbol: "sparkle", title: "Upgrade", sharesBackground: false, onPress: upgrade },
    ],
  }}
/>
```

Rust 写法：`.header_left_items(vec![HeaderItem::symbol("line.3.horizontal").label("Menu").on_press(open_menu), HeaderItem::symbol_title("sparkle", "Upgrade").shares_background(false).on_press(upgrade)])`。

角标用来提示按钮有新内容，例如铃铛上的未读圆点，也可以显示一段短文字，例如数字。用 signal 设置它，同一个按钮会原地更新：

```tsx
const unread = signal(0);

<NavPage
  ios={{
    headerRightItems: [
      {
        key: "inbox",
        symbol: "bell",
        label: "Inbox",
        badge: unread() > 0 ? "" : undefined,
        onPress: openInbox,
      },
      { key: "messages", symbol: "envelope", label: "Messages", badge: "12", onPress: openMessages },
    ],
  }}
/>
```

Rust 写法：圆点用 `HeaderItem::symbol("bell").label("Inbox").badge("")`，或 `.badge("12")`；不调用 `.badge(..)` 则不显示。iOS 26 起使用系统角标；更早的版本让图标按钮显示该图标的角标变体（`bell.badge`，`bell.fill` 对应 `bell.badge.fill`），角标为红色，文字也显示为圆点；SF Symbols 没有对应变体或按钮不显示图标时不显示角标。

标题栏中的项目就是普通视图，所以可以按压，也是响应式的：

```tsx tabs
function Compose() {
  const text = signal("");
  const cancel = () => (
    <Text onPress={() => nav.pop()} style={{ fontSize: 17, color: "#0969da" }}>
      Cancel
    </Text>
  );
  const sendButton = () => (
    <Text
      onPress={() => send(text())}
      style={{ fontSize: 17, fontWeight: "600", color: text() ? "#0969da" : "#8c959f" }}
    >
      Send
    </Text>
  );
  return (
    <NavPage
      title="New message"
      headerLeft={cancel()}
      headerRight={sendButton()}
      header={
        <View class="h-12 flex-row items-center justify-between px-4">
          {cancel()}
          <Text style={{ fontSize: 17, fontWeight: "600" }}>New message</Text>
          {sendButton()}
        </View>
      }
    >
      <Input multiline value={text()} onChange={({ value }) => text.set(value)} style={{ flex: 1, padding: 16, fontSize: 17 }} />
    </NavPage>
  );
}
```

```rust tabs
fn compose(routes: Signal<Vec<Route>>) -> NavPage {
    let draft = signal(String::new());
    let cancel = move || {
        text("Cancel")
            .on_press(move || routes.update(|r| { r.pop(); }))
            .text_size(px(17.0))
            .text_color(rgb(0x0969da))
    };
    let send_button = move || {
        text("Send")
            .on_press(move || send(draft.get()))
            .text_size(px(17.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || if draft.with(String::is_empty) { rgb(0x8c959f) } else { rgb(0x0969da) })
    };
    nav_page()
        .title("New message")
        .header_left(cancel())
        .header_right(send_button())
        .header(
            view()
                .h(px(48.0))
                .flex_row()
                .items_center()
                .justify_between()
                .px_4()
                .child(cancel())
                .child(text("New message").text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD))
                .child(send_button()),
        )
        .child(
            input()
                .multiline(true)
                .value(move || draft.get())
                .on_change(move |t: &str| draft.set(t.to_owned()))
                .flex_1()
                .p(px(16.0))
                .text_size(px(17.0)),
        )
}
```

彩色系统标题栏（在 Rust 中，`header_style_with` 接收类型化的样式：`bg`、`text_color` 和标题栏按钮颜色 `tint_color`；主题颜色随外观切换）：

```tsx tabs
<NavPage title="Profile" headerStyle={{ backgroundColor: "#1a7f37", color: "#ffffff", tintColor: "#ffffff" }}>
  …
</NavPage>
```

```rust tabs
nav_page()
    .title("Profile")
    .header_style_with(|s| s.bg(rgb(0x1a7f37)).text_color(rgb(0xffffff)).tint_color(rgb(0xffffff)))
```

不显示标题栏的页面四周仍有系统栏；按[安全区域](../elements/safe-area.md)的 inset 给内容留出边距：

```tsx tabs
<NavPage headerVisible={false}>
  <View class="flex-1 pt-[calc(env(safe-area-inset-top)+16px)] pb-[calc(env(safe-area-inset-bottom)+16px)] px-4">…</View>
</NavPage>
```

```rust tabs
use nsh_base::nav_page;

nav_page()
    .header_visible(false)
    .child(view().flex_1().p_safe_area() /* … */)
```

### 标题栏下的安全区域

在页面内部，`env(safe-area-inset-*)` 变量和页面的 inset（Rust 中是 `Scope::insets`，TSX 中是 `safeAreaInsets()`）是系统标题栏下方、页面之内的 inset。使用透明标题栏时，内容从页面顶部开始，顶部 inset 等于标题栏高度，因此按 `env(safe-area-inset-top)` 加的内边距能让文字避开标题栏，同时背景图铺满整个页面。使用大标题时，把滚动视图直接放在页面里，标题才能随滚动收起。在桌面和 Web 上，内容从页面的标题栏插槽下方开始。

<a id="keeping-the-user-on-a-page-poponback"></a>

## 把用户留在当前页面：popOnBack

要在丢弃未保存的修改前先询问用户，就在有内容可能丢失时把 `pop_on_back`（TSX 的 `popOnBack`）设为 false，处理返回事件（`.on_back_press(..)`，TSX 的 `onBackPress`），并在用户同意后再返回：

```tsx tabs
import { signal } from "nsh";
import { AlertDialog, NavPage, Input } from "nsh/base";

function EditNote() {
  const text = signal("");
  const dirty = () => text().length > 0;
  const confirm = async () => {
    const { action } = await AlertDialog.show({
      title: "Discard your changes?",
      actions: [
        { label: "Keep editing", role: "cancel", id: "keep" },
        { label: "Discard", role: "destructive", id: "discard" },
      ],
    });
    if (action === "discard") nav.pop();
  };
  return (
    <NavPage title="Edit" popOnBack={!dirty()} onBackPress={() => dirty() && confirm()}>
      <Input value={text()} onChange={({ value }) => text.set(value)} placeholder="A note" style={{ margin: 16, fontSize: 17 }} />
    </NavPage>
  );
}
```

```rust tabs
use nsh_base::{alert_dialog, nav_page};
use nsh_core::prelude::*;

fn edit_note(routes: Signal<Vec<Route>>) -> NavPage {
    let draft = signal(String::new());
    let confirm = move || {
        spawn(async move {
            let choice = alert_dialog()
                .title("Discard your changes?")
                .cancel("keep", "Keep editing")
                .destructive("discard", "Discard")
                .show()
                .await;
            if choice.is_ok_and(|r| r.action.as_deref() == Some("discard")) {
                routes.update(|r| { r.pop(); });
            }
        });
    };
    nav_page()
        .title("Edit")
        .pop_on_back(move || draft.with(String::is_empty))
        .on_back_press(move || {
            if !draft.with(String::is_empty) {
                confirm();
            }
        })
        .child(
            input()
                .value(move || draft.get())
                .on_change(move |t: &str| draft.set(t.to_owned()))
                .placeholder("A note")
                .m(px(16.0))
                .text_size(px(17.0)),
        )
}
```

`pop_on_back(false)`（`popOnBack={false}`）时，每一种返回方式（返回按钮、Android 返回键和返回手势、桌面的返回键、浏览器的返回按钮、侧滑）都会让页面留下，返回事件告诉你用户试图返回。从代码返回（移除路由、`nav.pop()`）照常生效。

> [!IMPORTANT]
> `pop_on_back` / `popOnBack` 是一个属性，而不是返回 true 或 false 的回调，因为主线程从不等待应用代码。用户开始侧滑或按下返回时，系统会立即询问页面能否离开，NSH 根据已有的属性在原生端直接回答。所以要在有内容可能丢失时就设置它（像上面那样根据文本决定），赶在用户试图离开之前。

`pop_on_swipe(false)`（`popOnSwipe={false}`）是较轻的选择：它只关闭交互式手势（iOS 侧滑返回、Android 预测性返回动画），返回按钮仍会返回。

<a id="dialogs"></a>

## 对话框

对话框（Rust 中是 `nsh_base` 的 `dialog()`，TSX 中是 `Dialog`）在其他所有内容之上呈现内容，处于独立的原生窗口层：iOS 上是被 present 的视图控制器，Android 上是一个对话框窗口，桌面和 Web 上是覆盖整个窗口的一层。它的外观由你决定。在 Rust 中，对话框在视图中时（放在 `when` 里）就会呈现，它的子元素铺满它：把背景（backdrop）和弹出层（popup）画成视图。在 TSX 中，`class` 和 `style` 设置容纳子元素的弹出层，`backdropClass` 或 `backdropStyle` 在它后面加一层背景，用 `open` 控制它：

```tsx tabs
import { signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";

function Files() {
  const open = signal(false);
  return (
    <View style={{ flex: 1 }}>
      <View onPress={() => open.set(true)} style={{ padding: 16 }}>
        <Text>Delete the file</Text>
      </View>
      <Dialog
        open={open()}
        animation="fade"
        onOpenChange={(e) => open.set(e.open)}
        backdropClass="bg-black/40"
        class="m-auto w-80 gap-3 rounded-2xl bg-white p-5"
      >
        <Text style={{ fontSize: 20, fontWeight: "700" }}>Delete the file?</Text>
        <View onPress={() => open.set(false)}>
          <Text style={{ color: "#cf222e" }}>Delete</Text>
        </View>
      </Dialog>
    </View>
  );
}
```

```rust tabs
use nsh_base::dialog;
use nsh_core::prelude::*;

pub fn files() -> impl IntoElement {
    let open = signal(false);
    view()
        .flex_1()
        .child(view().on_press(move || open.set(true)).p(px(16.0)).child(text("Delete the file")))
        .child(when(
            move || open.get(),
            move || {
                dialog()
                    .animation(ModalAnimation::Fade)
                    // Escape、Android 返回键、在表单上下滑。
                    .on_cancel(move || open.set(false))
                    .child(
                        // 背景和弹出层都是应用自己的视图。
                        view()
                            .flex_1()
                            .bg(rgba(0x00000066))
                            .items_center()
                            .justify_center()
                            .on_press(move || open.set(false))
                            .child(
                                view()
                                    .w(px(320.0))
                                    .gap_3()
                                    .rounded_2xl()
                                    .bg(white())
                                    .p_5()
                                    .on_press(|| {})
                                    .child(text("Delete the file?").text_size(px(20.0)).font_weight(FontWeight::BOLD))
                                    .child(
                                        view()
                                            .on_press(move || open.set(false))
                                            .child(text("Delete").text_color(rgb(0xcf222e))),
                                    ),
                            ),
                    )
            },
        ))
}
```

Escape、Android 返回键、点击背景（TSX 的背景，Rust 中是原生表单的背景）和在表单上下滑都会以原生方式关闭它（`close_on_escape`、`close_on_backdrop_press` 和 `close_on_swipe`，TSX 的 `closeOnEscape`、`closeOnBackdropPress` 和 `closeOnSwipe`，默认都是 true）。在 Rust 中，`on_cancel` 报告每一次尝试，`on_close` 报告关闭，所以在那里把对话框移出视图；应用自己画的背景用它自己的按压处理关闭对话框，如上所示。在 TSX 中，`onOpenChange({ open: false, reason })` 通知你，所以在那里把 `open` 设为 `false`。在 iOS 上，对话框显示的内容也可以关闭它，比如视频系统控件的关闭按钮：这会像 Escape 一样报告（`"cancel"`），于是对话框和其中的视频一起移除。要先确认，就把对应开关设为 false 并处理取消事件（`on_cancel`、`onCancel`，它报告每一次尝试），然后自己关闭对话框。在 iOS 上，`.presentation(ModalPresentation::PageSheet)` 或 `FormSheet`（`presentation="pageSheet"` 或 `"formSheet"`）呈现一个保留后面内容可见的表单。

全部属性见 [Dialog](../elements/dialog.md)。在对话框内部，`env(safe-area-inset-*)` 变量和 inset 都是对话框自己的。系统对话框（带操作的提示框、操作表）请用 `nsh_base`（TSX：`nsh/base`）的 [`AlertDialog`](../modules/nsh-base.md#alertdialog)。一次按压可以同时关掉对话框或表单并弹出系统界面（提示框、选择器、分享面板），先后顺序不限：系统界面会留着，在 iOS 上对话框等它关掉后才离开，关闭也在那时报告。

要让用户输入一小段文字（例如新名字），给提示框加上 `input`：iOS、Android、macOS 和 Web 会在提示框里显示系统自己的文本框并让它获得焦点，结果的 `value` 就是框里的文字。回车会选中最后一个 `"default"` 操作；设了 `required` 时，文本框为空期间除取消操作外的操作都不可用。在 Windows、Linux 和终端里，提示框不带文本框显示，`value` 为 `null`，那里请自己画一个 `Dialog`。

```tsx
const { action, value } = await AlertDialog.show({
  title: "重命名",
  input: { defaultValue: name(), placeholder: "名称", selectTextOnFocus: true, required: true },
  actions: [
    { label: "取消", role: "cancel", id: "cancel" },
    { label: "重命名", id: "rename" },
  ],
});
if (action === "rename" && value !== null) name.set(value);
```

## Android 返回键

在 Android 上，返回键（或返回手势）按以下顺序处理：

1. 最上层的对话框：报告取消（`on_cancel`、`onCancel`），`close_on_escape` / `closeOnEscape` 为 true（默认）时关闭。
2. 你的返回监听器（Rust 中是 `on_back_press`，TSX 中是 `nsh/mobile` 的 `BackHandler`），最近添加的最先执行。
3. 最上层的栈：栈顶页面报告返回事件，`pop_on_back` / `popOnBack` 为 true 时弹出。
4. 都没有处理：应用退出。

监听器处理了按键时返回 `true`，栈就不会弹出。注册了监听器时，Android 的返回手势不会预览弹出效果（手势结束后应用才给出答复），所以只在监听器可能处理按键时才注册它：

```tsx tabs
import { effect, signal } from "nsh";
import { BackHandler } from "nsh/mobile";

function Editor() {
  const selecting = signal(false);
  // 只在选择时监听：其他时候由栈返回，并带有手势的预览。
  effect(() => {
    if (selecting()) {
      BackHandler.on("press", () => {
        selecting.set(false);
        return true;
      });
    }
  });
  // …
}
```

```rust tabs
use nsh_core::prelude::*;

pub fn editor() -> impl IntoElement {
    let selecting = signal(false);
    // 只在选择时监听：其他时候由栈返回，并带有手势的预览。
    effect(move || {
        if selecting.get() {
            on_back_press(move || {
                selecting.set(false);
                true
            });
        }
    });
    // …
    view()
}
```

在 effect 中创建的监听器一直有效，直到 effect 再次运行或它的组件消失；在 TSX 中，调用 `BackHandler.on` 返回的函数也会停止它。在 TSX 中，`BackHandler.exitApp()` 退出应用；在 iOS 上也可以导入 `nsh/mobile`，`BackHandler` 的调用会立即返回，所以同一份代码可以在两个平台上运行。见[平台特定代码](./platform-specific.md)。

### 跟随返回手势

在 Android 14 及更高版本上，返回手势会在手指移动时报告进度（预测性返回）。导航栈自己跟随它：顶层页面随手指滑出一段距离；
设了 `animation="fade"` 或 `"shared"` 的页面则随手指淡出，`"shared"` 页面的共享元素同时移回它们来自的视图
（见[共享元素转场](../elements/nav-stack.md#共享元素转场)）。松手后弹出从手指停下的位置继续完成；取消则让页面回到原处。

应用自己移动的视图，例如抽屉或底部面板，也可以跟随它：Rust
中用 `on_back_progress`，TSX 中用 `BackHandler.on("progress", listener)`。每一步带有 `phase`（`start`、`move`、`end`、
`cancel`）、从 0 到 1 的 `progress`，以及滑动开始的屏幕边缘 `edge`（`left` 或 `right`）。`end` 之后紧接着是返回操作，你的返回监听器像上面那样收到它；
`cancel` 之后把视图放回原处。注册了进度监听器时，导航栈把手势交给应用，不再预览弹出；对话框接管的手势不会报告。和返回监听器一样，只在视图打开时监听：

```tsx tabs
import { createAnimatedValue, effect, type Signal } from "nsh";
import { BackHandler } from "nsh/mobile";

const WIDTH = 280;

function Drawer({ open }: { open: Signal<boolean> }) {
  const x = createAnimatedValue(0);
  // 只在打开时监听：按下关闭它，手势的各步移动它。
  effect(() => {
    if (open()) {
      BackHandler.on("press", () => {
        open.set(false);
        return true;
      });
      BackHandler.on("progress", (e) => {
        if (e.phase === "start" || e.phase === "move") x.set(-WIDTH * e.progress);
        else if (e.phase === "cancel") x.spring(0);
      });
    }
  });
  // …
}
```

```rust tabs
use nsh_core::prelude::*;

const WIDTH: f32 = 280.0;

pub fn drawer(open: Signal<bool>) -> impl IntoElement {
    let x = animated_value(0.0);
    // 只在打开时监听：按下关闭它，手势的各步移动它。
    effect(move || {
        if open.get() {
            on_back_press(move || {
                open.set(false);
                true
            });
            on_back_progress(move |e: &BackProgressEvent| match e.phase {
                BackPhase::Start | BackPhase::Move => x.set(-WIDTH * e.progress.0),
                BackPhase::Cancel => drop(x.spring(0.0, Spring::default())),
                _ => {}
            });
        }
    });
    // …
    view().w(px(WIDTH)).bind_translate_x(&x)
}
```

## 标签页与其他布局

标签栏是应用自己的界面，用基础元素绘制：一排可按压的视图加一个保存当前标签的 signal；用 [`when` / `<If>`](../elements/control-flow.md)（或 TSX 中的函数子元素）渲染选中标签的内容。要在切换时保留每个标签的状态，给每个标签一个独立的栈和路由，并让它们都保持挂载，用 `display: none` 隐藏未选中的标签。

由多个栈组成的分栏，比如 iPad 上的“邮件”或“设置”那样把侧边栏、列表和详情并排显示，使用 [`SplitView`](../elements/split-view.md)：每一栏都是一个独立的 `NavStack`，在 iOS 和 iPadOS 上是 `UISplitViewController`，窗口紧凑时一次只显示一栏。

## 相关内容

- [`nsh/base`](../modules/nsh-base.md)：`nav_stack`、`nav_page`、`dialog`、`createNavStack`、`NavStack`、`NavPage` 和 `Dialog` 参考；inset 见[安全区域](../elements/safe-area.md)。
- 页面和对话框的[状态栏](../modules/nsh-base.md#status-bar)。
- [`AlertDialog`](../modules/nsh-base.md#alertdialog)。
- [`BackHandler`](../modules/nsh-mobile.md#backhandler)：`BackHandler`。
