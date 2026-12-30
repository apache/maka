---
title: 设备与环境
description: 读取窗口尺寸、配色方案、字体缩放、安全区域、平台、像素密度和布局方向，并在它们变化时作出响应。
order: 100
group: interaction
demo: guide-device
---

# 设备与环境

应用运行时，所处的环境会不断变化：窗口改变尺寸（旋转、分屏、Mac 窗口），用户切换到深色模式或更大的字号，键盘出现又消失。NSH 把这些都以**响应式访问器**的形式提供：像 signal 一样调用它，读取了它的东西（样式、文本、计算值）就会在它变化时更新。不需要添加或移除监听器。

在 Rust 中，访问器是 `nsh_core::prelude` 中的函数；在 TSX 中，它们来自表中列出的模块。

| Rust | TSX | 值 |
|---|---|---|
| `window()` | `windowSize()`（`nsh`） | surface 的宽和高，单位为点。 |
| `horizontal_size_class()`、`vertical_size_class()` | `horizontalSizeClass()`、`verticalSizeClass()`（`nsh`） | 窗口在每个方向上的空间是紧凑（`compact`）还是充裕（`regular`）（[尺寸类别](#尺寸类别)）。 |
| `dark()` | `colorScheme()`（`nsh`） | 深色或浅色：系统的外观，或应用自己设置的外观（`set_color_scheme`、`setColorScheme`）。 |
| `accent_color()` | `accentColor()`（`nsh`） | 用户在系统设置中选择的强调色，没有时为空（[`accentColor`](../modules/nsh.md#accentcolor)）。 |
| `font_scale()` | `fontScale()`（`nsh`） | 用户偏好的文字大小相对于默认值的比例（1 为默认），或应用自己设置的文字大小（`set_font_scale`、`setFontScale`）。 |
| `safe_area()` | `safeArea()`（`nsh`） | surface 中未被系统 UI 遮挡的 inset：上、右、下、左。 |
| `cx.insets()` | `safeAreaInsets()`（`nsh`） | 调用组件渲染位置（页面、对话框）的 inset。 |
| `keyboard_height()`、`keyboard_duration()` | `keyboardFrame()`（`nsh`） | 软键盘的高度和动画时长。 |
| `locale()` | `locale()`（`nsh`） | 用户的区域设置，BCP 47 标签（`"en-US"`、`"zh-Hans-CN"`）：`Intl` 默认按它格式化。 |
| `locale_settings()` | `localeSettings()`（`nsh`） | 用户的语言与地区设置：偏好语言、时区、12 小时制或 24 小时制、每周的第一天、度量单位和温度单位（[语言与地区设置](#语言与地区设置)）。 |
| `lifecycle()` | `lifecycle()`（`nsh`） | 应用是否正在使用：`active`、`inactive`（可见但没有焦点）或 `background`（[在后台](#在后台)）。 |
| `wake_count()` | `wakeCount()`（`nsh`） | 应用运行期间系统从睡眠中唤醒的次数（[睡眠之后](#睡眠之后)）。 |
| `network()` | `network()`（`nsh`） | 设备怎样连到网络：是否在线，Wi-Fi、蜂窝还是有线，是否昂贵或受限，以及在 iOS 上应用能否使用蜂窝数据（[网络](#网络)）。 |
| `reduce_motion()`、`screen_reader()` | `reduceMotion()`、`screenReaderEnabled()`（`nsh`） | 见[无障碍](./accessibility.md)。 |

```tsx tabs
import { mount, Text, View, safeArea } from "nsh";
import { colorScheme, fontScale, windowSize } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: safeArea().top + 16, paddingHorizontal: 16, backgroundColor: colorScheme() === "dark" ? "#0d1117" : "#ffffff" }}>
      <Text style={{ color: colorScheme() === "dark" ? "#e6edf3" : "#1f2328" }}>
        {Math.round(windowSize().width)} × {Math.round(windowSize().height)} pt, text at {fontScale().toFixed(2)}×
      </Text>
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

#[component]
pub fn App() -> impl IntoElement {
    view()
        .flex_1()
        .pt(move || safe_area().top + px(16.0))
        .px(px(16.0))
        // 一个浅色值和一个深色值：颜色在原生层跟随外观。
        .bg(AdaptiveColor::rgb(0xffffff, 0x0d1117))
        .child(
            text(move || {
                let size = window();
                format!(
                    "{} × {} pt, text at {:.2}×",
                    size.width.0.round(),
                    size.height.0.round(),
                    font_scale()
                )
            })
            .text_color(AdaptiveColor::rgb(0x1f2328, 0xe6edf3)),
        )
}
```

## 窗口尺寸与响应式布局

`window()`（TSX：`windowSize()`）是 NSH 渲染目标 surface 的尺寸：手机上是屏幕，iPad 分屏时是窗口，嵌入时是宿主视图。桌面平台上应用宿主不可见，所以这是宿主 surface 的尺寸，不是调用方窗口的尺寸；窗口内的布局应读取它自己的 `state()?.contentBounds` 和 `state()?.scaleFactor`。用它来改变布局，而不只是改变尺寸：

```tsx tabs
import { Image, View } from "nsh";
import { windowSize } from "nsh";

function Gallery() {
  const columns = () => (windowSize().width >= 700 ? 4 : windowSize().width >= 500 ? 3 : 2);
  return (
    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
      <Each of={photos}>
        {(p) => <Image src={p().url} style={{ width: (windowSize().width - 32 - (columns() - 1) * 8) / columns(), aspectRatio: 1 }} />}
      </Each>
    </View>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

fn gallery() -> impl IntoElement {
    let columns = || {
        let width = window().width.0;
        if width >= 700.0 { 4.0 } else if width >= 500.0 { 3.0 } else { 2.0 }
    };
    let side = move || px((window().width.0 - 32.0 - (columns() - 1.0) * 8.0) / columns());
    view().flex_row().flex_wrap().gap_2().child(each(
        photos,
        |p| p.id,
        move |p, _| image(move || p.with(|p| p.url.clone())).w(side).aspect_ratio(1.0),
    ))
}
```

很多时候 flexbox、百分比和 `aspect_ratio`（`aspectRatio`）就能完成任务，根本不需要读取尺寸；见[布局](./layout.md)。Rust 中 `style_when(|| window().width.0 >= 640.0, |s| s.flex_row())` 随宽度切换样式；TSX 中使用 Tailwind 时，断点变体（`sm:`、`md:`、`lg:`、`xl:`、`2xl:`、`max-*:`、`min-[…]:`）和 `portrait:` / `landscape:` 同样跟随窗口：`class="grid grid-cols-2 md:grid-cols-4"`。

### 尺寸类别

`horizontalSizeClass()` 和 `verticalSizeClass()`（Rust：`horizontal_size_class()`、`vertical_size_class()`）告诉布局：窗口在某个方向上是 `"compact"` 还是 `"regular"`，不必自己选一个宽度。在 iOS 上它们跟随 UIKit 的 size class，所以 iPad 的窗口在分屏或台前调度中缩放时，类别会在 UIKit 决定的位置变化。其他平台由 `windowSize()` 得出：宽度或高度小于 600 点为 `compact`，600 点及以上为 `regular`。读取方只在类别改变时更新，而不是每次缩放都更新。

想沿用系统自己的紧凑／宽松判断时用尺寸类别，[`SplitView`](../elements/split-view.md) 就是这样做的。布局有自己的断点时（如上面画廊示例中的 700），则直接拿 `windowSize()` 与它比较。签名见 [`horizontalSizeClass`](../modules/nsh.md#horizontalsizeclass--verticalsizeclass)。

## 深色模式

外观跟随系统，除非应用设置了自己的外观。在 Rust 中，支持深色模式最简单的方法是带有浅色值和深色值的颜色 `AdaptiveColor::rgb(light, dark)`：外观变化时它在原生层切换，无需运行任何代码。在 TSX 中则是 Tailwind 的 `dark:` 变体，它在 `colorScheme()` 为 `"dark"` 时生效：

```tsx tabs
<View class="flex-1 bg-white dark:bg-zinc-900 p-4">
  <Text class="text-zinc-900 dark:text-zinc-100">Follows the system appearance</Text>
</View>
```

```rust tabs
view()
    .flex_1()
    .p_4()
    .bg(AdaptiveColor::rgb(0xffffff, 0x18181b))
    .child(
        text("Follows the system appearance")
            .text_color(AdaptiveColor::rgb(0x18181b, 0xf4f4f5)),
    )
```

其他情况下，在闭包或计算值中读取 `dark()`（TSX：`colorScheme()`）；在 TSX 中颜色较多时，先统一派生出一套调色板：

```tsx tabs
import { computed, Text, View } from "nsh";
import { colorScheme } from "nsh";

const palette = computed(() =>
  colorScheme() === "dark"
    ? { background: "#0d1117", surface: "#161b22", text: "#e6edf3", muted: "#8b949e" }
    : { background: "#f6f8fa", surface: "#ffffff", text: "#1f2328", muted: "#57606a" },
);

<View style={{ flex: 1, backgroundColor: palette().background }}>
  <Text style={{ color: palette().text }}>Hello</Text>
</View>
```

```rust tabs
use nsh_core::prelude::*;

// `dark()` 是响应式的：外观变化时闭包重新运行。
view()
    .flex_1()
    .bg(move || if dark() { rgb(0x0d1117) } else { rgb(0xf6f8fa) })
    .child(text("Hello"))
```

Rust 组件也从主题中取色，主题为每种颜色提供浅色和深色两个值（`nsh.json` 的 `"theme"`，见[用 Rust 开发](./rust.md)），所以它们也会随系统切换。要让状态栏与背景相配，为页面和对话框设置 [`statusBar`](../modules/nsh-base.md#status-bar)，或在 `nsh.json` 中为应用设置。

### 应用自己的外观

始终使用深色（或始终使用浅色）的应用在 `nsh.json` 中声明，`dark()` 和 `colorScheme()`、自适应颜色、`dark:` 类、主题、状态栏的默认样式和提示框从第一帧起就跟随它（打包后的应用启动时也是这个外观）：

```json
{ "appearance": "dark" }
```

`set_color_scheme(Appearance::Dark)`（TSX：`nsh` 中的 `setColorScheme`）在运行时修改它，用于应用内的外观设置；`Appearance::System`（`"system"`）恢复跟随系统：

```tsx tabs
import { Text, View } from "nsh";
import { colorScheme, setColorScheme } from "nsh";

<View onPress={() => setColorScheme(colorScheme() === "dark" ? "light" : "dark")} role="button" class="rounded-lg px-4 py-2 bg-neutral-200 dark:bg-neutral-800">
  <Text class="text-neutral-900 dark:text-neutral-50">{colorScheme() === "dark" ? "Light" : "Dark"}</Text>
</View>
```

```rust tabs
use nsh_core::prelude::*;

view()
    .on_press(move || {
        set_color_scheme(if dark() { Appearance::Light } else { Appearance::Dark })
    })
    .role(AccessibilityRole::Button)
    .rounded_lg()
    .px_4()
    .py_2()
    .bg(AdaptiveColor::rgb(0xe5e5e5, 0x262626))
    .child(
        text(|| if dark() { "Light" } else { "Dark" })
            .text_color(AdaptiveColor::rgb(0x171717, 0xfafafa)),
    )
```

> [!TIP]
> 开发时两种外观都要测试：`xcrun simctl ui booted appearance dark` 可以切换 iOS 模拟器，Android 的快捷设置里有深色主题开关。变化会立即传到应用中，无需重新加载。

## 文字大小

`font_scale()`（TSX：`fontScale()`）是用户的文字大小设置（iOS 的动态字体，Android 的字体大小）相对于默认值的比例。文本和输入框会自动跟随：当用户要求更大的文字时，`fontSize: 16` 会渲染得更大。可以针对单个元素关闭或设置上限：

| Rust（`text` 和 `input`） | TSX（`<Text>` 和 `<Input>`） | 默认值 | 说明 |
|---|---|---|---|
| `.allow_font_scaling(..)` | `allowFontScaling` | `true` | 跟随系统文字大小。 |
| `.max_font_size_multiplier(..)` | `maxFontSizeMultiplier` | `0`（无上限） | 应用于该文本的最大缩放。 |

```tsx tabs
<Text style={{ fontSize: 34, fontWeight: "700" }} maxFontSizeMultiplier={1.4}>Today</Text>
```

```rust tabs
text("Today")
    .text_size(px(34.0))
    .font_weight(FontWeight::BOLD)
    .max_font_size_multiplier(1.4)
```

对于不会自动跟随文字的布局，读取 `font_scale()` 来调整，例如文字变大时把横排改为竖排：Rust 中 `.style_when(|| font_scale() > 1.3, |s| s.flex_col())`，TSX 中 `flexDirection: fontScale() > 1.3 ? "column" : "row"`。

文字大小缩放的是文字：所有允许字体缩放的 `<Text>` 和 `<Input>`，以及平台的提示框和 toast。长度保持原样：间距、宽高、圆角、边框和图片，无论写成点数还是类名（`p-4`、`rounded-lg`、`w-[2rem]`）。按内容决定大小的盒子会随文字一起变大。要放大整个界面，嵌入它的应用可以设置[界面缩放](#界面缩放)。

`set_font_scale(Some(1.3))`（TSX：`nsh` 中的 `setFontScale(1.3)`）让应用的文字使用自己的大小，用于应用内的文字大小设置。桌面应用就靠它提供这项设置：在 macOS 上，不设置它时 `fontScale()` 始终为 1。设置后 `font_scale()` 立即读到新值，所有允许字体缩放的文字重新排版，和用户修改系统设置时一样。系统设置变化时它保持不变，也优先于[宿主应用](#在嵌入它的应用中)设置的文字大小；`None`（`"system"`）恢复跟随它们。在 TSX 中，传入的值不是大于 0 的有限数时会抛出 `TypeError`。这个设置只在应用运行期间有效：要记住用户的选择，就把它存起来，启动时再设置一次。

```tsx tabs
import { signal, Text, View } from "nsh";
import { setFontScale } from "nsh";

const large = signal(false);

<View onPress={() => { large.set(!large()); setFontScale(large() ? 1.3 : "system"); }} role="button" class="rounded-lg px-4 py-2 bg-neutral-200 dark:bg-neutral-800">
  <Text class="text-neutral-900 dark:text-neutral-50">{large() ? "Default text size" : "Larger text"}</Text>
</View>
```

```rust tabs
use nsh_core::prelude::*;

let large = signal(false);

view()
    .on_press(move || {
        large.set(!large.get());
        set_font_scale(large.get().then_some(1.3));
    })
    .role(AccessibilityRole::Button)
    .rounded_lg()
    .px_4()
    .py_2()
    .bg(AdaptiveColor::rgb(0xe5e5e5, 0x262626))
    .child(
        text(move || if large.get() { "Default text size" } else { "Larger text" })
            .text_color(AdaptiveColor::rgb(0x171717, 0xfafafa)),
    )
```

## 语言和地区

`locale()` 是用户的区域设置，形式为 BCP 47 标签（Rust 中为 `locale().as_str()`）。在 TSX 中，`Intl` 默认按它格式化数字和日期，所以 `new Intl.NumberFormat().format(1234.5)` 在 `en-US` 下得到 `1,234.5`，在 `de-DE` 下得到 `1.234,5`。读取它的地方会在它变化时更新。

应用自己在各语言下的文字来自它的翻译：`t("hello")`（`nsh/i18n`；Rust 中为 `t!("hello")`）以用户的语言显示一个 key，`setLocale` 让应用显示另一种语言。见 [I18n](./i18n.md)。

```tsx tabs
import { Text } from "nsh";
import { t } from "nsh/i18n";

<Text>{t("welcome")}</Text>
```

```rust tabs
use nsh_core::prelude::*;

text(move || t!("welcome"))
```

## 语言与地区设置

`locale_settings()`（TSX：`localeSettings()`）给出用户为语言和地区所做的其他设置：偏好语言、设备的时区，以及用户如何读时间、星期和度量。系统把这些放在一起保存（iPhone 和 Mac 上的“语言与地区”、Android 的语言和地区偏好、Windows 的“时间和语言”），并常常一次改动好几项，所以它们作为一个值给出，其中任何一项变化时，读取它的地方都会更新。它的名称和取值都是 `Intl` 的，可以直接传入 `Intl` 的选项。

只想跟随其中一项时，通过 `computed` 读取它：读取它的地方只在这一项变化时更新，用户去了另一个时区或添加了一种语言时不会更新。

```tsx tabs
import { Text } from "nsh";
import { computed, localeSettings } from "nsh";

// 只在用户切换 12 小时制和 24 小时制时更新。
const twelveHour = computed(() => ["h11", "h12"].includes(localeSettings().hourCycle));

<Text>{twelveHour() ? "3:00 PM" : "15:00"}</Text>
```

```rust tabs
use nsh_core::prelude::*;

// 只在用户切换 12 小时制和 24 小时制时更新。
let twelve_hour = computed(|| locale_settings().hour_cycle.twelve_hour());
text(move || if twelve_hour.get() { "3:00 PM" } else { "15:00" })
```

测试中，`open` 的 `localeSettings` 设置其中列出的项，其余的是区域设置的（区域设置本身作为偏好语言、所在地区的偏好、UTC）；`app.setLocaleSettings({ hourCycle: "h23" })` 修改其中列出的项，其余的保持不变（[测试](./testing-and-trace.md#操作步骤)）。

### 偏好语言

`languages` 是用户的偏好语言列表，按偏好从高到低排列，BCP 47 标签：系统的列表（手机设置中的语言列表、桌面的界面语言、Web 上浏览器的语言）。应用的文字以其中第一个有翻译的语言显示，并沿列表回退：偏好瑞士德语、然后德语、然后英语的用户，在一个有德语和英语的应用中看到德语文字。`t`（`nsh/i18n`）就是这样选择的（[I18n](./i18n.md)）。`locale()` 是另一回事，它是数字和日期遵循的区域格式，可以是另一种（英文文字、德国日期）。列表从不为空，用户修改它时，读取它的地方会随之更新。

显示在原生应用中、且该应用设置了自己语言的应用，会把那个语言排在最前。

### 地区偏好

除了语言，系统还保存几项用户如何读时间、星期和度量的设置（iPhone 和 Mac 上的“语言与地区”、Android 的地区偏好、Windows 的“区域”）：

- `hour_cycle`（TSX：`hourCycle`）：12 小时制或 24 小时制，用 `Intl` 对小时周期的命名：`h12`（`12:30 PM`）、`h23`（`00:30`），以及较少见的 `h11`（`0:30 PM`）和 `h24`（`24:30`）。
- `short_date_pattern`（TSX：`shortDatePattern`）：短日期格式，ICU / CLDR 日期模式（`M/d/yy`、`dd.MM.y`、`y-MM-dd`）。Linux 和 Web 不提供这项设置，那里是所在地区的（常见语言用 CLDR 的，否则是 `y-MM-dd`）。
- `first_day_of_week`（TSX：`firstDayOfWeek`）：每周从哪一天开始，即日历的第一列；TSX 按 ISO 8601 编号，1 是星期一，7 是星期日。
- `measurement_system`（TSX：`measurementSystem`）：`metric`（公制）、`us`（英尺、英里、磅、加仑）或 `uk`（公制，但距离用英里、容量用品脱）。
- `temperature_unit`（TSX：`temperatureUnit`）：`celsius` 或 `fahrenheit`。

用户做了设置时，各项是系统的设置，否则是所在地区自己的（按 Unicode CLDR 的数据：美国是 12 小时制、每周从星期日开始，德国是 24 小时制、每周从星期一开始）。

```tsx tabs
import { localeSettings } from "nsh";

const time = (date: Date) =>
  date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit", hourCycle: localeSettings().hourCycle });

const temperature = (celsius: number) =>
  localeSettings().temperatureUnit === "fahrenheit"
    ? `${Math.round((celsius * 9) / 5 + 32)} °F`
    : `${Math.round(celsius)} °C`;

// 从用户的第一天开始的日历列：1 是星期一，7 是星期日。
const weekColumns = () =>
  Array.from({ length: 7 }, (_, i) => ((localeSettings().firstDayOfWeek - 1 + i) % 7) + 1);
```

```rust tabs
use nsh_core::{platform::TemperatureUnit, prelude::*};

/// 一个摄氏温度，用用户的单位书写。
fn temperature(celsius: f32) -> String {
    match locale_settings().temperature_unit {
        TemperatureUnit::Celsius => format!("{celsius:.0} °C"),
        TemperatureUnit::Fahrenheit => format!("{:.0} °F", celsius * 9.0 / 5.0 + 32.0),
    }
}

/// 从用户的第一天开始的日历列：1 是星期一，7 是星期日。
fn week_columns() -> [u8; 7] {
    let first = locale_settings().first_day_of_week.number();
    std::array::from_fn(|i| (first - 1 + i as u8) % 7 + 1)
}
```

`Intl` 按区域设置自己的小时周期书写时间：像上面那样把 `hourCycle` 作为它的 `hourCycle` 选项传入，就能按用户的习惯书写。在 Web 上，浏览器不提供这些用户设置：小时周期和每周的第一天是浏览器按其语言给出的，单位是其地区的。

基础组件显示应用传给它们的值，用它们自己的形式。`Calendar` 和 `DatePicker` 的 `firstDayOfWeek` 从 `0`（星期日）到 `6`（星期六）给星期编号：用户的第一天是 `localeSettings().firstDayOfWeek % 7`（Rust：`locale_settings().first_day_of_week.number() % 7`）。`TimeField` 和 `DatePicker` 的 `hourCycle` 是 `"h12"` 或 `"h23"`：`localeSettings().hourCycle` 为 `"h11"` 或 `"h12"` 时用户的是 `"h12"`，否则是 `"h23"`（Rust：`locale_settings().hour_cycle.twelve_hour()` 时为 `HourCycle::H12`）。

### 时区

`time_zone`（TSX：`timeZone`）是设备的时区，即系统给它的名称：`Europe/Berlin`、`America/New_York` 这样的 IANA 名称、`UTC`，或系统使用偏移量时区时的名称（Android 上的 `GMT+01:00`）。用户修改设置或设备到了另一个时区时它会变化，读取它的地方随之更新：标出时区的时钟、按用户时区显示的时间列表、和创建时所在时区一起保存的日期。

```tsx tabs
import { Text } from "nsh";
import { localeSettings } from "nsh";

<Text>{`Times in ${localeSettings().timeZone}`}</Text>
```

```rust tabs
use nsh_core::prelude::*;

text(move || format!("Times in {}", locale_settings().time_zone))
```

`Date` 的本地时间一如既往地跟随系统时区：`time_zone` 给出它的名称。`Intl` 也按这个时区格式化本地时间，给出的名称与它相同：`Intl.DateTimeFormat().resolvedOptions().timeZone` 就是 `localeSettings().timeZone`，`{ timeZone: localeSettings().timeZone }` 按本地时间格式化。测试中，`localeSettings()` 给出的是 `open` 或 `app.setLocaleSettings` 设置的时区（否则是 `UTC`）；`Date` 和 `Intl` 的本地时间仍是这台机器的，`Intl` 给出的也是这台机器的时区。

## 在嵌入它的应用中

嵌入在原生应用中的 NSH 应用，会跟随宿主应用自己设置的语言和文字大小：嵌入 API 设置的语言和文字大小（Rust 中 [GPUI](./gpui.md)、[macOS](./macos.md)、[Linux](./linux.md) 和 [Windows](./windows.md) 的 `AppView::set_locale` 和 `set_font_scale`，[iOS](./ios.md) 上 Swift 的 `locale` 和 `fontScale`，[Android](./android.md) 上 Java 的 `setLocale` 和 `setFontScale`）代替系统的语言和文字大小。`locale()`、`localeSettings()` 的偏好语言（宿主应用的语言排在最前）、`Intl`、`fontScale()` 和文字会立即跟随，就像跟随系统设置的变化一样；宿主清除设置后恢复为系统的值。原生应用允许用户选择自己的语言或文字大小时使用它们。应用自己设置的语言和文字大小（`setLocale`、`setFontScale`）优先于宿主应用的设置。

### 界面缩放

提供界面缩放的桌面应用（如代码编辑器和浏览器）可以把整个 NSH 应用放大或缩小：Rust 中 GPUI、macOS、Linux 和 Windows 的 `AppView::set_ui_scale(1.25)`，iOS 上 Swift 的 `uiScale`，Android 上 Java 的 `setUiScale`，[网页](./web.md)上的 `uiScale` 选项和 `player.setUiScale`。文字、间距、尺寸、圆角、边框、阴影、图片和图标一起放大，并对齐到整设备像素，细线仍保持一个像素宽。倍数范围是 0.5 到 3（默认 1）；超出范围的值取边界值，不是大于 0 的数时按 1 处理。

应用不用为此做任何事：它仍按自己的点布局，窗口相应缩小为原来的几分之一。`windowSize()` 和尺寸类别读到的是这个窗口，所以宽窗口放大后可能切换到较窄的断点，和浏览器缩放网页时一样；`pixelRatio()` 是屏幕每点的像素数乘以倍数；事件中的位置、布局和滚动位置都是应用自己的点。倍数变化时应用就地重新布局：视图保留状态和焦点，滚动视图开头显示的内容不变。系统绘制的部分保持系统的大小：菜单、提示框、选择器、标题栏和文本光标；网页视图的框随应用放大，网页内容保留自己的缩放。

界面缩放和文字大小是两种惯例。文字大小是手机的系统设置：放大文字和随文字定尺寸的框，其他长度不变。界面缩放是桌面应用的设置：放大整个界面。两者相乘：文字大小 1.2、界面缩放 1.25 时，文字按 1.5 倍绘制。`fontScale()` 只读文字大小。

## 在后台

`lifecycle()`（TSX 中同名）表示用户是否正在使用应用。应用在前台时为 `active`；仍可见但焦点在另一个应用或窗口上（或系统在它上面显示了内容：应用切换器、来电，在 Android 上是通知栏或系统对话框）时为 `inactive`；不可见时为 `background`：手机上在后台、桌面上已最小化、Web 上是隐藏的标签页。与所有访问器一样，它会更新读取它的地方，因此 effect 可以在后台暂停实时数据、轮询或视频，并在用户回来时恢复：

```tsx tabs
effect(() => {
  if (lifecycle() === "background") feed.pause();
  else feed.resume();
});
```

```rust tabs
effect(move || {
    if lifecycle() == Lifecycle::Background {
        feed.pause();
    } else {
        feed.resume();
    }
});
```

用 `background` 暂停工作，并在用户做出更改时就保存它：系统可能在应用进入后台几秒后就将其挂起，早于读取这一变化的副作用运行。显示在原生应用中的应用跟随该应用的状态；应用有多个窗口时（iPad、桌面），视图跟随它所在的窗口。在 macOS 和 Windows 上，屏幕锁定或关闭时、窗口在另一个桌面（Space、虚拟桌面）上时，独立应用以及嵌入 AppKit 和 Win32 应用中的视图也处于 `background`。在 Windows 上，用户注销、Windows 关机或重启、安装程序关闭应用时，应用会进入 `background`，它的处理函数在会话结束前运行；随后应用退出（[`Application.on("quit")`](../modules/nsh-desktop.md#退出)）。Linux 上的独立应用在用户注销、系统关机或重启时，以及收到 `SIGTERM` 时（systemd 结束会话或停止服务时会发送它）也是如此。在测试中，`nsh/test` 的 `app.setLifecycle("background")` 会把应用移到后台（[测试](./testing-and-trace.md#操作步骤)）。

## 睡眠之后

`wake_count()`（TSX 中为 `wakeCount()`）统计应用运行期间系统从睡眠中唤醒的次数：启动时为 0，每次唤醒后加一。笔记本合上再打开、应用一直在前台时，应用始终是 `active`，但它持有的网络连接和设置的定时器并没有挺过这次睡眠。读取这个计数的 effect 会在每次唤醒后重新运行，应用就在这里检查连接或重新建立连接：

```tsx tabs
effect(() => {
  if (wakeCount() > 0) feed.reconnect();
});
```

```rust tabs
effect(move || {
    if wake_count() > 0 {
        feed.reconnect();
    }
});
```

独立应用以及嵌入 AppKit、Win32 和 GTK 应用中的视图在 macOS、Windows 和 Linux 上统计唤醒（Linux 通过 systemd 的 `logind`）。在 iOS 和 Android 上，设备睡眠会把应用移到后台，由 `lifecycle()` 报告。在测试中，`nsh/test` 的 `app.wake()` 会唤醒系统（[测试](./testing-and-trace.md#操作步骤)）。

## 网络

`network()`（TSX 中同名）说明设备现在怎样连到网络：`online`（只有系统确知没有路由时才为 false）、路由所走链路的 `kind`（`"wifi"`、`"cellular"`、`"wired"`、`"other"`，离线为 `"none"`，平台不报告时为 `"unknown"`，按在线处理）、这条链路是否 `expensive`（蜂窝数据、手机热点、按流量计费的网络）或 `constrained`（低数据模式、流量节省程序），以及在 iOS 上用户是否允许应用使用蜂窝数据（`cellularData`：`"unknown"`、`"restricted"` 或 `"notRestricted"`）。读取它的 effect 会在路由变化时重新运行，所以离线时失败的请求可以等网络回来后立刻重试，而不是按定时器重试：

```tsx tabs
effect(() => {
  if (network().online && sync.failedOffline()) sync.retry();
});
```

```rust tabs
effect(move || {
    if network().online() && sync.failed_offline() {
        sync.retry();
    }
});
```

在中国大陆销售的 iPhone 上，应用第一次联网时系统会询问用户是否允许它使用无线数据，用户回答之前应用的请求都会失败。在此之前 `cellularData` 为 `"unknown"`：在 `"unknown"` 时失败的请求等它变化后再重试；在 `"restricted"`（用户选了「关闭」，或蜂窝网络下只允许 WLAN）时失败的请求应告诉用户，`nsh/mobile` 的 `AppSettings.open()` 会打开应用在「设置」里的页面，用户在那里修改。

iOS 和 macOS 跟随系统的路径监视器（Network.framework），iOS 另外跟随 CoreTelephony 的蜂窝数据状态。Android 跟随默认网络（`ConnectivityManager`，需要 `ACCESS_NETWORK_STATE` 权限，`nsh package` 和 Android SDK 的 AAR 都会声明；没有这个权限时 kind 保持 `"unknown"`）。Windows 跟随当前活动的互联网连接配置文件（`Windows.Networking.Connectivity.NetworkInformation`）。Web 读取 `navigator.onLine`，以及浏览器提供时的 `navigator.connection`（桌面浏览器不报告链路：在线时为 `"unknown"`）。Linux、GPUI 和终端报告 `"unknown"`。有路由不代表一定能连上：`online` 的链路上服务器仍可能不可达，应用仍要处理失败的请求。在测试中，`nsh/test` 的 `app.setNetworkState({ kind: "none" })` 让设备离线（[测试](./testing-and-trace.md#操作步骤)）。

## 安全区域

刘海、Home 指示条、状态栏、Android 导航栏、Mac Catalyst 的标题栏以及窗口化 iPad 应用的窗口控件会遮挡 surface 的一部分。NSH 应用在所有平台上都是全屏绘制，被遮挡的部分以 inset 的形式提供。在 iPadOS 26 及更高版本上，窗口化应用的前缘 inset 与其顶部前缘角落的窗口控件一样宽，覆盖整条前缘；全屏和 iPhone 上就是普通的安全区。

- `safe_area()`（TSX：`safeArea()`）给出整个 surface 的 inset。
- 组件的 `cx.insets()`（TSX：`safeAreaInsets()`）给出**组件渲染位置**的 inset：在导航[页面](./navigation.md#标题栏下的安全区域)中从标题栏下方算起，在[对话框](../elements/dialog.md)中是对话框自己的。可能出现在多个地方的组件应该优先用它。
- CSS 的 `env(safe-area-inset-top)`、`-right`、`-bottom`、`-left` 在 `padding*` 和 `margin*` 中按组件渲染处的 inset 为任意视图加内边距或外边距（`calc(env(safe-area-inset-bottom) + 8px)` 再加一段长度；Tailwind `pt-[env(safe-area-inset-top)]`；Rust `.p_safe_area()`、`.pt_safe_area()`、`.pb_safe_area_plus(px(8.0))` 等）。inset 变化时内边距原生更新（[安全区域](../elements/safe-area.md)）。

```tsx tabs
import { View, safeAreaInsets } from "nsh";

function Screen() {
  return (
    <View class="flex-1 bg-white pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)] pl-[env(safe-area-inset-left)]">
      <Content />
      <BottomBar />
    </View>
  );
}

function BottomBar() {
  const insets = safeAreaInsets();
  return <View style={{ paddingBottom: insets().bottom + 8, paddingTop: 8, flexDirection: "row" }}>…</View>;
}
```

```rust tabs
use nsh_core::prelude::*;

fn screen() -> impl IntoElement {
    view()
        .pt_safe_area()
        .px_safe_area()
        .flex_1()
        .bg(white())
        .child(content())
        .child(bottom_bar())
}

// 一个组件，为了它的 `Scope`：组件渲染位置的 inset。
#[component]
fn BottomBar(cx: Scope<NoEvent>) -> impl IntoElement {
    // `cx.insets()`：组件渲染位置的 inset。
    view()
        .flex_row()
        .pt(px(8.0))
        .pb(move || cx.insets().bottom + px(8.0))
}
```

在 Android 上，嵌入在工具栏下方的视图只会得到与它重叠的那部分系统栏，与 UIKit 的安全区域一致：如果它没有延伸到状态栏，顶部 inset 就为 0。

## 保留区域

在安全区域之内，设备还可能保留界面的一部分。iPhone Duo 半开时，内屏的折痕把界面分成两半；摄像头也会透过屏幕露出来。`reserved_regions()`（TSX：`reservedRegions()`）按界面的点（与布局相同的坐标）列出这些区域，设备折叠、展开时随之更新：

- `"division"`：屏幕在这里分开（折痕）。让内容避开它：把居中的栏移到一侧，或在中间留出空隙。
- `"occlusion"`：这里被遮住（摄像头）。让重要内容避开它。

每个区域的 `bounds` 已经包含可交互内容需要留出的边距。系统自己的控件（alert、菜单、sheet、分栏视图）会自己避开；这个列表是给应用自己的布局用的。只做小调整，不要整体换布局，这样折叠时界面不会跳动。平台不报告时列表为空：iOS 27.1 之前、其他设备，以及其他平台。Android 的折叠屏（Jetpack WindowManager 的 display feature）可能是下一个来源。

```tsx tabs
import { View, reservedRegions } from "nsh";

function Chat() {
  // 折痕在中间：聊天栏移到右半边。
  const fold = () => reservedRegions().find((r) => r.kind === "division");
  return (
    <View style={{ flex: 1, paddingLeft: fold() ? fold()!.bounds.origin.x + fold()!.bounds.size.width : 0 }}>
      <Messages />
    </View>
  );
}
```

```rust tabs
use nsh_core::{platform::ReservedRegionKind, prelude::*};

fn chat() -> impl IntoElement {
    view().flex_1().child(messages()).pl(move || {
        let fold = reserved_regions()
            .iter()
            .find(|r| r.kind == ReservedRegionKind::Division);
        Length::from(fold.map_or(px(0.0), |r| r.bounds.right()))
    })
}
```

在测试中，`nsh/test` 的 `open(entry, { reservedRegions })` 可以在无头运行时给应用一条折痕，用来检查布局（[测试](./testing-and-trace.md)）。在 iPhone Duo 模拟器上，用 Xcode 的 Device Hub 折叠设备。

## 平台

Rust 中的 `os()`、`os_version()`、`idiom()`、`is_desktop()` 和 `is_catalyst()`，以及 TSX 中 `nsh` 的常量 `platform`，描述应用运行的平台。它们在应用运行期间保持不变。

| Rust | TSX | 说明 |
|---|---|---|
| `os()` | `platform.os` | `Os::Ios`、`Os::Android`、`Os::MacOs`、`Os::Windows`、`Os::Linux` 或 `Os::Web`（`os().name()` 即 TSX 的字符串）。Mac Catalyst 为 iOS。 |
| `os_version()` | `platform.version` | 主版本号和次版本号；Android 上为 API 级别和 0。 |
| `idiom()` | `platform.idiom` | `Idiom::Phone`、`Pad`、`Mac`、`Tv`、`Desktop` 或 `Terminal`；在终端中为 `Terminal`，否则 `is_desktop()` 成立时恰好是 `Desktop`。 |
| `is_desktop()` | `platform.desktop` | macOS、Windows 或 Linux、桌面浏览器或终端（[桌面与移动端](./platform-specific.md#桌面与移动端)）。 |
| `is_catalyst()` | `platform.catalyst` | Mac Catalyst，无论哪种界面风格。 |

TSX 的 `platform` 完整成员：

| 成员 | 说明 |
|---|---|
| `platform.os` | `"ios"`、`"android"`、`"macos"`、`"windows"`、`"linux"` 或 `"web"`。Mac Catalyst 报告 `"ios"`。 |
| `platform.version` | 字符串：iOS 和桌面平台为系统版本（`"17.5"`）；Android 为 API 级别（`"35"`）；Web 为 `"0.0"`。 |
| `platform.idiom` | `"phone"`、`"pad"`、`"mac"`、`"tv"`、`"desktop"` 或 `"terminal"`。在终端中为 `"terminal"`，否则 `platform.desktop` 为 `true` 时恰好是 `"desktop"`。`"mac"` 是 Mac Catalyst 下 UIKit 的 Mac 界面风格，属于移动端界面风格。 |
| `platform.desktop` | 适用桌面行为：macOS、Windows、Linux、桌面浏览器和终端。`desktop={{…}}` 属性和 `platform.select({ desktop })` 以它为准。 |
| `platform.catalyst` | 应用运行在 Mac Catalyst 下（`os` 为 `"ios"`），无论是 Mac 还是 iPad 界面风格。 |
| `platform.select(spec)` | 当前平台对应的值；见[平台特定代码](./platform-specific.md#platformselect)。 |

```tsx tabs
import { platform } from "nsh";

const hapticsSupported = platform.os === "ios" || (platform.os === "android" && Number(platform.version) >= 30);
```

```rust tabs
use nsh_core::{element::Os, prelude::*};

let haptics_supported = os() == Os::Ios || (os() == Os::Android && os_version().0 >= 30);
```

`nsh test` 以 iOS 身份无界面运行。

在 [Linux](./linux.md) 上，`platform.os` 为 `"linux"`，界面风格为 `"desktop"`，`platform.version` 为内核的主、次版本号（`"6.12"`）：
各发行版给版本编号的方式无法相互比较。在那里，安全区域和键盘高度为 0，`colorScheme()` 实时跟随桌面的设置（XDG 设置门户），
`fontScale()` 跟随桌面的文字缩放，`pixelRatio()` 跟随显示器的缩放比例（包括小数缩放）。

在 [macOS](./macos.md)（AppKit 后端）上，`platform.os` 为 `"macos"`，界面风格为 `"desktop"`，
`platform.version` 为 macOS 的版本号。安全区域和键盘高度为 0，`colorScheme()` 实时跟随系统外观，`fontScale()` 为 1
（除非应用设置了自己的文字大小，见[文字大小](#文字大小)），`pixelRatio()` 为显示器的缩放比例（backing scale）。

在 [Windows](./windows.md) 上，`platform.os` 为 `"windows"`，界面风格为 `"desktop"`，`platform.version` 为 `"10.0"`，Windows 11
上也是如此（Windows 沿用了这个版本号）。安全区域和键盘高度为 0，`colorScheme()` 实时跟随“设置 > 个性化 > 颜色”，`fontScale()`
跟随“文本大小”设置（1 到 2.25），`reduceMotion()` 跟随“动画效果”设置，`pixelRatio()` 为显示器的缩放比例，`Intl`
按用户的区域格式进行格式化。

在浏览器中（[Web 运行时](./web.md)），`platform.os` 为 `"web"`，`platform.version` 为 `"0.0"`。有鼠标且窗口宽度至少 600 点时界面风格为
`"desktop"`，平板上为 `"pad"`，手机上为 `"phone"`，在应用启动时确定。区域设置、`localeSettings()`（浏览器的首选语言、浏览器按其语言给出的地区偏好和它的时区）、`lifecycle()`（标签页隐藏时为
`"background"`，失去焦点时为 `"inactive"`）、`reduceMotion()`、`fontScale()`（浏览器的文字大小）、`pixelRatio()`、
安全区域和键盘高度都来自浏览器，并实时跟随。

在终端中（[终端后端](./tui.md)），`platform.idiom` 为 `"terminal"`，`platform.desktop` 为 `true`，`platform.os` 是本机自己的系统。
`colorScheme()` 跟随终端的背景色，`reduceMotion()` 为 `true`，键盘高度为 0。终端至少有两行时，挂载 `ToastStack`
会在根视图底部留出一行安全区，其他 inset 均为 0。

## 应用数据目录

TSX 中的 `process.dataDir` 是应用的数据目录，NSH 默认在这里保存 `storage.json`。macOS 的默认路径是
`~/Library/Application Support/<id>`，Windows 是 `%APPDATA%\<id>`，Linux 是 `$XDG_DATA_HOME/<id>`
（`~/.local/share/<id>`）。嵌入式应用使用宿主提供的目录。桌面应用可以在 `nsh.json` 中设置 `dataDir`，
同时更改 `process.dataDir` 和 `${dataDir}`。Rust 组件中的 `nsh_core::prelude::data_dir()` 从响应式运行时读取同一个目录。
见[项目结构](./project-structure.md)。

Rust 中的 `nsh_core::data_dir()` 返回同一个应用数据目录，可用于存放 SQLite 数据库等持久文件。
Android 上默认使用 `filesDir/nsh/<app id>`。
见[文件和文件夹](./rust.md#文件和文件夹)。

没有可用路径时（例如在 Web 上），两个 Rust 函数均返回 `None`，`process.dataDir` 为 `null`。写入前请先创建目录。

打包的桌面应用把日志写到其中的 `logs/app.log`：Rust 中是 `log_file()`，TSX 中是 `process.logFile`
（[桌面上的日志文件和级别](./dev-server-and-debugging.md#log-files-and-levels-on-the-desktop)）。

```rust
if let Some(dir) = nsh_core::data_dir() {
    std::fs::create_dir_all(&dir)?;
    let db = dir.join("app.sqlite");
}
```

## 应用的版本

Rust 中的 `app_info()`、TSX 中 `nsh` 的 `appInfo()`（[`appInfo`](../modules/nsh.md#appinfo)）是应用构建时的信息：id、名称、
版本号、构建号，以及是否为开发构建。打包产物报告 `nsh package` 给包的名称和版本（包括 `--id`、`--name`、`--version`、
`--build`），没有给出时版本为 `1.0.0`、构建号为 `1`。在 TSX 中，签名包报告包头中的值，也就是设备校验过的版本，即使它的
bundle 构建时用的是别的值；其他构建报告 `nsh.json` 中的值，没有的项为 `None`。`nsh run`、`nsh dev`
和 `nsh test` 构建的 Rust 应用是开发构建；`nsh package` 构建的不是。TSX 应用中 `app_info()` 为
`None`，由 JS 的 `appInfo()` 报告。

```rust
use nsh_core::prelude::*;

if let Some(info) = app_info() {
    let about = format!("{} ({})", info.version.unwrap_or_default(), info.build.unwrap_or(0));
}
```

## 像素密度

Rust 中的 `pixel_ratio()` 和 `round_to_nearest_pixel(points)`，以及 TSX 中 `nsh` 的 `pixelRatio()`，在点与设备像素之间换算。

| Rust | TSX | 说明 |
|---|---|---|
| `pixel_ratio()` | `pixelRatio()` | 每个点对应的设备像素数（大多数手机为 2 或 3），响应式。 |
| `round_to_nearest_pixel(points)` | `Math.round(x * pixelRatio()) / pixelRatio()` | 把点数取整到最近的设备像素。 |

一条一个设备像素高的细线：

```tsx tabs
import { View } from "nsh";
import { pixelRatio } from "nsh";

<View style={{ height: 1 / pixelRatio(), backgroundColor: "#d0d7de" }} />
```

```rust tabs
view()
    .h(move || px(1.0 / pixel_ratio()))
    .bg(rgb(0xd0d7de))
```

`pixel_ratio()` 和 `pixelRatio()` 都是响应式的。桌面平台上它们报告宿主显示器的缩放比例；窗口被移到另一块密度不同的屏幕上时，它自己的比例在 `state()?.scaleFactor` 中。

## 从右到左

当设备语言是从右到左书写的（阿拉伯语、希伯来语、波斯语等），NSH 会从右到左布局应用：横排从右侧开始，逻辑样式属性取从右到左时的那一侧，文字右对齐，原生控件镜像显示。布局方向自动跟随用户的语言。视图的 `direction` 样式（`"ltr"`、`"rtl"` 或 `"inherit"`；Rust 中为 `.direction(LayoutDirection::..)`）设置其子树的方向；设在根视图上即设置整个应用的方向。

修改会立即生效，无需重启应用；本页的演示就在切换 `direction` 样式。

用逻辑属性编写两个方向都适用的布局：Rust 中的 `ms` / `me`、`ps` / `pe`、`start` / `end` 和 `text_start` / `text_end`（与 Tailwind 同名），TSX 中的 `marginStart` / `marginEnd`、`paddingStart` / `paddingEnd`、`start` / `end`、`borderTopStartRadius`、`textAlign: "start"` 等，它们在从左到右布局中表示左和右，从右到左时则相反。`left` 和 `right`（`marginLeft`、`paddingRight`、`left`、`textAlign: "left"` 等）在两个方向上都保持各自的一侧，与 CSS 相同。`direction` 样式（`"inherit"`、`"ltr"`、`"rtl"`）可以为子树覆盖方向，例如让电话号码或播放器控件保持从左到右。Tailwind 的 `rtl:` 和 `ltr:` 变体按方向生效。

在从右到左布局中，横向滚动视图和列表从最右端开始。在 Android 上，宿主应用必须在清单中声明 `android:supportsRtl="true"`，原生控件才会镜像。

## 相关内容

- [`nsh` 的设备 API](../modules/nsh.md#device)：参考。
- [平台特定代码](./platform-specific.md)：`platform.select`、平台属性与模块。
- [无障碍](./accessibility.md)：屏幕阅读器与减少动态效果。
- [安全区域](../elements/safe-area.md)、[键盘](../elements/keyboard.md)与[状态栏](../modules/nsh-base.md#status-bar)。
- [Tailwind](./tailwind.md)：`dark:`、断点与方向变体。
