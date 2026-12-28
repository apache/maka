---
title: 无障碍
description: 让应用配合 VoiceOver 和 TalkBack 使用：标签、角色、状态、值、自定义操作、分组与隐藏、播报与焦点、文字大小以及减少动态效果。
order: 120
group: interaction
---

# 无障碍

NSH 用原生视图渲染，所以平台的辅助技术（iOS 和 Mac Catalyst 上的 VoiceOver、Android 上的 TalkBack、切换控制、语音控制等）看到的是应用真实的视图层级。你需要补充的是这些技术无法推断的描述：元素是什么、说什么、处于什么状态、能做什么。所有元素都接受下面的方法（Rust）和属性（TSX）。

## 无需任何操作就能得到的

- **文本会被朗读。** 文本元素是一个无障碍元素，标签就是它的文字。没有标签的视图会朗读其内部的文字。
- **文本里的链接和行内视图可以逐个到达。** 在 iOS 和 macOS 的 VoiceOver 下，文本中每个可按压的片段（嵌套的 `<Text onPress>`、Markdown 链接）各是一个链接，激活即按下它，用链接转子可在链接间跳转；文本里的每个行内视图各是一个元素，在句中它所在的位置被读到。在 iOS 上，给了标签、角色或自身带按压的文本仍是一个元素。在 Android 的 TalkBack 下，用“链接”阅读控件在链接间移动，双击打开当前链接，或文本里唯一的链接；读文本时，行内视图的文字在句中它所在的位置一起读出，每个视图在文本之后也各是一个元素。在 Web 上，行内视图同样在句中它所在的位置被读到，文本的名称也包含其行内视图的文字。
- **可按压视图是元素。** 带按压或长按处理函数（`.on_press`、`onPress`）的视图默认是无障碍元素，激活它（在 VoiceOver 或 TalkBack 下双击）就会按下它。如果这些按压另有途径可以到达（例如应用自己绘制、按下即放置光标的文本区域），`.accessible(false)`（`accessible={false}`）让这个视图不再是元素，它里面的内容仍会被读到。
- **输入框是文本框**，带有占位文字、值和键盘。
- **文字跟随用户的大小设置。** 见[文字大小](#文字大小)。

## 标签、提示与角色

```tsx tabs
<View
  onPress={play}
  role="button"
  accessibilityLabel="Play"
  accessibilityHint="Starts the song"
  style={{ width: 44, height: 44, alignItems: "center", justifyContent: "center" }}
>
  <Text>▶</Text>
</View>
```

```rust tabs
view()
    .on_press(play)
    .role(AccessibilityRole::Button)
    .label("Play")
    .hint("Starts the song")
    .size(px(44.0))
    .items_center()
    .justify_center()
    .child(text("▶"))
```

| Rust | TSX | 类型 | 说明 |
|---|---|---|---|
| `.accessible(..)` | `accessible` | `boolean` | 视图作为一个整体元素提供给辅助技术；子元素不单独暴露。 |
| `.label(..)` | `accessibilityLabel` | `string` | 屏幕阅读器朗读的内容，代替内部的文字。 |
| `.hint(..)` | `accessibilityHint` | `string` | 激活元素会发生什么，在停顿后朗读。 |
| `.accessibility_description(..)` | `accessibilityDescription` | `string` | 名字之外对元素的说明，在名字之后朗读：对话框的说明文字、输入框要求的格式。 |
| `.role(..)` | `role` | `AccessibilityRole` | 元素是什么。 |
| `.accessibility_state(..)` | `accessibilityState` | `AccessibilityState` | 它的状态：禁用、选中、勾选、忙碌、展开、按下、当前项、弹出层。`selected` 同时让选中样式生效，`checked` 为 true 时让勾选样式生效，为 `"mixed"` 时让半选样式生效，`pressed` 为 true 时让按下样式生效。 |
| `.accessibility_level(..)` | `accessibilityLevel` | `number` | 标题的级别（1 为最高），树节点的深度（顶层为 1）。 |
| `.accessibility_value(..)` | `accessibilityValue` | `{ min?, max?, now?, text? }` | 范围类或文本类元素的值。 |
| `.accessibility_active_descendant(..)` | `accessibilityActiveDescendant` | `ViewRef \| null` | 获得焦点的元素里当前活动的那一项：组合框高亮的选项、列表的光标行。 |
| `.accessibility_controls(..)` | `accessibilityControls` | `ViewRef \| readonly ViewRef[] \| null` | 控件操作的元素，例如展开按钮对应的直接子行。 |
| `.accessibility_described_by(..)` | `accessibilityDescribedBy` | `ViewRef \| null` | 文字用来说明这个元素的元素：输入框的错误提示行。 |
| `.accessibility_actions(..)` | `accessibilityActions` | `{ name, label? }[]` | 提供给辅助技术的操作。 |
| `.on_accessibility_action(..)` | `onAccessibilityAction` | `(e: { actionName }) => void` | 执行了某个操作（Rust：操作名称）。 |
| `.accessibility_elements_hidden(..)` | `accessibilityElementsHidden` | `boolean` | 对辅助技术隐藏该视图及其子树。 |
| | `importantForAccessibility` | `"auto" \| "yes" \| "no" \| "no-hide-descendants"` | 视图（及其子树）是否暴露。 |
| `.accessibility_live_region(..)` | `accessibilityLiveRegion` | `"none" \| "polite" \| "assertive"` | 视图的变化如何自动播报：Android 上的 TalkBack、macOS 上的 VoiceOver、web 的 `aria-live`、Windows 上的实时区域。 |
| `.test_id(..)` | `testID` | `string` | UI 测试用的标识（iOS 上的 accessibility identifier，Android 上的 resource id）；不会被朗读。 |

给每个只有图标的控件加上标签：屏幕阅读器无法朗读一个符号或一张图片。标签保持简短，不要包含角色（写 "Play"，不要写 "Play button"）：角色会单独播报。

组件（`<Switch>`、`switch()`）直接在自己的元素上接受这些属性，不用在外面再包一层视图。TSX 里它们是组件的 props，`tooltip` 和 `focusable` 也一样；Rust 里它的元素有 `.test_id(..)`、`.accessibility_label(..)`、`.accessibility_description(..)`、`.accessibility_value(..)`、`.accessibility_actions(..)` 配 `.on_accessibility_action(..)`、`.accessibility_active_descendant(..)` 和 `.accessibility_controls(..)`，还有 `.tooltip(..)` 与 `.focusable(..)`。它们落在组件作为根画出的那个元素上，覆盖组件自己给的值，组件层层嵌套时以最外层为准；动作则加在组件自己的动作之后，不设（`None` 或空目标列表）时保留组件自己的值。角色和状态仍由组件决定：它们说明组件是什么。组件自己声明了同名 prop 时（如 `Switch` 的 `accessibilityLabel`），按那个 prop 处理：含义由组件决定，Rust 里它的 setter 先于元素上的同名方法。

### 角色

角色（`.role(AccessibilityRole::Header)`、`role="header"`）告诉用户这是哪一类元素、如何操作。在 Rust 中它是 `AccessibilityRole` 的一个变体（`Button`、`Header`、`Switch` 等）；TSX 的取值有 `"none"`、`"button"`、`"link"`、`"search"`、`"textbox"`、`"image"`、`"imagebutton"`、`"keyboardkey"`、`"text"`、`"adjustable"`、`"header"`、`"summary"`、`"alert"`、`"status"`、`"checkbox"`、`"combobox"`、`"menu"`、`"menubar"`、`"menuitem"`、`"progressbar"`、`"radio"`、`"radiogroup"`、`"scrollbar"`、`"spinbutton"`、`"switch"`、`"tab"`、`"tablist"`、`"timer"`、`"toolbar"`、`"list"`、`"grid"`、`"table"`、`"rowgroup"`、`"row"`、`"columnheader"`、`"cell"`（[`Table`](../elements/table.md) 各部件的角色），以及 `"listbox"` 和 `"option"`（一组可供选择的选项，例如 [`Select`](../elements/select.md) 弹出的列表，及其中的选项，选中的那项由 `accessibilityState.selected` 标出），`"group"`（一组相关的元素），`"region"`（值得单独到达的一块区域，例如折叠面板的内容），`"navigation"`（在应用内跳转的一组链接，例如分页），`"tree"` 和 `"treeitem"`（可展开、收起的节点，各在自己的 `accessibilityLevel`），`"menuitemcheckbox"` 和 `"menuitemradio"`（可勾选的菜单项，单独勾选或在一组中单选），`"dialog"` 和 `"alertdialog"`（位于应用其余内容之上、以 `accessibilityLabel` 命名的对话框，以及请用户确认某件事的对话框；[`Dialog`](../elements/dialog.md) 默认是 `"dialog"`，除非它的 `role` 另有指定），`"tabpanel"`（标签列表中选中的标签页所显示的内容，标签页用 `accessibilityControls` 指向它；[`DockArea`](../elements/dock.md) 的每个组都是一个）。

最常用的几个：

- `"button"` 用于不是链接的可按压元素；`"link"` 用于跳转到内容。
- `"header"` 用于分区标题：屏幕阅读器用户会在标题之间跳转来快速浏览页面。平台能读出级别时，`accessibilityLevel` 给出它的级别（1 为最高）。
- `"button"` 配合 `accessibilityState.pressed` 用于切换按钮，即保持开或关的按钮（工具栏里的加粗）。
- `"navigation"` 包住在页面之间跳转的链接，当前页的链接带 `accessibilityState.current: "page"`。
- `"textbox"` 用于用户输入文本的输入框，当它是应用自己的视图而不是 [`Input`](../elements/input.md) 时（后者的原生输入框本身就有这个角色）。
- `"switch"`、`"checkbox"`、`"radio"` 配合 `accessibilityState.checked`。
- `"adjustable"` 用于滑块和步进器，配合 `accessibilityValue` 以及 `increment` / `decrement` 操作（[`Slider`](../elements/slider.md) 的每个滑块都是）。
- `"spinbutton"` 用于存放一个数字、也能步进的输入框，配合同样的值和操作（[`NumberInput`](../elements/number-input.md) 的输入框）。
- `"image"` 用于有意义的图片，并加上标签；装饰性图片应当隐藏。

```tsx tabs
<Text role="header" style={{ fontSize: 22, fontWeight: "700" }}>Settings</Text>
```

```rust tabs
text("Settings")
    .role(AccessibilityRole::Header)
    .text_size(px(22.0))
    .font_weight(FontWeight::BOLD)
```

### 状态与值

应用里的开关用 `nsh/base` 的 [`Switch`](../elements/switch.md)，角色和状态由它自己设置。下面的例子展示在视图上设置角色和状态的效果。

```tsx tabs
// 用视图画出来的开关。
<View
  onPress={() => on.set(!on())}
  role="switch"
  accessibilityLabel="Wi-Fi"
  accessibilityState={{ checked: on() }}
  hitSlop={8}
  class="h-[31px] w-[51px] rounded-full p-0.5 transition-colors"
  classList={{ "bg-green-500": on(), "bg-zinc-300": !on() }}
>
  <View class="size-[27px] rounded-full bg-white transition-transform" classList={{ "translate-x-5": on() }} />
</View>
```

```rust tabs
use nsh_core::{Checked, prelude::*};

// 用视图画出来的开关。
view()
    .on_press(move || on.update(|v| *v = !*v))
    .role(AccessibilityRole::Switch)
    .label("Wi-Fi")
    .accessibility_state(move || AccessibilityState {
        checked: Some(if on.get() { Checked::True } else { Checked::False }),
        ..AccessibilityState::default()
    })
    .hit_slop(EdgeInsets::all(px(8.0)))
    .w(px(51.0))
    .h(px(31.0))
    .rounded_full()
    .p(px(2.0))
    .bg(move || if on.get() { rgb(0x22c55e) } else { rgb(0xd4d4d8) })
    .child(
        view()
            .size(px(27.0))
            .rounded_full()
            .bg(white())
            .style_with(move |s| s.translate_x(px(if on.get() { 20.0 } else { 0.0 }))),
    )
```

状态在 Rust 中是 `AccessibilityState { disabled, selected, checked: Option<Checked>, busy, expanded, pressed: Option<Checked>, current: Option<AccessibilityCurrent>, has_popup, invalid }`，在 TSX 中是 `{ disabled?, selected?, checked?: boolean | "mixed", busy?, expanded?, pressed?: boolean | "mixed", current?: boolean | "page" | "step" | "location" | "date" | "time", hasPopup?, invalid? }`。`pressed` 让按钮成为切换按钮（ARIA 的 `aria-pressed`）；在 Web 上，ARIA 的按钮没有选中状态，`selected` 的按钮读作已按下；一开始未选中的按钮，第一次选中之后才读作切换按钮（要从一开始就这样读，请设置 `pressed`）；`current` 标出一组中的当前项（ARIA 的 `aria-current`）：分页的当前页、向导的当前步骤；`hasPopup` 标出打开弹出层、菜单或列表的触发器（ARIA 的 `aria-haspopup`），它的 `expanded` 表示弹出层是否打开，没有 `hasPopup` 的 `expanded` 元素是就地展开内容的折叠项（`Popover`、`Menu`、`HoverCard`、`Select`、`Combobox` 和 `DatePicker` 会在各自的触发器上设置它）；`invalid` 标出没有通过应用校验的内容（ARIA 的 `aria-invalid`）：文字被拒绝的输入框、必选却留空的下拉选择。读屏随元素一起读出它，`aria-invalid:` 类可以为它设置样式。禁用视图（`.disabled(..)`、`disabled`）也意味着禁用状态。带 `min`、`max` 和 `now` 的 `accessibilityValue` 以百分比朗读；带 `text` 时按原文朗读（"3 of 10"、"Medium"）。

在 iOS 和 Android 上，系统自己没有朗读词的状态（选中、部分选中、展开、收起、当前、无效）由 NSH 提供朗读词。它们使用应用文字显示的语言（[国际化](./i18n.md)），包括 `setLocale` 选择的语言，并随它改变：英文、中文（简体和繁体）、日文或韩文。其他平台用读屏自己的词朗读这些状态。

### 获得焦点的元素里的活动项

有的控件在用户浏览其中各项时一直保有键盘焦点：方向键走过组合框的列表时，焦点仍在它的输入框里；列表移动的是一行光标。`accessibilityActiveDescendant` 指出当前活动的那一项，`accessibilityControls` 指出控件所控制的元素，这样焦点留在用户打字的地方，屏幕阅读器也会在每一项变为活动时读出它。两者都接受被指元素的 ref（TSX 中是 `ViewRef`，Rust 中是 `ElementRef`），被指的元素可以比控件晚渲染，例如虚拟化列表的行；被指的元素不在屏幕上时，这个关系不指向任何元素。

展开按钮可以用一组已挂载的 ref 指向直接子行：在 TSX 中，若用 `signal<ViewRef>()` 保存目标 ref，可写 `accessibilityControls={[design(), docs()].filter((row): row is ViewRef => row != null)}`；Rust 中对应 `.accessibility_controls(vec![design, docs])`。Web、macOS、Windows 和 Linux 按给定顺序暴露已挂载的目标，重复的目标只出现一次。空数组或 `null` 可清除视图的关系。

```tsx tabs
// 一直保有焦点、移动光标行的列表。
const cursor = signal(0);
const rows = signal<ViewRef[]>([]);
<View
  role="listbox"
  accessibilityLabel="Results"
  focusable
  accessibilityActiveDescendant={rows()[cursor()] ?? null}
>
  <Each of={results()}>
    {(result, i) => (
      <View
        ref={(row) =>
          rows.update((all) => {
            const next = all.slice();
            next[i()] = row;
            return next;
          })
        }
        role="option"
        accessibilityState={{ selected: cursor() === i() }}
      >
        <Text>{result().title}</Text>
      </View>
    )}
  </Each>
</View>
```

```rust tabs
// 一直保有焦点、移动光标行的列表。
let rows: Rc<Vec<ElementRef>> = Rc::new(results.iter().map(|_| element_ref()).collect());
let named = rows.clone();
view()
    .role(AccessibilityRole::Listbox)
    .label("Results")
    .focusable(true)
    .accessibility_active_descendant(move || named.get(cursor.get()).copied())
    .children(results.iter().enumerate().map(|(i, result)| {
        view()
            .role(AccessibilityRole::Option)
            .element_ref(&rows[i])
            .accessibility_state(move || AccessibilityState {
                selected: cursor.get() == i,
                ..AccessibilityState::default()
            })
            .child(text(result.title.clone()))
    }))
```

在 Web 上它们是 `aria-activedescendant` 和 `aria-controls`；在 macOS 上 VoiceOver 把活动项当作控件的选中子元素读出。`Select`、`Combobox` 和 `Command` 用这种方式指出高亮的项和它们的列表，在其他平台上它们自己把高亮的项读给屏幕阅读器。

### 说明另一个元素的元素

表单把输入框的错误或帮助写在单独的一行里，与输入框分开。在输入框上用 `accessibilityDescribedBy` 指出这一行，屏幕阅读器每次焦点来到输入框时都会在它的名称之后读出这行文字，这行文字变了也会读新的。它和 `accessibilityControls` 一样接受被指出元素的 ref；那个元素里的标签和文字就是输入框的说明，代替输入框自己的 `accessibilityDescription`，被指出的元素不在屏幕上时，输入框自己的说明又回来。这一行可以设 `accessibilityHidden`，让它只随输入框读一次：被指出的元素照样读出它的文字。每个平台都在读说明的地方读它；在 Web 上它是 `aria-describedby`。

```tsx tabs
// 输入框和它下面的错误行。
const error = signal<ViewRef>();
<View>
  <Input
    accessibilityLabel="Name"
    accessibilityState={{ invalid: message() != null }}
    accessibilityDescribedBy={message() != null ? error() ?? null : null}
  />
  <If when={message()}>
    <Text ref={error}>{message()}</Text>
  </If>
</View>
```

```rust tabs
// 输入框和它下面的错误行。
let error = element_ref();
view()
    .child(
        input()
            .label("Name")
            .accessibility_state(move || AccessibilityState {
                invalid: message.get().is_some(),
                ..AccessibilityState::default()
            })
            .accessibility_described_by(move || message.get().map(|_| error)),
    )
    .child(when(
        move || message.get().is_some(),
        move || text(move || message.get().unwrap_or_default()).element_ref(&error),
    ))
```

## 操作

可按压视图已经支持激活。其他操作用 `accessibilityActions` 声明，用 `onAccessibilityAction` 处理；Rust 组件用 `.on_accessibility_action(|name: &str| ..)` 收到所执行操作的名称：

```tsx
function Quantity() {
  const n = signal(1);
  return (
    <View
      accessible
      role="adjustable"
      accessibilityLabel="Quantity"
      accessibilityValue={{ text: String(n()) }}
      accessibilityActions={[{ name: "increment" }, { name: "decrement" }]}
      onAccessibilityAction={(e) => {
        if (e.actionName === "increment") n.update((v) => v + 1);
        if (e.actionName === "decrement") n.update((v) => Math.max(0, v - 1));
      }}
      style={{ flexDirection: "row", alignItems: "center", gap: 12 }}
    >
      <View onPress={() => n.update((v) => Math.max(0, v - 1))}><Text>−</Text></View>
      <Text>{n()}</Text>
      <View onPress={() => n.update((v) => v + 1)}><Text>+</Text></View>
    </View>
  );
}
```

有些操作名称是标准的，对应平台自己的手势：

| 名称 | iOS（VoiceOver） | Android（TalkBack） |
|---|---|---|
| `activate` | 双击 | 双击（点击） |
| `increment`、`decrement` | 向上 / 向下轻扫，随后 VoiceOver 读出新值 | 向前 / 向后滚动 |
| `longpress` | | 双击并按住 |
| `expand`、`collapse` | | 展开 / 收起 |
| `magicTap` | 双指双击 | |
| `escape` | 双指 Z 字形擦除 | |

带有 `increment` 或 `decrement` 的元素，不论角色如何都是可调整的：图表保持 `"image"` 角色，同样能用 VoiceOver 的轻扫和 TalkBack 的滚动逐个切换数据点，每一步之后读出它的 `accessibilityValue`。

在 macOS 上，`activate` 是元素的按下操作，`increment` / `decrement` 是它的标准可调整操作。

其他名称都成为自定义操作，以 `label`（或名称）列在 VoiceOver 的操作转子和 TalkBack 的操作菜单中。自定义操作是滑动删除之类手势的无障碍替代：

```tsx
<View
  accessibilityActions={[{ name: "archive", label: "Archive" }, { name: "delete", label: "Delete" }]}
  onAccessibilityAction={(e) => (e.actionName === "archive" ? archive(mail.id) : remove(mail.id))}
>
  …
</View>
```

读取 signal 或[翻译](i18n.md)的标签会在已挂载的元素上跟着更新：应用切换语言时，操作换上新标签，元素本身、`onAccessibilityAction` 收到的名称和读屏焦点都保持不变。在 Rust 中给 `.accessibility_actions(..)` 传一个闭包：

```tsx tabs
<View
  accessibilityActions={[{ name: "delete", label: t("mail.delete") }]}
  onAccessibilityAction={() => remove(mail.id)}
>
  …
</View>
```

```rust tabs
view()
    .accessibility_actions(|| {
        vec![AccessibilityActionDef {
            name: "delete".into(),
            label: Some(t!("mail.delete").into()),
        }]
    })
    .on_accessibility_action(move |name: &str| {
        if name == "delete" {
            remove(id);
        }
    })
```

## 分组与隐藏

让视图成为无障碍元素（`.accessible(true)`、`accessible`）会让一个视图成为一个整体元素：带标题、副标题和价格的卡片会一次读完，而不需要用户在三段文字之间来回轻扫。

```tsx tabs
<View accessible onPress={open} role="button" style={{ padding: 16 }}>
  <Text>Blue jacket</Text>
  <Text>Size M</Text>
  <Text>$120</Text>
</View>
```

```rust tabs
view()
    .accessible(true)
    .on_press(open)
    .role(AccessibilityRole::Button)
    .p(px(16.0))
    .child(text("Blue jacket"))
    .child(text("Size M"))
    .child(text("$120"))
```

带标签的容器仍是容器：`"list"`、`"listbox"`、`"group"`、`"toolbar"`、`"radiogroup"`、`"tablist"`、`"navigation"`、`"region"`、`"dialog"`、`"table"`、`"grid"`、`"alert"` 或 `"status"` 的标签是读屏进入时念出的名字，里面的元素仍然一个个读到。带标签的 alert、status、table 或 grid 里没有可读的内容时，读屏念出它的标签。VoiceOver 还会告诉用户列表从哪里开始、到哪里结束。只有要整体朗读时，才把容器设为无障碍元素。

按钮作为一个元素朗读，和网页一样，按钮里的内容只用于呈现。`"button"` 角色的视图（或可按压的视图）把里面的文字读作自己的名字；设置了 `accessibilityLabel` 时，名字就是这个标签，里面的文字不再朗读。嵌套在里面的按钮仍是各自独立的元素。所以在包含其他按钮的可点击卡片上，要么不设标签，让里面的文字作为名字，要么把用户需要听到的内容都写进标签。

隐藏没有信息量的东西：装饰性图片、分隔线、旁边文字已经表达了同样意思的图标。

```tsx
<Image src={decoration} accessibilityElementsHidden importantForAccessibility="no-hide-descendants" />
```

`accessibilityElementsHidden`（iOS 的叫法）和 `importantForAccessibility="no-hide-descendants"`（Android 的叫法）在两个平台上都会隐藏子树；两者同时设置也没有坏处。

## 屏幕阅读器与用户的设置

在 Rust 中，prelude 报告用户的设置并与屏幕阅读器交互：`screen_reader()` 和 `reduce_motion()` 是响应式的，`announce_for_accessibility(message)` 让屏幕阅读器朗读一条消息，元素的 `element_ref()` 用 `set_accessibility_focus()` 把屏幕阅读器的焦点移到它上面。在 TSX 中，`nsh` 的无障碍 API 报告用户的设置，并让你与屏幕阅读器交互。

| 成员 | 说明 |
|---|---|
| `screenReaderEnabled()` | 是否有读屏在运行（响应式）：VoiceOver、TalkBack，以及 Windows 上设置了系统读屏标志的读屏（讲述人、NVDA、JAWS）。 |
| `reduceMotion()` | 用户是否要求减少动态效果（响应式）。 |
| `announce(message)` | 屏幕阅读器朗读 `message`。 |
| `setAccessibilityFocus(ref)` | 把屏幕阅读器的焦点移到某个视图。 |

这些设置是访问器：在绑定或 effect 中读取它们，用户更改设置时读取它们的地方随之更新，而且不需要清理。

```tsx tabs
import { signal, Text, View, type ViewRef } from "nsh";
import { announce, screenReaderEnabled, setAccessibilityFocus } from "nsh";

function Upload() {
  const done = signal(false);
  let result!: ViewRef;
  const finish = () => {
    done.set(true);
    announce("Upload complete");
    setAccessibilityFocus(result);
  };
  return (
    <View style={{ gap: 12 }}>
      {/* 自动轮播在屏幕阅读器下很难使用：改为显示列表。 */}
      <If when={!screenReaderEnabled()} else={<PhotoList />}>
        <PhotoCarousel />
      </If>
      <Text ref={result}>{done() ? "Uploaded 3 photos" : "Uploading…"}</Text>
    </View>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

fn upload() -> impl IntoElement {
    let done = signal(false);
    let result = element_ref();
    let finish = move || {
        done.set(true);
        announce_for_accessibility("Upload complete");
        result.set_accessibility_focus();
    };
    view()
        .gap(px(12.0))
        // 自动轮播在屏幕阅读器下很难使用：改为显示列表。
        .child(when(move || !screen_reader(), photo_carousel).otherwise(photo_list))
        .child(
            text(move || if done.get() { "Uploaded 3 photos" } else { "Uploading…" })
                .element_ref(&result),
        )
}
```

播报那些用户否则会错过的变化：后台保存完成、在焦点之外出现的错误、计时结束。给视图设置 `accessibilityLiveRegion: "polite"`，屏幕阅读器就会自动播报它的变化——Android 上的 TalkBack、macOS 上的 VoiceOver、web 上的 `aria-live`、Windows 上的实时区域（`"assertive"` 不等用户空闲，立即朗读）。

在 macOS 和 Web 上，警告（`.role(AccessibilityRole::Alert)`、`role="alert"`）会自己被读出：出现时、以及内容变化时，读它的标签，没有标签就读其中的文字，并打断屏幕阅读器正在读的内容。带这个角色显示的错误在这两个平台上不必再自己播报；在 macOS 上，同一次更新里播报的相同文字只读一次，同一次更新里拿掉又以相同文字重建的警告（移到另一个父节点下）也不会再读。在其他平台上，仍要自己播报。

## 文字大小

除非关闭它（`.allow_font_scaling(false)`、`allowFontScaling={false}`），文本和输入框都会跟随系统文字大小（iOS 的动态字体，Android 的字体大小）。与其关闭它，不如为它设计：

- 让文字可以换行：包含文字的视图不要设置固定高度。
- 对特别大的标题用 `.max_font_size_multiplier(..)` / `maxFontSizeMultiplier` 设置上限，而不是禁用缩放。
- 文字很大时切换布局：读取 `font_scale()`（Rust）或 `nsh` 中的 `fontScale()`（TSX）（例如超过 1.3 时把标签和值上下排列）。

见[设备与环境](./device-and-environment.md#文字大小)。

## 减少动态效果

当用户打开 iOS 的"减弱动态效果"或 Android 的"移除动画"时，`reduce_motion()`（Rust）和 `reduceMotion()`（TSX）为 `true`。你的动画按你编写的方式运行，所以用它，或 Tailwind 的 `motion-reduce:` 和 `motion-safe:` 变体，把大幅度的运动替换为淡入淡出或直接切换：

```tsx tabs
import { View } from "nsh";
import { reduceMotion } from "nsh";
import { LayoutAnimation } from "nsh";

const toggle = () => {
  if (!reduceMotion()) LayoutAnimation.configureNext(LayoutAnimation.Presets.spring);
  expanded.set(!expanded());
};

<View onPress={open} class="transition active:scale-95 motion-reduce:transition-none" />
<View class="motion-safe:animate-bounce" />
```

```rust tabs
use nsh_core::{element::LayoutAnimation, prelude::*};

let toggle = move || {
    if !reduce_motion() {
        animate_layout(LayoutAnimation::SPRING);
    }
    expanded.update(|e| *e = !*e);
};

view()
    .on_press(toggle)
    .when(!reduce_motion(), |v| v.active(|s| s.scale(0.95)))
```

## 触摸目标

可按压元素至少要有 44 × 44 点。控件必须看起来更小时，用点击区域扩展（`.hit_slop(..)`、`hitSlop`）扩大触摸区域，而不是放大它的尺寸；见[触摸与手势](./touch-and-gestures.md#点击区域hitslop)。

## 检查你的应用

- 打开 VoiceOver（iOS 设置中的辅助功能，或设置好后三击侧边按钮）或 TalkBack，不看屏幕使用应用：每个控件都应该说明它是什么、做什么。
- 在 iOS 模拟器上，Xcode 的 Accessibility Inspector 可以查看每个元素的标签、特征和值。
- 试试最大的文字大小和深色模式。
- 测试标识（`.test_id(..)`、`testID`）为 UI 测试提供一个稳定的标识，不会随标签的语言变化。

## 相关内容

- [`nsh` 的无障碍 API](../modules/nsh.md#accessibility)：参考。
- [`View`](../elements/view.md)：所有无障碍属性。
- [动画](./animation.md#减少动态效果) 与 [设备与环境](./device-and-environment.md)。
