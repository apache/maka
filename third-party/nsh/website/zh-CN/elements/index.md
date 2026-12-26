---
title: 元素
description: 构成每个 NSH 应用的原语和基础组件，附 TSX 与 Rust 示例，以及它们共有的属性、事件和 ref 方法。
order: 1
---

# 元素

Native Shell 用一小组元素构建每个界面：`View`、`Text`、`Image` 等原语，以及 `Button`、`Dialog`、`NavStack` 等基础组件。每个原语都对应一个原生视图（iOS 和 Mac Catalyst 上是 UIView 子类，Android 上是 `View`，桌面上是 AppKit、GTK 或 Win32 视图），由 NSH 运行时创建并布局。应用显示的一切都由它们组成：应用的按钮、卡片、列表行和页面都是它自己的组件，用这些元素绘制、由应用设置样式，因此应用的外观完全由应用决定。

这些页面上的每个示例都同时给出 TSX 和 Rust：选择一个标签页，页面上的所有示例都会随之切换。

```tsx tabs
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const count = signal(0);
  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 12 }}>
      <Text style={{ fontSize: 24 }}>已点击 {count()} 次</Text>
      <View onPress={() => count.update((n) => n + 1)} class="rounded-lg bg-blue-600 px-4 py-2 active:opacity-60">
        <Text class="text-white">点我</Text>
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
        .child(text(move || format!("已点击 {} 次", count.get())).text_2xl())
        .child(
            view()
                .rounded_lg()
                .bg(rgb(0x2563eb))
                .px_4()
                .py_2()
                .active(|s| s.opacity(0.6))
                .on_press(move || count.update(|n| *n += 1))
                .child(text("点我").text_color(white())),
        )
}
```

在 Rust 中，原语是 `nsh_core::prelude` 中的函数（`view()`、`text(..)`、`image(..)`），基础组件来自 `nsh_base` crate。样式是有类型的方法（`.flex_1()`、`.gap_3()`、`.px(px(20.0))`、`.bg(..)`），状态样式接收一个闭包（`.active(|s| s.opacity(0.6))`），监听器是接收事件的闭包（`.on_press(move || ..)`、`.on_change(move |text: &str| ..)`），`.child(..)` 添加子元素。一段 UI 就是一个返回 `impl IntoElement` 的普通函数，只运行一次；它在闭包里读取的 signal（`text(move || ..)`、`.bg(move || ..)`）会更新所绑定的内容。参见[用 Rust 构建](../docs/rust.md)。

在 TSX 中，每个标签都使用 PascalCase，并指向作用域中的绑定：原语从 `nsh` 导入，基础组件从 `nsh/base` 导入。只有 `<If>` 和 `<Each>` 是无需导入的全局组件。`<view>` 这样的小写标签会导致构建错误，因为 TypeScript 只能对照每个名称一个的全局类型来检查它，`List`、`Each` 这类泛型组件就无法推断条目类型。编译器通过导入识别这些元素并就地创建原生视图，所以导入它们在运行时没有任何开销。参见 [JSX 与组件](../docs/jsx-and-components.md)。

```tsx
import { Canvas, Image, List, Overlay, Scroll, Shader, Text, Video, View, WebView } from "nsh";
import { Button, Dialog, Menu, NavPage, NavStack, Popover, Sheet, Tooltip, Input } from "nsh/base";
```

## 原语

TSX 从 `nsh` 导入，Rust 从 `nsh_core::prelude` 导入。

| 元素 | Rust | 原生视图（iOS / Android） | 页面 |
|---|---|---|---|
| `<View>` | `view()` | UIView / ViewGroup；设置 `selectable` 后，其中的文字一起选择 | [View](./view.md)、[文字选择](./text-selection.md)、[拖放](./drag-and-drop.md) |
| `<Text>` | `text(content)` | CoreText 视图 / StaticLayout 视图 | [Text](./text.md) |
| `<Image>` | `image(src)` | 带图片图层的视图 / 图片视图 | [Image](./image.md) |
| `<Scroll>` | `scroll()` | UIScrollView / ScrollView | [Scroll](./scroll.md) |
| `<List>` | `list(count, \|at\| row)` | 复用单元格的 UIScrollView / ScrollView | [List](./list.md) |
| `<Canvas>` | `canvas(painter)` | 回放 2D 绘制的视图 | [Canvas](./canvas.md) |
| `<Shader>` | `shader(program)` | 由 WGSL 程序在 GPU 上绘制其区域的视图，绘制在子元素之下 | [Shader](./shader.md) |
| `<WebView>` | `web_view(url)`、`web_view_html(html, base)` | WKWebView / android.webkit.WebView | [WebView](./web-view.md) |
| `<Video>` | `video(url)` | AVPlayerLayer / TextureView 上的 MediaPlayer | [Video](./video.md) |
| `<Overlay>` | `overlay()` | 窗口（或所在对话框）之上的视图，相对锚点放置 | [Overlay](./overlay.md) |
| `<If>`、`<Each>` | `when(..)`、`each(..)`、`dynamic(..)` | 控制流：它们选出的元素 | [控制流](./control-flow.md) |
| `<InputAccessoryView>`（`nsh/mobile`） | `input_accessory_view(id)` | iOS 上键盘上方的工具栏 | [`InputAccessoryView`](../modules/nsh-mobile.md#inputaccessoryview) |

padding 和 margin 用 CSS 的 `env()` 让内容避开系统 UI：`env(safe-area-inset-top)` 及其他边（[安全区](./safe-area.md)），以及 `env(keyboard-inset-height)`（[键盘](./keyboard.md)）。

## Base

TSX 从 `nsh/base` 导入，Rust 从 `nsh_base` crate 导入。它们负责行为、状态、焦点和无障碍，外观由应用决定。

| 组件 | Rust | 作用 | 页面 |
|---|---|---|---|
| `AlertDialog` | `nsh_base::alert_dialog()` | 系统的提示框和操作表 | [AlertDialog](./alert-dialog.md) |
| `<Accordion>` 及其部件 | `nsh_base::accordion()`、`accordion_item()` 等 | 在各自标题下展开和收起的一组分区，一次一个或同时多个 | [Accordion](./accordion.md) |
| `<Avatar>`、`<AvatarGroup>` | `nsh_base::avatar()`、`avatar_group()` | 一个人的头像，加载中或失败时显示后备内容；以及只显示前几个的一排头像 | [Avatar](./avatar.md) |
| `<Button>` | `nsh_base::button()` | 带有状态和角色的可按压控件 | [Button](./button.md) |
| `<Carousel>` 及其部件 | `nsh_base::carousel()`、`carousel_content()` 等 | 一次显示一个位置的幻灯片，原生滑动，带上一张 / 下一张按钮、分页、键盘操作和无缝循环 | [Carousel](./carousel.md) |
| `<Checkbox>` | `nsh_base::checkbox()` | 带指示器的勾选 / 未勾选 / 半选控件 | [Checkbox](./checkbox.md) |
| `<Collapsible>` | `nsh_base::collapsible()` | 内容可展开和收起的区域 | [Collapsible](./collapsible.md) |
| `<Command>` | `nsh_base::command()` | 命令面板：在原生过滤的命令之上放一个搜索框，虚拟化列表，Cmd+K 面板的按键 | [Command](./command.md) |
| `<EmojiPicker>` | `nsh_base::emoji_picker()` | 表情选择面板：在按分组排列的全部表情之上放一个搜索框，应用的最近使用和名称，肤色，虚拟化网格 | [EmojiPicker](./emoji-picker.md) |
| `<DataTable>` | `nsh_base::data_table()` | 行列数量不限的表格，可选择、排序，列可调整宽度和移动 | [DataTable](./data-table.md) |
| `<Dialog>` | `nsh_base::dialog()` | 把子元素呈现在其他一切之上 | [Dialog](./dialog.md) |
| `<DiffView>` | `nsh_base::diff_view()` | 两段文本之间或补丁中的改动，并排或合并显示 | [DiffView](./diff-view.md) |
| `<DockArea>` | `nsh_base::dock_area()` | 由分栏、标签组和边缘停靠区组成、用户自行安排的工作区 | [Dock](./dock.md) |
| `<Editor>` | `nsh_base::editor()` | 带高亮、多光标、折叠和搜索的代码编辑器 | [Editor](./editor.md) |
| `<Input>` | `nsh_base::input()` | 原生文本输入框（UITextField 或 UITextView / EditText） | [Input](./input.md) |
| `<HoverCard>` | `nsh_base::hover_card()` | 预览触发元素所指向的内容，在指针停留在它上面时显示 | [HoverCard](./hover-card.md) |
| `<Link>` | `nsh_base::link()` | 打开页面、网站或应用内路由的按压目标 | [Link](./link.md) |
| `<Menu>`、`<ContextMenu>`、`<MenuItem>`、`<MenuSeparator>`、`<Submenu>` | `nsh_base::menu()`、... | 菜单：桌面上是带级联子菜单的弹出层，手机上是 sheet | [Menu](./menu.md) |
| `<NavStack>`、`<NavPage>` | `nsh_base::nav_stack()`、`nsh_base::nav_page()` | 原生导航：带有平台标题栏和返回手势的页面栈 | [NavStack](./nav-stack.md) |
| `<NumberInput>` | `nsh_base::number_input()` | 在输入框里输入、或用按钮和按键步进的数字 | [NumberInput](./number-input.md) |
| `<OtpInput>` | `nsh_base::otp_input()` | 固定位数的一次性验证码，输入、粘贴或自动填充到格子里 | [OtpInput](./otp-input.md) |
| `<ShortcutInput>` | `nsh_base::shortcut_input()` | 用户按下来录制的键盘快捷键 | [ShortcutInput](./shortcut-input.md) |
| `<Pagination>` | `nsh_base::pagination()` | 一组内容的各页：上一页、当前页附近的页码、省略号和下一页 | [Pagination](./pagination.md) |
| `<Tree>` | `nsh_base::tree()` | 包含子项目的项目，可展开和收起，其中一个被选中：虚拟化渲染，在键盘焦点里只占一站 | [Tree](./tree.md) |
| `<Plot>`、`<Line>`、`<Area>`、`<Bar>`、`<Grid>`、`<Pie>`、`<Arc>`（`nsh/base/plot`） | `nsh_base::plot::{plot, line, area, bar, grid, pie, arc}` | 图表的框架与图形，根据应用的数据行原生绘制 | [Plot](./plot.md) |
| `<Popover>` | `nsh_base::popover()` | 锚定在触发元素上、显示在一切之上的内容 | [Popover](./popover.md) |
| `<Progress>` | `nsh_base::progress()` | 进度条：任务完成了多少，或正在进行 | [Progress](./progress.md) |
| `<Radio>`、`<RadioGroup>` | `nsh_base::radio()`、`radio_group()` | 一组只能选一个的选项中的一项，以及这一组 | [Radio](./radio.md) |
| `<ResizablePanelGroup>`、`<ResizablePanel>` | `nsh_base::h_resizable()`、`resizable_panel()` | 并排或上下排列的面板，以及调整它们大小的手柄 | [Resizable](./resizable.md) |
| `<Scrollbar>` | `nsh_base::scrollbar()` | 为滚动视图或列表提供应用自己外观的滚动条 | [Scrollbar](./scrollbar.md) |
| `<Select>` | `nsh_base::select()` | 从一组条目中选出一个值，支持键盘、搜索和分组 | [Select](./select.md) |
| `<Sheet>` | `nsh_base::sheet()` | 位于屏幕一侧边缘、覆盖在背景层之上的面板 | [Sheet](./sheet.md) |
| `<Slider>` | `nsh_base::slider()` | 沿轨道选取一个值或两个值组成的范围 | [Slider](./slider.md) |
| `<SplitView>` | `nsh_base::split_view()` | 并排显示的导航栈分栏，空间紧凑时一次显示一栏：iOS 上是 `UISplitViewController` | [SplitView](./split-view.md) |
| `<Switch>` | `nsh_base::switch()` | 带轨道和滑块的开 / 关控件 | [Switch](./switch.md) |
| `<Table>` 及其部件 | `nsh_base::table()`、`table_row()` 等 | 由应用写出行和单元格的表格，带有表格的角色 | [Table](./table.md) |
| `<Tab>`、`<Tabs>` | `nsh_base::tab()`、`tabs()` | 标签列表中的一个标签页，以及这个列表 | [Tabs](./tabs.md) |
| `<TextView>` | `nsh_base::text_view()` | 用文本和视图显示 Markdown 或 HTML 文档 | [TextView](./text-view.md) |
| `<Toast>`、`<ToastStack>` | `nsh_base::toast()`、`toast_stack()` | toast 的语义根；从一侧边缘排成层叠的 toast | [Toast](./toast.md) |
| `<TitleBar>` | `nsh_base::title_bar()` | 应用自绘的窗口标题栏，只在碰到窗口按钮的地方让开 | [TitleBar](./title-bar.md) |
| `<Toggle>`、`<ToggleGroup>` | `nsh_base::toggle()`、`toggle_group()` | 一个处于开或关的按钮，以及由它们组成的工具栏 | [Toggle](./toggle.md) |
| `<Toolbar>`、`<ToolbarGroup>`、`<ToolbarSeparator>` | `nsh_base::toolbar()`、`toolbar_group()`、`toolbar_separator()` | 由按钮、开关按钮和链接组成的一栏，在键盘焦点里只占一站 | [Toolbar](./toolbar.md) |
| `<Tooltip>` | `nsh_base::tooltip()` | 悬停或手指按住时显示在触发元素旁的提示 | [Tooltip](./tooltip.md) |

> [!NOTE]
> 字符串只有放在 `Text` 里才会被绘制。`View` 的字符串子节点不会创建原生视图，也不参与布局。

## 通用属性

所有原语都接受下列属性（TSX 中为 `CommonProps` 类型；Rust 中为 `Styled`、`Interactive` 和 `Accessible` trait）。各元素页面只列出该元素自己的属性。Rust 一列给出对应的构建方法。

### 样式

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `style` | 有类型的 `Styled` 方法；`.inline_style(style)` | `StyleProp<ViewStyle>`（`<Text>` 和 `<Input>` 为 `TextStyle`，`<Image>` 为 `ImageStyle`） | 内联样式，或从左到右合并的样式数组（假值项会被跳过；数组可以嵌套，所以 `style={[base, props.style]}` 中的 `props.style` 本身也可以是数组）。优先级高于 `class`。参见[样式参考](../modules/style-reference.md)。 |
| `class` | 有类型的 `Styled` 方法（`.flex_row().gap_2().p_4()`） | `string` | Tailwind 类名，在原生侧解析（`"flex-row gap-2 p-4 dark:bg-zinc-900"`）。后面的类覆盖前面的类。参见 [Tailwind](../docs/tailwind.md)。 |
| `classList` | `.style_when(when, \|s\| ..)` | `Record<string, boolean \| null \| undefined>` | 值为真时才应用的类（`{ "opacity-50": busy() }`）。 |
| `disabled` | `.disabled(..)` | `boolean` | 忽略按压（也没有按压反馈），应用禁用样式，禁用输入框等控件，屏幕阅读器也会读出它已停用（`accessibilityState.disabled`）。 |

### 按压与反馈

按压处理在原生侧完成：由平台识别按压并应用应用设定的按压样式，应用代码只在事后收到通知。只有最内层可按压的视图会响应，但只监听 `onLongPress` 的视图会把点击留给外层的可按压视图；在滚动视图内，按下会等待约 130 ms，让滚动有机会先开始。

| 属性 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `onPress` | `.on_press(..)` | `(e: PressEvent) => void` | | 在视图内完成一次点击。 |
| `onLongPress` | `.on_long_press(..)` | `(e: PressEvent) => void` | | 手指按住达到 `delayLongPress`。 |
| `onPressDown` | `.on_press_down(..)` | `(e: PressEvent) => void` | | 手指在视图上按下。 |
| `onPressUp` | `.on_press_up(..)` | `(e: PressEvent) => void` | | 手指抬起或移出。 |
| `delayLongPress` | `.long_press_delay(ms)` | `number` | `500` | 按压变为长按前的毫秒数。 |
| `hitSlop` | `.hit_slop(EdgeInsets::all(px(8.0)))` | `number \| Partial<Edges>` | | 把触摸区域扩展到边界之外，单位为点。 |

`PressEvent` 为 `{ position, pagePosition, modifiers, clickCount }`：指针在视图中和在其根视图中的位置（`Point`）、按压开始时按住的修饰键，以及连续点击的次数（双击为 2）。平台不报告指针时，它是视图的原点，没有修饰键，点击一次。

样式键 `pointerEvents`（Rust 中为 `.pointer_events(PointerEvents::BoxNone)`，类为 `pointer-events-*`）决定视图及其中的视图接收哪些触摸：`"none"` 都不接收（其中设置了 `"auto"` 的视图会重新接收），`"box-none"` 只有其中的视图接收，`"box-only"` 只有视图本身接收（[触摸与手势](../docs/touch-and-gestures.md#pointerevents)）。

按压反馈由应用决定：视图被按下时，`activeStyle`（或 `active:` 类，Rust 中为 `.active(..)`）在原生侧生效，无需经过应用代码（见下文）。

<a id="state-styles"></a>

### 状态样式

视图处于某种状态时，在其自身样式之上、由原生侧应用的样式。每一个都是某个 Tailwind 变体的对象形式。后面的状态优先（selected、checked 与 indeterminate，然后是 hover、focus、active）；`disabledStyle` 优先于所有状态，视图被禁用时其他状态样式不生效。每个状态样式的类型与元素自身的样式相同：`<Text>` 上是 `TextStyle`，`<Input>` 上是 `InputStyle`，`<Image>` 上是 `ImageStyle`，其他元素上是 `ViewStyle`。

| 属性 | Rust | 类变体 | 生效时机 |
|---|---|---|---|
| `activeStyle` | `.active(\|s\| ..)` | `active:` | 被按下时。 |
| `hoverStyle` | `.hover(\|s\| ..)` | `hover:` | 指针悬停在视图上时。 |
| `focusStyle` | `.focus(\|s\| ..)` | `focus:` | 视图获得焦点时。 |
| `focusVisibleStyle` | `.focus_visible(\|s\| ..)` | `focus-visible:` | 视图获得焦点并显示焦点时：键盘把焦点移到了这里，或应用在按键之后移动了焦点；文本输入框获得焦点时总是显示。按压或轻点给出的焦点不显示。 |
| `focusWithinStyle` | `.focus_within(\|s\| ..)` | `focus-within:` | 视图自身或其内部的视图获得焦点时（`Overlay` 的内容算在它所在的视图内部）。 |
| `disabledStyle` | `.disabled_style(\|s\| ..)` | `disabled:` | `disabled` 时。 |
| `checkedStyle` | `.checked(\|s\| ..)`、`.checked_style(style)` | `checked:` | `accessibilityState.checked` 为 `true` 时（复选框、开关、单选框；`"mixed"` 不算勾选）。 |
| `indeterminateStyle` | `.indeterminate(\|s\| ..)`、`.indeterminate_style(style)` | `indeterminate:` | `accessibilityState.checked` 为 `"mixed"` 时（既非勾选也非未勾选的复选框）。 |
| `selectedStyle` | `.selected(\|s\| ..)` | `selected:` | `accessibilityState.selected` 为 `true` 时（选中的 `Button`、标签页）。 |
| `expandedStyle` | `.expanded(\|s\| ..)`、`.expanded_style(style)` | `aria-expanded:` | `accessibilityState.expanded` 为 `true` 时（弹出层打开时 `Popover`、`Menu` 的触发器）。 |
| `pressedStyle` | `.aria_pressed(\|s\| ..)`、`.pressed_style(style)` | `aria-pressed:` | `accessibilityState.pressed` 为 `true` 时（处于开启状态的切换按钮；`"mixed"` 不算按下）。不同于 `activeStyle`（正在按压）。 |

```tsx tabs
<View onPress={save} activeStyle={{ opacity: 0.6 }} hoverStyle={{ backgroundColor: "#1d4ed8" }} class="rounded-lg bg-blue-600 px-4 py-2">
  <Text class="text-white">保存</Text>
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
    .child(text("保存").text_color(white()))
```

### 悬停

应用可以得知鼠标移到视图上、在视图上移动和离开视图：macOS、Windows、Linux、GPUI 后端和桌面浏览器都支持；iOS 上是 iPad 的指针或 Mac 的鼠标，Android 上是鼠标或手写笔。悬停样式（`hover:`、`.hover(..)`）在同样的地方为悬停的视图设置样式。

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `onMouseEnter` | `.on_mouse_enter(..)` | `(e: MouseEvent) => void` | 鼠标移到视图或其内部的视图上（DOM 的 `mouseenter`）。 |
| `onMouseMove` | `.on_mouse_move(..)` | `(e: MouseEvent) => void` | 鼠标在视图（或其内部的视图）上移动，无论是否按着按键；或鼠标停在那里、没有按键按下时按下或松开了修饰键（DOM 的 `mousemove`）。 |
| `onMouseLeave` | `.on_mouse_leave(..)` | `(e: MouseEvent) => void` | 鼠标离开视图及其内部的视图，或离开窗口；`e` 是鼠标最后所在的位置（DOM 的 `mouseleave`）。 |
| `onMouseUp` | `.on_mouse_up(..)` | `(e: MouseEvent) => void` | 鼠标按键在视图或其内部的视图上松开（DOM 的 `mouseup`）：`button` 是松开的按键（`"left"`、`"right"`、`"middle"`、`"back"`、`"forward"`），另有 `position`、`pagePosition` 和 `modifiers`。指针下视图外围所有监听的视图由内向外都会收到。主按键松开时同时报告 `onPressUp`。视图外松开不会报告（没有指针捕获）。桌面平台（Windows、macOS、Linux、GPUI）、终端和 Web 支持；iOS 和 Android 不报告。 |

与 CSS 的 `:hover` 和 DOM 的 `mouseenter` 一样，鼠标在视图上或在其内部任何内容上时，视图都算作被悬停，因此鼠标下方视图外层的视图也会收到 `onMouseEnter`（由外向内；`onMouseLeave` 由内向外）。事件在发生之后才通知应用，触摸从不触发。从鼠标下方移除的视图会收到 `onMouseLeave`，在 Linux 和 Windows 上要等到鼠标下一次移动。

每个组件都接受这些事件，`nsh/base` 的组件和应用自己 crate 中的组件都一样：`<Button onMouseEnter>`、`<Switch onMouseMove>`、`<Avatar onMouseUp>`，Rust 中为 `button().on_mouse_enter(..)`。它们以同样的 `MouseEvent` 报告鼠标在组件根视图上的情况，在组件自己处理之后到达；只有应用监听时，组件才监听。

`MouseEvent` 像 GPUI 的 `MouseMoveEvent` 一样给出鼠标的位置：`position` 是在视图中的位置（一个 `Point`，单位为点，已去掉视图的变换），`pagePosition` 是在视图所在根视图中的位置（与触摸相同），按住的 `modifiers`（`control`、`alt`、`shift`、`platform`：Apple 平台上是 Command，其他平台是 Windows 键），`pressedButton`：按下的按键（`"left"`、`"right"`、`"middle"`、`"back"` 或 `"forward"`，即 GPUI 的 `MouseButton`），没有按键或松开时为 `null`，以及 `button`：本次事件中变化的按键，即 `onMouseUp` 上松开的按键，移动时为 `null`；Rust 中为 `position`、`page_position`、`modifiers`、`pressed_button` 和 `button`。在桌面平台和 Web 上，拖动同时也是触摸（`onTouchMove`、响应者系统），它的移动带着 `pressedButton` 到达 `onMouseMove`：只跟随悬停的反馈跳过这些移动即可；iOS 和 Android 的悬停报告的是没有按键按下的指针。移动事件每帧最多一次，总是最新的那次，并且一定在随后的 `onMouseLeave` 之前到达，因此处理函数可以在每次移动时重绘：

```tsx tabs
// 图表上的十字线。
const at = signal<number | null>(null);

<View onMouseMove={(e) => at.set(e.position.x)} onMouseLeave={() => at.set(null)} style={{ height: 200 }}>
  <If when={at() !== null}>
    <View style={{ position: "absolute", left: at()!, top: 0, bottom: 0, width: 1, backgroundColor: "#888" }} />
  </If>
</View>
```

```rust tabs
// 图表上的十字线。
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

<a id="auxiliary-clicks"></a>

### 辅助按键点击

`onAuxClick` 在宿主视图上监听一次完成的非主鼠标按键点击（DOM 的 `auxclick`），例如中键点击关闭标签页或在画布上绑定鼠标扩展按键：支持 macOS、Windows、Linux、GPUI 后端、终端和 Web。主按键（`"left"`）永不触发 `onAuxClick`；`onPress`、`onMouseUp` 与 `onContextMenu` 保持原有行为不变。

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `onAuxClick` | `.on_aux_click(..)` | `(e: AuxClickEvent) => void` | 非主鼠标按键在 10 点阈值内按下并松开、且按下与松开都未被既有动作接管时，在 `onMouseUp` 之后从按下与松开命中路径共享的最近存活视图由内向外触发。 |

每次非主按键按下都按 `(surface, pointer, button)` 独立跟踪，多个辅助按键重叠按下与松开互不干扰。既有的上下文菜单（`onContextMenu`、macOS 的 Control-click，以及输入框、选区或链接的原生菜单）、链接的中键打开和鼠标侧键后退/前进导航保持原有优先级：只要按下或松开任一过渡被这些动作消费，就不会发出 `onAuxClick`。指针离开按下点超过 10 点后立即不可逆取消（再移回原处也不会恢复）；指针捕获丢失、窗口失活，或按下的目标视图在松开前或 `onMouseUp` 期间被移除时同样取消。

序列完成时，`onAuxClick` 在 `onMouseUp` **之后**发出，从**按下命中链与松开命中链共享的最近存活视图**开始，由内向外通知未禁用的监听祖先（`disabled` 视图自身不触发，外层启用的祖先仍可收到）。例如在标签 A 上按下中键、在相邻标签 B 上（仍未超过 10 点）松开时，标签 A 与标签 B 都不会收到 `onAuxClick`，而它们共享的父级 `TabStrip` 会收到。

`AuxClickEvent` 与 `MouseEvent` 一样带有 `position`（接收视图内的点坐标，已还原变换）、`pagePosition`（根视图坐标）和 `modifiers`，外加 `button`：命名按键为 `"right" | "middle" | "back" | "forward"`（不携带 `nativeButton` 字段），扩展按键为 `{ button: "other", nativeButton: number }`。Rust 中 `.on_aux_click` 接收 `&AuxClickEvent`，其 `button` 为 `AuxClickButton`（`Right`、`Middle`、`Back`、`Forward` 或 `Other(u32)`），`MouseButton` 保持原有的五个命名变体不变。

| 平台 | 命名按键 | 扩展按键（`"other"` / `Other(u32)`） | 说明 |
|---|---|---|---|
| Web | `"middle"` (`1`)、`"right"` (`2`)、`"back"` (`3`)、`"forward"` (`4`) | `e.button >= 5`（`nativeButton: e.button`） | 取自 DOM `MouseEvent.button` / `PointerEvent.button`，包含已有按键按住时按/放另一键的 W3C 复合按键 `pointermove` 过渡；浏览器将 Control-click 报告为主按键 `0`，因此 Web 上 Control-click 不会触发 `onAuxClick`。 |
| macOS (AppKit) | `"right"`（`RightMouse*` / 未被消费的 Control-click）、`"middle"` (`2`)、`"back"` (`3`)、`"forward"` (`4`) | `OtherMouse*` 且 `buttonNumber >= 5`（`nativeButton: buttonNumber`、`Other(n)`） | `RightMouse*` 按 `NSEventType` 判定（不依赖 `buttonNumber`）；`OtherMouse*` 读取 `NSEvent.buttonNumber`。 |
| Linux (GTK4 / GDK4) | `"middle"` (`2`)、`"right"` (`3`)、`"back"` (`8`)、`"forward"` (`9`) | `ButtonEvent::button() >= 10`（`nativeButton: button`、`Other(n)`） | GDK 编号 `4..=7` 为 X11 滚轮方向键，予以忽略。 |
| Windows (Win32) | `"middle"`、`"right"`、`"back"` (`XBUTTON1`)、`"forward"` (`XBUTTON2`) | 无 | Win32 鼠标消息仅定义 5 个按键。 |
| GPUI | `"middle"`、`"right"`（含未被消费的 macOS Control-click）、`"back"`、`"forward"` | 无 | `gpui::MouseButton` 固定为 5 个按键。 |
| 终端 (TUI) | `"middle"`、`"right"` | 无 | `crossterm` 鼠标协议仅报告 `Left`、`Middle` 和 `Right`。 |
| iOS / Android | 不支持 | 不支持 | 首版不支持外接鼠标 `onAuxClick`，永不触发。 |

```tsx tabs
// 主按键点击切换标签页；中键点击关闭标签页。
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
// 主按键点击切换标签页；中键点击关闭标签页。
view()
    .on_press(move || select_tab(id))
    .on_aux_click(move |e: &AuxClickEvent| {
        if e.button == AuxClickButton::Middle {
            close_tab(id);
        }
    })
    .child(text(title))
```

### 滚轮

`onWheel` 在鼠标滚轮或触控板在视图上滚动时触发：macOS、Windows、Linux、GPUI 后端和 Web 都支持，Android 支持平板或 Chromebook 所接鼠标的滚轮（DOM 的 `wheel`、GPUI 的 `ScrollWheelEvent`）。指针下方视图及其外层中，最近的监听者收到它。若该视图比指针下方所有滚动视图都更近，它就接管这次滚轮：系统不再滚动、缩放或捏合，因此页面里的画布可以在 Control + 滚轮时缩放、其他时候平移。若监听者的 `panActivation` 只指定了一个方向（如 `{ activeOffsetX, failOffsetY }`，Rust 为 `PanActivation::horizontal(..)`），它只接管这个方向的滚轮和 Control + 滚轮，其他方向交给外层的滚动视图，与横向滚动视图让纵向滚轮滚动页面相同：纵向页面里的时间轴接管横向滚轮，纵向滚轮照常滚动页面。监听的滚动视图，或包着滚动视图的外层视图，只是旁观：滚动视图照常滚动。一次滚动始终留在它去的地方，与滚动视图相同：接管了它的视图会收到这次滚动剩下的部分（触控板手势及其惯性、连续滚动的滚轮），即使指针离开了它；滚动视图已经开始的滚动，也不会被中途移到指针下的监听者抢走，那个监听者只是旁观。JS 无法事后取消原生滚动（主线程不等待 JS），所以是否接管由挂载的内容决定，与 `onContextMenu` 相同。

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `onWheel` | `.on_wheel(..)` | `(e: WheelEvent) => void` | 鼠标滚轮或触控板在视图或其内部的视图上滚动。 |

`WheelEvent` 与 `MouseEvent` 一样带有 `position` 和 `pagePosition`，以及按住的 `modifiers`、`delta`（一个 `Point`：`y` 为正向下、朝末尾滚动，`x` 为正向右，与 DOM 的 `deltaX` / `deltaY` 相同）和 `deltaMode`：鼠标滚轮的刻度为 `"lines"`，精确设备（触控板、妙控鼠标；AppKit 的 `hasPreciseScrollingDeltas`、DOM 的 `DOM_DELTA_PIXEL`）为 `"points"`。Rust 中 `delta` 是 `WheelDelta`：`Lines(Point<f32>)` 或 `Points(Point<Points>)`，与 GPUI 的 `ScrollDelta` 相同；`delta.points(line_height)` 总是给出点数。

```tsx tabs
// 画布：Control + 滚轮缩放，滚轮平移。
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
// 画布：Control + 滚轮缩放，滚轮平移。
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

`onPinch` 在触控板于视图上捏合时触发，与 GPUI 的 `on_pinch` 相同：macOS、Linux、GPUI 后端和 Safari 都支持。Windows 和其他浏览器把触控板捏合报告为 Control + 滚轮，由 `onWheel` 收到，所以需要缩放的视图要同时监听两者。指针下方视图及其外层中，最近的监听者从捏合开始到结束一直收到它；若该视图比所有原生捏合的视图（`pinch` 值、`onPinchStart`）都更近，它就接管这次捏合，系统不再原生缩放。在捏合中途才开始监听的视图收到其余部分，没有开始事件。触摸屏上的手指捏合属于原生手势（`onPinchStart`，见[触摸与手势](../docs/touch-and-gestures.md)）。

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `onPinch` | `.on_pinch(..)` | `(e: PinchEvent) => void` | 触控板在视图或其内部的视图上捏合。 |

`PinchEvent` 与 `MouseEvent` 一样带有 `position`、`pagePosition` 和 `modifiers`，以及 `delta`（相对上一次事件的缩放变化，0.1 即放大 10%，负数为缩小）和 `phase`：`"start"`、`"move"` 或 `"end"`，与触摸的阶段相同。Rust 中 `delta` 是 `Percentage`，`phase` 是 `PinchPhase`。

```tsx
<View
  style={{ flex: 1 }}
  onPinch={(e) => zoom.update((z) => z * (1 + e.delta))}
  onWheel={(e) => e.modifiers.control && zoom.update((z) => z * (1 - (e.delta.y * (e.deltaMode === "lines" ? 16 : 1)) / 200))}
/>
```

<a id="tooltips"></a>

### 工具提示

`tooltip` 为任意元素加上提示。在桌面平台（macOS、Windows、Linux、GPUI 后端和桌面浏览器）上，指针在元素上停留半秒后显示提示，离开或按下时隐藏。移开指针后，300 毫秒内移到另一个触发元素上，下一个提示会立即显示。

除 macOS 和 iOS 的原生界面外，通过键盘移入焦点也会显示提示，焦点移开时隐藏。终端同样支持键盘触发。点击或轻点引起的焦点变化仍由指针决定是否显示提示。指针事件和 Escape 等按键仍会交给应用处理。

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `tooltip` | `.tooltip(..)` | `JSX.Element` | 提示，一个由应用设置样式的元素：`nsh/base` 的 [`Tooltip`](tooltip.md) 就是工具提示本身，带有它的位置、延迟和事件；其他元素按原样显示。 |

```tsx tabs
<View
  onPress={save}
  tooltip={
    <Tooltip class="rounded-md bg-gray-900 px-2 py-1">
      <Text class="text-white">保存文档</Text>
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
            .child(text("保存文档").text_color(white())),
    )
    .child(text("💾"))
```

`Tooltip` 决定自己的外观、位置、延迟和事件，与 GPUI 的 `.tooltip(..)` 相同。文字本身不是元素：写成 `tooltip="保存"` 不会显示任何提示，控制台会给出一条警告。提示较多的应用可以写一个自己的小组件，把文字包进它的 `Tooltip`。

### 上下文菜单

`onContextMenu` 告诉视图：鼠标的辅助按钮在它上面按下了——右键单击、macOS 上的 Control 单击、触控板的双指单击、iPad 指针的辅助点按；在浏览器里还有获得焦点的视图上的 Shift+F10 和键盘的菜单键；在 macOS 和 Windows 上还有读屏软件的「显示菜单」操作（VoiceOver 的 VO-Shift-M、UI Automation 的对应操作）。在这里打开应用自己的菜单；在 TSX 中，[`Menu.popup`](../modules/nsh-desktop.md) 显示系统菜单：

```tsx tabs
import { Menu } from "nsh/desktop";

<View onContextMenu={(e) => Menu.popup(rowMenu(row), e.pagePosition)}>…</View>
```

```rust tabs
// 应用自己的菜单，放在点击的位置。
let menu_at = signal(None::<Point<Points>>);

view()
    .on_context_menu(move |e: &ContextMenuEvent| menu_at.set(Some(e.page_position)))
    .child(text(row.name.clone()))
```

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `onContextMenu` | `.on_context_menu(..)` | `(e: ContextMenuEvent) => void` | 在视图或其内部的视图上请求了上下文菜单。 |

`ContextMenuEvent` 包含视图中的 `position`、根视图中的 `pagePosition`（`Menu.popup` 放置菜单的位置：`Menu.popup(items, e.pagePosition)`）、`modifiers` 以及 DOM 的 `pointerType`：指针为 `"mouse"`、`"pen"` 或 `"touch"`，键盘或读屏软件为 `null`，此时位置是视图的底部起始角，菜单放在这里就会出现在视图下方；Rust 中为 `position`、`page_position`、`modifiers` 和 `pointer_type`（`Option<PointerType>`）。从指针下方的视图向外，最近的一个监听者收到事件。如果比它更近的是文本输入框，或带有编辑菜单的可选中文本（Windows、GPUI 后端、浏览器），则显示它们自己的菜单。平台在按钮按下时根据已挂载的内容做出决定，因此处理函数在事后得到通知，不需要取消任何东西。`disabled` 的视图把这次点击留给外层最近的、未停用的监听者。在触摸屏上用长按打开菜单：用同一个函数处理 `onLongPress`。

每个组件也都接受 `onContextMenu`（`<Button onContextMenu>`、`button().on_context_menu(..)`），以同样的 `ContextMenuEvent` 报告组件的根视图。在那里显示自己菜单的组件（`ContextMenu` 的 trigger）保留这个事件。`DataTable` 和 `Editor` 有自己的 `onContextMenu`，报告的是行和列，或文本中的位置。

### 键盘焦点

在 macOS、Windows、Web 和 Android 上，Tab 按视图树的顺序在停靠点之间移动键盘焦点：输入框、可按压的视图，以及所有设置了 `focusable` 的视图；在 macOS 和 `nsh test` 中，Tab 会越过禁用的输入框和设置了 `focusable={false}` 的输入框，与对这类视图的处理一致。焦点样式（`focus:`、`.focus(..)`）为获得焦点的视图设置样式；它可按压时，按 Return 或空格会按下它。点击会按下视图但不让它获得焦点，所以焦点样式只在键盘聚焦时生效。在 Android 上，可按压的视图是硬件键盘的停靠点，而触摸模式下的点击只会聚焦显式设置了 `focusable` 的视图（或由 ref 聚焦的视图），所以点按钮不会让正在编辑的输入框失去焦点；在第一个和最后一个停靠点上，Tab 和 Shift+Tab 会交给嵌入它的 Android 宿主，而不是绕回。在 Android 上，应用里没有视图获得焦点时（比如启动时和点按之后），第一次按方向键会把焦点移到屏幕上的第一个停靠点，此后方向键按各自的方向移动焦点；嵌入它的 Android 宿主会保留用来移动自身焦点或滚动自身的方向键。

焦点到达的视图会在外层的滚动视图和列表里滚进视野。Tab 会走遍列表的每一行，包括还没渲染的行：焦点到达时列表渲染出下一行，走过最后一行后焦点才离开列表。

焦点和按压相互独立。在获得焦点时接收按键的视图（图表、滑块、用方向键移动选中项的列表）设置 `focusable`，并在获得焦点期间绑定自己的按键（`onFocus` / `onBlur` 配合 [`keymap`](../modules/nsh.md#keymap)）；点击它时，按压照样交给外层可按压的视图，比如一张点开详情页的卡片。

ref 的 `focus()` 像 Tab 一样把键盘焦点移到停靠点上（显示它的焦点样式并触发 `onFocus`），比如在弹层关闭后把焦点还给它的触发器；`blur()` 让焦点离开它。对没有焦点的视图调用 `blur()` 不会移动焦点：别处正在编辑的输入框继续编辑。`Keyboard.dismiss()` 结束任何编辑。

焦点在某个视图自身或其内部任意视图上时，这个视图可以用 `focus-within:`（`focusWithinStyle`、`.focus_within(..)`）设置样式：比如包住正在编辑的输入框的外框，或其中某个按钮持有焦点时的工具栏。`Overlay` 的内容无论显示在哪里，都算在 overlay 所在的视图内部，所以弹出层属于包含其触发元素的视图。在 Rust 中，组件用 ref 的 `on_focus_in(..)` 和 `on_focus_out(..)` 得知焦点进入、离开一个元素；焦点在元素内部的视图之间移动不算进入或离开。

| 属性 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `focusable` | `.focusable(..)` | `boolean` | 可按压的视图为 `true` | 视图是否是 Tab 的停靠点。`true` 让任何视图成为停靠点，无论它自己接收按压，还是把按压留给外层视图；`false` 把可按压的视图留给指针（关闭浮层的背景层、用方向键切换的列表行）。给组件（`<Button focusable={false}>`、`button().focusable(false)`）时，它落在组件作为根画出的那个视图上。 |
| `onFocus` | `.on_focus(..)` | `() => void` | | Tab（或 `focus()`）让视图获得了键盘焦点。 |
| `onBlur` | `.on_blur(..)` | `() => void` | | 键盘焦点离开了视图。 |
| `onKeyDown` / `onKeyUp` | `.on_key_down(..)` / `.on_key_up(..)` | `(e: KeyEvent) => void` | | 硬件按键在聚焦视图或其内部按下 / 在聚焦视图上抬起。`KeyEvent` 为 `{ key, code, modifiers, repeat, defaultPrevented, timestamp, cancelled, isComposing }`；一个事件沿原生窗口内的已启用监听祖先各传播一次（[硬件按键](./keyboard.md#自定义视图的硬件按键)）。聚焦的原生输入框不报告按键：编辑它的按键归它自己。 |
| `onTextInput` | `.on_text_input(..)` | `(e: { text: string }) => void` | | 输入法提交的文本，或按键直接输入的字符，进入聚焦视图时送达。监听 `onTextInput` 即在聚焦期间开启输入法接收；组合期间不送达。 |
| `captureKeys` | `.capture_keys(..)` | `"none" \| "all" \| "text" \| readonly string[]` | `"none"` | 该视图或聚焦后代在原生默认行为之前消费的按键：规范的按键序列，如 `["mod+k", "escape"]`。`defaultPrevented` 报告该决定；应用快捷键优先，原生输入框保留用于编辑的按键（[硬件按键](./keyboard.md#自定义视图的硬件按键)）。 |

```tsx tabs
<View class="rounded-lg p-3 focus:bg-sky-100" onPress={open}>
  <Text>打开</Text>
</View>

{/* 浮层的背景层：点击关闭浮层，Tab 直接越过它进入内容。 */}
<View class="absolute inset-0" focusable={false} onPress={close} />

{/* 卡片里的图表：Tab 停在图表上，点击打开卡片的详情页。 */}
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
    .child(text("打开"))

// 浮层的背景层：点击关闭浮层，Tab 直接越过它进入内容。
view().absolute().inset_0().focusable(false).on_press(close)

// 卡片里的图表：Tab 停在图表上，点击打开卡片的详情页。
view().on_press(open_page).child(
    view()
        .h(px(160.0))
        .focusable(true)
        .focus(|s| s.bg(rgb(0xe0f2fe)))
        .on_focus(move || focused.set(true))
        .on_blur(move || focused.set(false)),
)
```

### 布局与标识

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `onLayout` | `.on_layout(\|frame: &Bounds<Points>\| ..)` | `(e: { bounds: Bounds }) => void` | 每次布局改变视图位置尺寸后，`bounds` 给出相对父视图的 frame `{ origin, size }`。 |
| `ref` | `.element_ref(&handle)` | `ViewRef \| (node: ViewRef) => void` | 元素的 ref（参见 [ref 方法](#ref-方法)）：`ViewRef`，或元素自己基于它的类型。`ref={el}` 赋值给变量，`ref={fn}` 调用函数。 |
| `nativeID` | `.native_id(id)` | `string` | 为视图命名，供其他元素引用，例如输入框引用的 `InputAccessoryView`。 |
| `testID` | `.test_id(id)` | `string` | UI 测试使用的标识（在 Android 上是视图的 resource id）。 |
| `copyText` | `.copy_text(text)` | `string` | 用在文本中的视图或图片（行内附件）上：复制这段文本时在它的位置给出的文字（例如行内公式的源码）。不设置时复制结果不包含它。嵌套的文本片段和不在文本中的元素会忽略它。见[行内视图和图片](./text.md#行内视图和图片)。 |
| `key` | `.key(key)` | `string` | 元素在兄弟元素之间的标识。 |

### 页面的标记

在 Web 上，每个视图都是一个 HTML 元素，即它的属性所表明的元素，让搜索引擎和屏幕阅读器看到页面的标题、段落、链接和地标区域；布局、样式和事件仍是视图自己的。其他平台照常绘制视图。

| 视图是什么 | Web 上的元素 |
|---|---|
| `role="header"`，`accessibilityLevel` 为 1 到 6（Rust 中为 `.role(AccessibilityRole::Header)`、`.accessibility_level(n)`） | `h1` … `h6`（没有级别时为 `h2`） |
| 带 `href` 的 [`Link`](./link.md) | 指向 `href` 的 `a` |
| `web={{ element }}`（Rust 中为 `.web_element(WebElement::P)`） | 它指定的元素：`"p"`、`"nav"`、`"header"`、`"footer"`、`"main"`、`"article"`、`"section"`、`"aside"`、`"ul"`、`"ol"`、`"li"`、`"strong"`、`"em"`、`"blockquote"`、`"figure"`、`"figcaption"`、`"time"`、`"address"`；优先于 `role` |
| 其他 | `div` |

链接的按压归 `Link`：普通点击触发它的 `onOpen`（配合 `openWith="app"`，应用照常导航）；爬虫跟随 `href`，按住修饰键点击或用鼠标中键点击时像浏览器链接一样打开它。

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

[Web](../docs/web.md#搜索引擎) 展示了用这种方式构建的完整站点。

### 驱动动画值的手势

这些属性把手势绑定到[原生动画值](../modules/nsh.md#animation)，值在 UI 线程上变化，每帧都不经过应用代码。参见[触摸与手势](../docs/touch-and-gestures.md)。

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `pan` | `.pan_values(Some(&x), Some(&y))` | `{ x?: AnimatedValue; y?: AnimatedValue }` | 拖动驱动这些值（单位为点）。 |
| `onPanStart` | `.on_pan_start(..)` | `(e: PanEvent) => void` | 拖动开始。 |
| `onPanEnd` | `.on_pan_end(..)` | `(e: PanEvent) => void` | 拖动结束，带有松手时的速度（例如用来启动 `decay`）。 |
| `pinch` | `.pinch_value(&scale)` | `{ scale?: AnimatedValue }` | 双指捏合驱动 `scale`。 |
| `onPinchStart` / `onPinchEnd` | `.on_pinch_start(..)` / `.on_pinch_end(..)` | `(e: { scale: number; velocity: number }) => void` | 捏合开始 / 结束。 |
| `rotation` | `.rotation_value(&angle)` | `{ angle?: AnimatedValue }` | 双指旋转驱动 `angle`（角度）。 |
| `onRotationStart` / `onRotationEnd` | `.on_rotation_start(..)` / `.on_rotation_end(..)` | `(e: { rotation: number; velocity: number }) => void` | 旋转开始 / 结束。 |

`PanEvent` 为 `{ cancelled, origin, translation, velocity, value? }`（Rust 中为 `cancelled`、`origin`、`translation`、`velocity_x`、`velocity_y`、`value_x`、`value_y`）：系统是否取消了拖动、手指按下的位置（在 surface 中，与触摸的 page 位置相同）、自开始以来的位移和以点每秒计的速度（`Point`），以及此刻所绑定值的数值，即 `pan` 绑定的轴的 `{ x?, y? }`（拖动可能在动画中途抓住一个值）。视图的 `panActivation` 决定拖动何时开始：超过它的偏移、只朝一个 `direction`，或者从屏幕的某条 `edge` 开始（[触摸与手势](../docs/touch-and-gestures.md#单向拖动与屏幕边缘拖动)）。

### 原始触摸与响应者系统

对于上面属性覆盖不到的手势，每个元素都支持触摸与响应者属性：
`onTouchStart`、`onTouchMove`、`onTouchEnd`、`onTouchCancel`（以及对应的 `…Capture` 形式）、
`onStartShouldSetResponder`、`onMoveShouldSetResponder`（以及 `…Capture`）、`onResponderGrant`、`onResponderReject`、
`onResponderStart`、`onResponderMove`、`onResponderEnd`、`onResponderRelease`、`onResponderTerminate` 和
`onResponderTerminationRequest`。每个处理函数都会收到一个 `GestureResponderEvent`
（`{ identifier, locationX, locationY, pageX, pageY, target, timestamp, touches, changedTouches, nativeEvent,
stopPropagation() }`）；`…ShouldSetResponder` 回调还会收到 `gestureState`（`dx`、`dy`、`vx`、`vy` 等）。
`onResponderGrant` 返回 `true` 可阻止原生滚动视图接管触摸。`panActivation`
（`{ activeOffsetX, activeOffsetY, failOffsetX, failOffsetY }`）让视图只在平台激活它的拖动后才成为响应者，
滚动视图里的拖动因此把另一个轴留给滚动视图（[触摸与手势](../docs/touch-and-gestures.md#滚动视图里的拖动panactivation)）。
[`PanResponder`](../modules/nsh.md#panresponder) 中的 `PanResponder` 就构建在它们之上。在 Rust 中，`.on_touch(..)` 接收每次触摸（`TouchEvent`），`.claim_touches(..)` 决定视图何时接管触摸，`.on_responder_grant(..)`、`.on_responder_move(..)`、`.on_responder_release(..)` 等跟随响应者状态。

### 无障碍

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `accessible` | `.accessible(..)` | `boolean` | 视图对辅助技术而言是一个整体元素，子元素不再单独暴露。 |
| `accessibilityLabel` | `.label(..)` | `string` | 屏幕阅读器朗读的内容。没有标签的视图会朗读其中的文本。 |
| `accessibilityHint` | `.hint(..)` | `string` | 激活该元素会发生什么。 |
| `accessibilityDescription` | `.accessibility_description(..)` | `string` | 名字之外对元素的说明，在名字之后朗读（对话框的说明文字）。 |
| `role` | `.role(AccessibilityRole::Button)` | `AccessibilityRole` | 元素是什么（`"button"`、`"header"`、`"link"`、`"switch"` 等）。 |
| `accessibilityState` | `.accessibility_state(..)` | `{ disabled?, selected?, checked?, busy?, expanded?, pressed?, current? }` | 辅助技术报告的状态（`checked` 和 `pressed` 可以是 `"mixed"`；`current` 为 `true` 或 `"page"`、`"step"`、`"location"`、`"date"`、`"time"`）。 |
| `accessibilityLevel` | `.accessibility_level(..)` | `number` | 标题的级别（1 为最高），树节点的深度（顶层为 1）。 |
| `accessibilityActiveDescendant` | `.accessibility_active_descendant(..)` | `ViewRef \| null` | 获得焦点的元素里当前活动的那一项：组合框高亮的选项、列表的光标行（[无障碍](../docs/accessibility.md#获得焦点的元素里的活动项)）。 |
| `accessibilityControls` | `.accessibility_controls(..)` | `ViewRef \| readonly ViewRef[] \| null` | 控件操作的元素，例如展开按钮对应的直接子行。 |
| `accessibilityDescribedBy` | `.accessibility_described_by(..)` | `ViewRef \| null` | 文字用来说明这个元素的元素：输入框的错误提示行（[无障碍](../docs/accessibility.md#说明另一个元素的元素)）。 |
| `accessibilityValue` | `.accessibility_value(..)` | `{ min?, max?, now?, text? }` | 范围类或文本类元素的值。 |
| `accessibilityElementsHidden` | | `boolean` | 对辅助技术隐藏该视图及其子树。 |
| `accessibilityLiveRegion` | `.accessibility_live_region(..)` | `"none" \| "polite" \| "assertive"` | 视图的变化如何自动播报：Android 上的 TalkBack、macOS 上的 VoiceOver、web 的 `aria-live`、Windows 上的实时区域。 |
| `importantForAccessibility` | | `"auto" \| "yes" \| "no" \| "no-hide-descendants"` | 是否暴露该视图。 |
| `accessibilityActions` | | `{ name: string; label?: string }[]` | 提供给辅助技术的自定义操作。 |
| `onAccessibilityAction` | `.on_accessibility_action(..)` | `(e: { actionName: string }) => void` | 用户触发了 `accessibilityActions` 中的某个操作。 |

参见[无障碍](../docs/accessibility.md)。

### 平台专属属性

在 TSX 中，只在某个平台上存在的属性放在以该平台命名的对象里，这样共享属性在各平台上保持一致。只有当前平台的对象会被发送，其他的会被忽略。Rust 的构建器以方法的形式提供它们，在各自的平台上生效。

| 属性 | 说明 |
|---|---|
| `ios={{…}}` | iOS 和 Mac Catalyst。`<Input>`、`Dialog` 和 `WebView` 有各自的键。 |
| `android={{…}}` | Android。所有元素都支持 `ripple`、`elevation` 和 `accessibilityLiveRegion`（见下表）。 |
| `desktop={{…}}` | 桌面平台和桌面浏览器；在移动端被忽略。所有元素都支持 `windowDrag`（见下表）。 |
| `web={{…}}` | 浏览器；在其他平台被忽略。 |

| `android` 键 | Rust | 类型 | 说明 |
|---|---|---|---|
| `ripple` | `.ripple(Ripple { .. })` | `{ color?, borderless?, radius?, foreground? }` | 按下时的 Material 水波纹。 |
| `elevation` | `.elevation(px(2.0))` | `number` | 根据视图形状生成的 Material 阴影（单位为点）。 |
| `accessibilityLiveRegion` | | `"none" \| "polite" \| "assertive"` | 在 Android 上的播报方式；不带 bag 的同名 prop 在其他平台也一样。 |

| `desktop` 键 | Rust | 类型 | 说明 |
|---|---|---|---|
| `windowDrag` | `.window_drag(..)` | `boolean` | 按住视图拖动窗口，像按住标题栏一样；`false` 让可拖动视图中的一部分保持可点击。见[自定义标题栏](../modules/nsh-desktop.md#自定义标题栏)。 |
| `windowControl` | `.window_control(..)` | `"minimize" \| "maximize" \| "close"` | 这个视图就是应用自绘标题栏中对应的窗口按钮：平台执行它的按下动作，辅助技术把它识别为该按钮。 |
| `windowResize` | `.window_resize(..)` | `"top" \| "bottom" \| "left" \| "right" \| "topLeft" \| "topRight" \| "bottomLeft" \| "bottomRight"` | 按住这个视图从对应的边或角调整无边框窗口的大小。 |

```tsx tabs
<View onPress={save} android={{ ripple: { color: "#00000022" }, elevation: 2 }} class="rounded-lg bg-white p-4">
  <Text>保存</Text>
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
    .child(text("保存"))
```

参见[平台相关代码](../docs/platform-specific.md)。

## ref 方法

在 TSX 中 `ref` 收到元素的 ref，类型是元素自己的：`View`、`Text`、`Image`、`Canvas`、`Overlay` 和 `Shader` 是 `ViewRef`（`focus`、`blur`、`measure`），其他元素是在 `ViewRef` 之上加上自身方法的类型：`InputRef`（`Input`）、`ScrollRef`（`Scroll`）、`ListRef`（`List`）、`WebViewRef`（`WebView`）、`VideoRef`（`Video`）和 `NativeComponentRef`（原生组件）。在 Rust 中，`element_ref()` 创建一个 `ElementRef` 句柄，由 `.element_ref(&handle)` 附加到元素上。它们的方法向原生视图发送命令，与同一轮中先前的改动按顺序执行。各元素页面会说明哪些方法适用。ref 变量请按元素自己的类型声明（`<Input>` 用 `let field!: InputRef`）：声明为 `ViewRef` 的变量不能用在 ref 带有自己方法的元素上。

| 方法 | Rust | Ref | 说明 |
|---|---|---|---|
| `focus()` / `blur()` | `focus()` / `blur()` | `ViewRef` | 让 `<Input>` 获取焦点（弹出键盘），或让可按下的视图获得键盘焦点 / 失去焦点。 |
| `measure()` | `measure()` | `ViewRef` | [视图的位置](../docs/touch-and-gestures.md)。 |
| `reveal({ vertical?, horizontal?, animated? })` | `reveal(options)` | `ViewRef` | [滚动视图外围的滚动视图](../docs/scrolling.md#把视图滚到可见处)，让它显示出来。 |
| `setSelection(start, end?)` | `set_selection(start, end)` | `InputRef` | 选中 `start..end`（UTF-16 单位）；省略 `end` 时为光标。 |
| `insertText(text)` | `insert_text(text)` | `InputRef` | 以用户编辑的方式用 `text` 替换选区，是撤销历史中的一步（iOS、macOS、Linux、Web、无头测试）。 |
| `scrollTo({ x?, y?, animated? })` | `scroll_to(point, animated)` | `ScrollRef`、`ListRef` | 滚动到某个偏移量。 |
| `zoomTo({ scale, x?, y?, animated? })` | `zoom_to(scale, center, animated)` | `ScrollRef`（可缩放的 `<Scroll>`） | 围绕内容中的某点缩放到 `scale`。 |
| `scrollToOffset({ offset, animated? })` | `scroll_to_offset(offset, animated)` | `ListRef` | 沿列表方向滚动到某个偏移量。 |
| `scrollToIndex({ index, animated?, viewPosition?, viewOffset? })` | `scroll_to_index(index, position, offset, animated)` | `ListRef` | 把某一项滚动到可见区域。 |
| `scrollToEnd({ animated? })` | `scroll_to_end(animated)` | `ScrollRef`、`ListRef` | 滚动到内容末尾。 |
| `measureScrollPosition()` | `measure_scroll_position()` | `ListRef` | [视口起点落在哪一行](../docs/lists.md#keeping-a-reading-position)。 |
| `reload()`、`goBack()`、`goForward()`、`stopLoading()`、`injectJavaScript(script)`、`postMessage(data)` | `reload()`、`go_back()`、`go_forward()`、`stop_loading()`、`inject_java_script(..)`、`post_message(..)` | `WebViewRef` | 控制页面。 |
| `seek(seconds)` | `seek(seconds)` | `VideoRef` | 跳转到某个时间点。 |
| `command(name, args?)` | `command(name, args)` | `NativeComponentRef` | 调用已注册原生组件的命令（[`nativeComponent`](../modules/nsh.md#nativecomponent-and-nativemodule)）。 |

```tsx tabs
import { type InputRef, View } from "nsh";
import { Input } from "nsh/base";

let input!: InputRef;
<View onPress={() => input.focus()}>
  <Input ref={input} placeholder="点击这一行开始输入" />
</View>;
```

```rust tabs
let field = element_ref();

view()
    .on_press(move || field.focus())
    .child(input().element_ref(&field).placeholder("点击这一行开始输入"))
```

## 为什么处理函数不会阻塞 UI

主线程从不等待应用代码。当系统需要立即得到答复时（这段文本能否修改、返回键能否返回上一页、这个 sheet 能否关闭），NSH 会根据事先设置好的属性（`maxLength`、`popOnBack`、`closeOnSwipe` 等）在原生侧作答，事件随后才送达应用。正因如此，这类行为都是属性，而不是处理函数的返回值。
