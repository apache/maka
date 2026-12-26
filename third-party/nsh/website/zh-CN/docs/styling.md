---
title: 样式
description: Rust 中的类型化样式方法与 TSX 中的 style 属性：flexbox、grid 和 CSS 效果，包括颜色、边框、圆角、阴影、渐变、滤镜、变换和过渡，以及各平台的差异。
order: 30
group: ui
demo: guide-styling
---

# 样式

每个元素都使用同一套原生样式，有两种写法。在 Rust 中，样式是链式调用在元素上的类型化方法（`.p_4()`、`.rounded(px(12.0))`、`.bg(color)`）；在 TSX 中，是一个由 camelCase 属性组成的 `style` 属性，或 [Tailwind 类名](./tailwind.md)。两者都包括盒阴影、渐变、滤镜、轮廓线、过渡和 grid 等 CSS 能力，只有变化了的属性才会发送给原生视图。

三种写法写的是同一组属性，含义相同。属性名取自 CSS（少数采用应用里更常见、更直白的名字，如 `paddingHorizontal`、`marginStart` 和 `numberOfLines`），CSS 值（颜色、渐变、滤镜、阴影、变换、对齐关键字）和 Tailwind 工具类的含义与 Web 上相同，每个 Rust 方法和工具类设置的值与 Tailwind CSS 4 生成的一致，因此你在 Web 上的经验可以沿用：`paddingLeft` 就是 `padding-left` 和 `pl-4`，`boxShadow` 就是 `box-shadow`，`display: "flex"` 与 `flex` 类一样是横向。其余部分为原生应用而设计：长度单位是点（`16`、`"50%"`、`"auto"`；类可以用 `rem` 等 CSS 单位），默认值是原生布局的默认值（见下文），会变化的值用数字而不是字符串来写（`translate: [x, 0]`、阴影的各层），平台超出 CSS 的能力有专门的[扩展](#扩展)。

```tsx tabs
<View
  style={{
    padding: 16,
    borderRadius: 12,
    backgroundColor: "#ffffff",
    borderWidth: 1,
    borderColor: "#d0d7de",
    boxShadow: "0 4px 12px rgba(0, 0, 0, 0.12)",
  }}
>
  <Text style={{ fontSize: 17, fontWeight: "600", color: "#1f2328" }}>Card</Text>
</View>
```

```rust tabs
view()
    .p_4()
    .rounded(px(12.0))
    .bg(white())
    .border_1()
    .border_color(rgb(0xd0d7de))
    .shadow([BoxShadow {
        offset_y: px(4.0),
        blur: px(12.0),
        color: rgba(0x0000001f).into(),
        ..BoxShadow::default()
    }])
    .child(
        text("Card")
            .text_size(px(17.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0x1f2328)),
    )
```

本页介绍样式如何组合以及各种视觉属性。布局属性（flexbox、grid、尺寸、位置）见[布局](./layout.md)，文本属性见[文本](./text.md)，所有属性及其类型列在[样式参考](../modules/style-reference.md)中。

## 组合样式

在 Rust 中，共享样式就是接收元素并返回加好样式的元素的函数，条件就是普通的 Rust：创建元素时已知的条件用 `.when(condition, |v| ..)`，运行时切换的样式用 `.style_when(signal, |s| ..)`。在 TSX 中，`style` 接受一个对象，或者一个从左到右合并的对象数组；假值项（`false`、`null`、`undefined`）会被跳过，这让条件样式写起来很简短：

```tsx tabs
const styles = {
  button: { paddingHorizontal: 16, paddingVertical: 10, borderRadius: 10, backgroundColor: "#0969da" },
  disabled: { opacity: 0.4 },
  danger: { backgroundColor: "#cf222e" },
} as const;

<View style={[styles.button, props.danger && styles.danger, busy() && styles.disabled]} />
```

```rust tabs
fn button(danger: bool, busy: Signal<bool>) -> View {
    view()
        .px_4()
        .py(px(10.0))
        .rounded(px(10.0))
        .bg(rgb(0x0969da))
        .when(danger, |v| v.bg(rgb(0xcf222e)))
        .style_when(busy, |s| s.opacity(0.4))
}
```

在 TSX 中，把共享的样式定义为组件外部的常量（加上 `as const`，让 TypeScript 保留 `"row"` 这样的字面量类型）。一个普通对象就够了：样式在每次设置时由 Rust 解析，对象无需事先注册。

读取 signal 的样式会跟随 signal 变化：在 Rust 中给方法传一个闭包（`.bg(move || ..)`），signal 变化时只重新设置这一个属性；在 TSX 中，读取 signal 的样式表达式会重建，NSH 只发送值不同的属性：

```tsx tabs
<View style={{ backgroundColor: selected() ? "#ddf4ff" : "#ffffff", padding: 12 }} />
```

```rust tabs
view()
    .p_3()
    .bg(move || if selected.get() { rgb(0xddf4ff) } else { rgb(0xffffff) })
```

TSX 元素同时有 `style` 和 `class` 时，`style` 优先：先应用类名，再在其上叠加内联样式。值为 `undefined` 的键不设置任何东西（`backgroundColor: active ? accent : undefined` 在未激活时保留类名的颜色）；`null` 则设为默认值。在 Rust 中，同一属性后调用的方法优先于先调用的。

在同一个样式中（一个对象，或合并成一个对象的数组），键的顺序不影响结果：更具体的属性优先于它的简写，`borderTopWidth` 优先于 `borderWidth`，`borderLeftColor` 优先于 `borderColor`，`marginTop` 优先于 `marginVertical`、再优先于 `margin`（padding 同理），`rowGap` 优先于 `gap`，`flexGrow` 优先于 `flex`，`gridColumnStart` 优先于 `gridColumn`。在其中把具体属性设为 `null` 时，显示简写的值。

## 单位与取值

- **长度的单位是点**（与密度无关的像素）：Rust 中的 `px(100.0)` 和 TSX 中的 `width: 100` 都是 100pt，在 2× 或 3× 屏幕上分别是 200 或 300 个物理像素。
- **百分比**（Rust 中的 `relative(0.5)`，TSX 中的 `"50%"`）相对于父视图，可用于尺寸、位置、外边距和内边距（[布局](./layout.md)）。
- **角度**在 Rust 中是 `deg(45.0)`、`radians(0.5)` 或 `turn(0.25)`，在 TSX 中是以数字表示的度数，或带单位的字符串：`45`、`"45deg"`、`"0.5rad"`；CSS 的 `rotate` 和 `transform` 还接受 `"0.25turn"`，`transform` 字符串中的每个角度都要带单位。
- **时长**是毫秒数：Rust 中的 `.duration(150.0)`，TSX 中的数字或字符串（`"150ms"`、`"0.2s"`）。

## 默认值

没有设置某个属性时，采用 NSH 的默认值：

| | 默认值 |
|---|---|
| 视图子元素的排列 | 纵向（一个 `flexDirection: "column"` 的 flex 容器）；`display: "flex"` 表示横向，除非设置了 `flexDirection`，与 CSS 相同 |
| `flexShrink` | `0`（子视图不会收缩，除非显式要求） |
| `alignContent` | `"flex-start"`（网格中为 CSS 的 `"normal"`） |
| `position` | `"relative"` |
| `minWidth` / `minHeight` | `0` |
| `backgroundColor` | 透明 |
| 文本 | 黑色，14pt，字重 400 |
| 边框和轮廓线的颜色 | 文字颜色（CSS 的 `currentColor`） |

新视图在你设置样式之前不携带任何样式，因此没有样式的包装视图在原生侧没有开销。

## 颜色

在 Rust 中，颜色是类型化的值：`rgb(0x0099ff)`、`rgba(0x0099ffcc)`、`hsla(..)`、`white()`、`black()`，以及 `nsh_core::element::palette` 中的 Tailwind 调色板（`BLUE.shade(500)`）。颜色方法接受 `AdaptiveColor`，即一个浅色值和一个深色值：`AdaptiveColor::rgb(0xffffff, 0x0d1117)` 以原生方式随系统外观切换，无需重新渲染。来自应用主题的颜色（`nsh_base` 的 `theme().primary`）同样会自适应（[Rust](./rust.md#主题)）。

在 TSX 中，颜色属性接受 CSS 颜色字符串：

| 形式 | 示例 |
|---|---|
| 十六进制 | `"#09f"`、`"#09fc"`、`"#0099ff"`、`"#0099ffcc"` |
| `rgb()` / `rgba()` | `"rgb(0, 153, 255)"`、`"rgba(0, 0, 0, 0.5)"`、`"rgb(0 0 0 / 10%)"` |
| `hsl()` / `hsla()` | `"hsl(210 100% 50%)"` |
| `oklch()` / `oklab()` | `"oklch(62.3% 0.214 259.8)"` |
| 颜色名 | `"white"`、`"black"`、`"transparent"`、`"rebeccapurple"` 等 |
| `currentColor` | `"currentColor"`：文字颜色，也可以用作 Canvas 的 `fillStyle`/`strokeStyle`（Canvas 视图的文字颜色），以及用在渐变、阴影、`drop-shadow()` 和 `color-mix()` 里（`"color-mix(in srgb, currentColor 50%, transparent)"`）；class 写作 `bg-current`、`border-current/50`、`tint-current`（图片着色）、`bg-[color-mix(in_srgb,currentColor_50%,transparent)]` |

在 TSX 中要支持深色模式，可以读取 `nsh` 中的 [`colorScheme()`](../modules/nsh.md#device)（一个跟随系统外观的访问器），或使用 Tailwind 的 `dark:` 变体：

```tsx tabs
import { Text, View } from "nsh";
import { colorScheme } from "nsh";

const palette = () =>
  colorScheme() === "dark"
    ? { background: "#0d1117", text: "#e6edf3" }
    : { background: "#ffffff", text: "#1f2328" };

<View style={{ flex: 1, backgroundColor: palette().background }}>
  <Text style={{ color: palette().text }}>Follows the system appearance</Text>
</View>
```

```rust tabs
view()
    .flex_1()
    .bg(AdaptiveColor::rgb(0xffffff, 0x0d1117))
    .child(text("Follows the system appearance").text_color(AdaptiveColor::rgb(0x1f2328, 0xe6edf3)))
```

对于颜色以外的样式，Rust 中的 `.dark(|s| ..)` 在深色外观下应用样式，`dark()` 读取当前外观。两种外观下默认文本颜色都是黑色：支持深色模式的应用需要显式设置颜色。

## 边框与圆角

```tsx tabs
<View
  style={{
    borderWidth: 1,
    borderColor: "#d0d7de",
    borderStyle: "dashed",          // "solid" | "dashed" | "dotted"
    borderRadius: 12,
    borderTopLeftRadius: 24,        // per corner, overrides borderRadius
    borderBottomWidth: 3,           // per side
    borderBottomColor: "#0969da",
  }}
/>
```

```rust tabs
view()
    .border_1()
    .border_color(rgb(0xd0d7de))
    .border_dashed()               // .border_solid() | .border_dashed() | .border_dotted()
    .rounded(px(12.0))
    .rounded_tl(px(24.0))          // 按角设置，覆盖 .rounded(..)
    .border_b(px(3.0))             // 按边设置
    .border_b_color(rgb(0x0969da))
```

- **宽度和颜色**可按边设置：`borderTopWidth`、`borderRightWidth`……`borderTopColor`……，它们在两个方向上都保持各自的一侧；以及跟随[布局方向](./layout.md)的 `borderStartWidth`、`borderEndWidth`、`borderStartColor`、`borderEndColor`（Rust 中的 `.border_t(..)`、`.border_t_color(..)`、`.border_s(..)`、`.border_e_color(..)` 等）。
- **颜色**：设置了宽度而没有设置颜色的边，用文字颜色绘制，与 CSS 的 `currentColor` 相同：`{ borderWidth: 1, color: "#0969da" }` 画出蓝色边框。
- **圆角半径**可按角设置：`borderTopLeftRadius`、`borderTopRightRadius`、`borderBottomRightRadius`、`borderBottomLeftRadius`，以及跟随[布局方向](./layout.md)的 `borderTopStartRadius` / `borderTopEndRadius` / `borderBottomStartRadius` / `borderBottomEndRadius`（顶部起始、顶部结束、底部起始、底部结束；Rust 中的 `.rounded_tl(..)` 等、`.rounded_ss(..)`、`.rounded_se(..)`、`.rounded_es(..)`、`.rounded_ee(..)`，以及预设 `.rounded_lg()`、`.rounded_full()` 等）。
- **`borderCurve: "continuous"`**（`.border_curve(BorderCurve::Continuous)`，类名 `corner-squircle`）绘制超椭圆圆角，曲率平滑过渡到边，就像 iOS 应用图标：iOS、Android、macOS、Linux、Windows 支持，Web 上在浏览器支持 CSS `corner-shape` 时生效（Chromium）；其他情况下是相同半径的圆角。胶囊形状（`borderRadius` 为高度一半）仍是胶囊。
- **`overflow: "hidden"`**（`.overflow_hidden()`）把子视图裁剪到圆角形状内。裁掉的部分在布局上同样被裁掉：它不会进入外层滚动视图的内容尺寸，所以一个盒子把子视图按更大的尺寸排版、再用 `transform` 缩小（transform 不影响布局）时，不会让滚动视图多出可滚动的范围。

超过边长一半的半径会被截断，所以 `borderRadius: 9999`（`.rounded_full()`）会得到圆形或胶囊。

## 阴影

视图投射 CSS 的 `boxShadow` 阴影，Android 还有 Material elevation：

```tsx tabs
// CSS box-shadow: several, comma separated, with spread and inset
<View style={{ boxShadow: "0 1px 2px rgba(0,0,0,0.08), 0 8px 24px rgba(0,0,0,0.12)" }} />
<View style={{ boxShadow: "inset 0 2px 4px rgba(0,0,0,0.15)" }} />

// Android's material elevation (a prop, not a style)
<View android={{ elevation: 6 }} style={{ backgroundColor: "#ffffff", borderRadius: 12 }} />
```

```rust tabs
// CSS box-shadow：多层，支持扩展和内阴影。
view().shadow([
    BoxShadow { offset_y: px(1.0), blur: px(2.0), color: rgba(0x00000014).into(), ..BoxShadow::default() },
    BoxShadow { offset_y: px(8.0), blur: px(24.0), color: rgba(0x0000001f).into(), ..BoxShadow::default() },
])
view().shadow([BoxShadow { offset_y: px(2.0), blur: px(4.0), color: rgba(0x00000026).into(), inset: true, ..BoxShadow::default() }])

// 换成自己颜色的预设。
view().shadow_lg().shadow_color(rgba(0x0969da66))

// Android 的 Material elevation。
view().elevation(px(6.0)).bg(white()).rounded(px(12.0))
```

`boxShadow` 遵循 CSS 语法：`offsetX offsetY blur spread color`，`inset` 表示内阴影。它也接受以数字写出的各层，适合会变化的值，不需要拼字符串：`boxShadow: [{ x: 0, y: 6, blur: 18, spread: 0, color: "#0000004d", inset: false }]`（只有 `x` 和 `y` 必填；不写颜色的层用文字颜色）。Rust 用各层写，`.shadow([BoxShadow { .. }])`。阴影会贴合视图的圆角形状，过渡可以为它播放动画（`transitionProperty: "boxShadow"`、`.transition_shadow()`）。Tailwind 的阴影预设在 Rust 中是 `.shadow_sm()`、`.shadow_md()`、`.shadow_lg()` 等，`.shadow_color(..)` 给它们的各层换色。贴合透明视图内容（例如图标的字形）的阴影用 `filter: "drop-shadow(...)"`（[滤镜](#滤镜与混合)）；文字用 `textShadow`（[文本](./text.md)）。

> [!NOTE]
> 在 Android 上，阴影需要背景：背景透明的视图（例如没有背景的文本）不会投射阴影。

## 渐变

`backgroundImage` 接受 CSS 渐变，绘制在背景色之上；在 Rust 中是 `.bg_linear(angle)`、`.bg_radial()` 和 `.bg_conic(angle)`，配合色标 `.gradient_from(..)`、`.gradient_via(..)` 和 `.gradient_to(..)`，与 Tailwind 的 `bg-linear-*` 加 `from-*`、`via-*`、`to-*` 相同。在 TSX 中，多个渐变用逗号分隔。

```tsx tabs
<View style={{ height: 120, borderRadius: 16, backgroundImage: "linear-gradient(135deg, #54aeff, #8250df)" }} />
<View style={{ backgroundImage: "radial-gradient(circle at top left, #fff8c5, #fd8c73)" }} />
<View style={{ backgroundImage: "conic-gradient(red, yellow, lime, aqua, blue, magenta, red)" }} />
<View style={{ backgroundImage: "linear-gradient(90deg, #8250df 0 12px, #54aeff 12px)" }} />
```

```rust tabs
view().h(px(120.0)).rounded(px(16.0)).bg_linear(deg(135.0)).gradient_from(rgb(0x54aeff)).gradient_to(rgb(0x8250df))
view().bg_radial().gradient_from(rgb(0xfff8c5)).gradient_to(rgb(0xfd8c73))
view().bg_conic(deg(0.0)).gradient_from(rgb(0xff0000)).gradient_via(rgb(0x00ff00)).gradient_to(rgb(0x0000ff))
view()
    .bg_linear_to_r()
    .gradient_from(rgb(0x8250df))
    .gradient_from_position(percentage(0.3))
    .gradient_to(rgb(0x54aeff))
    .gradient_to_position(percentage(0.3))
```

线性和径向渐变的色标位置可以是百分比或长度（`px`、`pt`、`rem`；纯数字表示点），锥形渐变的色标位置可以是百分比或角度（`deg`、`turn`、`rad`、`grad`）。带两个位置的色标（`#8250df 0 12px`）是一段纯色，位置相同的两个色标也是。长度沿视图当前尺寸下的渐变线计算，因此视图尺寸变化时，12px 的色带始终是 12px 宽。

色标之间的颜色与 CSS 一样混合：在渐变指定的色彩空间中（`linear-gradient(in oklab, …)`；还有 `srgb`、`srgb-linear`、`xyz`、可带色相方法（如 `longer hue`）的 `oklch` 以及 `hsl`）；未指定时，若所有颜色都是十六进制、`rgb()`、`hsl()` 或具名颜色，则在 sRGB 中混合，若有颜色是 `oklch()`、`oklab()`、`lab()`、`lch()` 或 `color()`，则在 Oklab 中混合。

`repeating-linear-gradient`、`repeating-radial-gradient` 和 `repeating-conic-gradient` 与 CSS 一样，在最后一个色标之后重复：从第一个色标到最后一个色标的距离为一个周期。可以用来画斜线阴影、横线和网格：

```tsx
// 斜线阴影：每 8px 一条 1px 的线。
<View style={{ backgroundImage: "repeating-linear-gradient(45deg, #d0d7de 0 1px, transparent 1px 8px)" }} />
// 网格：横向和纵向各一层。
<View style={{ backgroundImage: "repeating-linear-gradient(0deg, #eaeef2 0 1px, transparent 1px 24px), repeating-linear-gradient(90deg, #eaeef2 0 1px, transparent 1px 24px)" }} />
```

在 iOS 上，文本元素不绘制渐变。

### 渐变文字

`backgroundClip: "text"` 只在所设文字的字形内部绘制背景；请设在 `Text` 本身，而不是外层容器上。文字颜色设为透明时，渐变就成了文字的颜色。Rust 中用 `.bg_clip_text()`，class 写法是 `bg-clip-text`：

```tsx
<Text style={{ color: "transparent", backgroundImage: "linear-gradient(90deg, #54aeff, #8250df)", backgroundClip: "text" }}>
  Gradient
</Text>
<Text class="bg-clip-text text-transparent bg-linear-to-r from-sky-500 to-purple-600">Gradient</Text>
```

GPUI 无法用渐变填充字形：文字以渐变的第一个可见颜色绘制，背后不画渐变框。Windows 只用最上层的渐变填充字形。终端里每个字符取渐变在其位置的颜色。

## 滤镜与混合

| 属性 | 取值 | Rust |
|---|---|---|
| `filter` | 作用于视图及其内容的 CSS 滤镜：`brightness()`、`contrast()`、`grayscale()`、`hue-rotate()`、`invert()`、`saturate()`、`sepia()`、`opacity()`、`blur()`、`drop-shadow()`（不写颜色时用文字颜色，与 CSS 相同）；多个之间用空格分隔 | `.brightness(n)`、`.contrast(n)`、`.grayscale(n)`、`.hue_rotate(angle)`、`.invert(n)`、`.saturate(n)`、`.sepia(n)`、`.blur(px(..))` |
| `backdropFilter` | 作用于视图背后内容的滤镜：`"blur(10px)"`（毛玻璃） | `.backdrop_blur(px(10.0))`、`.backdrop_saturate(n)` 等 |
| `glassEffect` | `"regular"` 或 `"clear"`，在 iOS 26、macOS 26 及更高版本绘制 Apple 的 Liquid Glass，在 Android 13 及更高版本绘制外观一致的玻璃材质；`"none"`（默认值）使用 `backdropFilter` | `.glass_effect(GlassEffect::Regular)` |
| `glassTintColor` | 在 iOS 26、macOS 26 和 Android 13 上，玻璃材质染上的颜色；`null`（默认值）恢复系统默认 | `.glass_tint_color(color)` / `.glass_tint_color(None)` |
| `mixBlendMode` | 视图与其背后内容的混合方式：`"multiply"`、`"screen"`、`"overlay"` 等 | `.mix_blend_mode(BlendMode::Multiply)` |

```tsx tabs
<Image src={photo} style={{ width: 120, height: 120, filter: "grayscale(1) contrast(1.2)" }} />
<View style={{ position: "absolute", bottom: 0, left: 0, right: 0, padding: 12, backgroundColor: "rgba(255,255,255,0.4)", backdropFilter: "blur(12px)" }} />
```

```rust tabs
image(photo).size(px(120.0)).grayscale(1.0).contrast(1.2)
view()
    .absolute()
    .bottom_0()
    .left_0()
    .right_0()
    .p_3()
    .bg(rgba(0xffffff66))
    .backdrop_blur(px(12.0))
```

各平台的支持情况不同：

| | iOS | Android |
|---|---|---|
| 视图上的 `filter` | 仅支持 `opacity`、不超过 1 的 `brightness` 和 `drop-shadow` | Android 12（API 31）起全部支持；更低版本仅支持颜色滤镜 |
| 图片上的 `filter` | 所有颜色滤镜以及 `blur` | 与视图相同 |
| `backdropFilter` | 系统模糊材质，近似给定半径 | Android 12（API 31）起支持 |
| `mixBlendMode` | 支持 | Android 10（API 29）起支持 |

Web、Windows 和 Linux 对视图应用所有滤镜；macOS 视图在 iOS 支持的滤镜之外还支持 `blur()`（图片上与 iOS 相同）；GPUI 绘制颜色滤镜和 `drop-shadow()`。在 macOS 上，背景不透明时小于 1 的 `brightness()` 与 iOS 一样是一层黑色遮罩；大于 1，或背景透明时小于 1，则像 CSS 一样按颜色相乘，截图回退、着色器输入图片和页面转场中看不到这种效果。背景滤镜在 iOS、macOS 和 Android 上是模糊，在 Web 和 Windows 上支持所有滤镜；Linux 和 GPUI 不绘制背景滤镜，GPUI 以普通混合模式绘制视图。对于包含多个 `drop-shadow()` 的 `filter`，iOS、macOS 和 Android 绘制最后一个。`mixBlendMode` 让视图与其后绘制的一切混合。

在 iOS 上，`ios={{ backdropMaterial: "regular" }}` 选择 `backdropFilter` 模糊所使用的系统材质。
可选值为 `"ultraThin"`（默认）、`"thin"`、`"regular"`、`"thick"` 和 `"chrome"`。
与正数模糊半径配合使用即可显示材质。Rust 使用 `.backdrop_material(BackdropMaterial::Regular)`
与 `.backdrop_blur(px(30.0))`。半径用于近似控制材质强度：NSH 按比例应用所选材质，
在 30 点达到完整强度。浅色或深色变体由视图的背景色决定。
这些选项对应 Apple 的[系统模糊材质](https://developer.apple.com/documentation/uikit/uiblureffect/style/systemmaterial)。

```tsx tabs
<View ios={{ backdropMaterial: "regular" }} style={{ height: 64, backdropFilter: "blur(30px)" }} />
```

```rust tabs
view().backdrop_blur(px(30.0)).backdrop_material(BackdropMaterial::Regular)
```

`glassEffect` 在 iOS 26、macOS 26 及更高版本中，于视图内容背后绘制 Liquid Glass。Android 13 及更高版本
绘制外观一致的自有玻璃材质：磨砂的主体、折射的边缘和一圈细边。`"regular"` 使用标准材质，
`"clear"` 从背景获取的颜色更少。配合 `backdropFilter`，可在更早的系统及其他平台上显示模糊效果。
玻璃层随视图的尺寸和圆角更新。

```tsx
<View style={{ height: 80, borderRadius: 16, backdropFilter: "blur(12px)", glassEffect: "regular" }} />
```

玻璃不限于某种容器：任何视图都可以使用，窗口的侧栏可以，`Dialog`、`Sheet`、`Popover`、`HoverCard` 和菜单的面板也可以，
通过它们的 `class` / `style` 或 `popupClass` / `popupStyle` 设置。超出窗口的弹出框在 macOS 上位于独立的面板中，
仍然会透出窗口在它背后的内容。类名 `glass`、`glass-clear` 和 `glass-none` 设置 `glassEffect`（`"regular"`、
`"clear"`、`"none"`）。面板背景保持透明或轻微半透明：不透明的填充画在玻璃之上，会把玻璃遮住。

在材质后加上 `interactive`（`"regular interactive"`、`"clear interactive"`），玻璃会在 iOS 26、macOS 27、Android 13 及更高版本上响应按压：按住时向外扩展，高光随手指或指针移动。互动玻璃按自身形状裁剪内容，即使 `overflow` 为 `"visible"` 也如此。在 iOS 和 macOS 上，它还会接收落在上面的触摸；在 Android 上，没有按压或拖动处理的玻璃会把触摸留给外层视图，因此从列表内的玻璃头部开始拖动，列表仍会滚动。其他系统上与普通材质相同。Rust 中传入 `GlassEffect::Regular.interactive()`。

```tsx tabs
<View onPress={onAction} style={{ height: 36, paddingHorizontal: 18, borderRadius: 18, backdropFilter: "blur(20px)", glassEffect: "regular interactive" }}>
  <Text>分享</Text>
</View>
```

```rust tabs
view()
    .h(px(36.0))
    .px(px(18.0))
    .rounded(px(18.0))
    .backdrop_blur(px(20.0))
    .glass_effect(GlassEffect::Regular.interactive())
    .on_press(on_action)
    .child(text("分享"))
```

```tsx
<Sheet open={open()} onOpenChange={(e) => open.set(e.open)} popupClass="rounded-t-3xl glass backdrop-blur-xl p-6">
  <Text>已与 3 人共享</Text>
</Sheet>
```

`glassTintColor` 在 iOS 26、macOS 26 和 Android 13 上给玻璃染色：`null`（或移除该键）恢复系统默认。
显式透明色仍是 tint，不等于重置。没有 `glassEffect` 时不产生效果，更早系统的模糊回退不变。
Rust 可以直接传颜色，也可以绑定 `Signal<Option<AdaptiveColor>>`：

```rust
let tint = signal(Some(AdaptiveColor::rgb(0xffd278, 0xffd278)));
let panel = view().glass_effect(GlassEffect::Regular).glass_tint_color(tint);
// 在相应的界面操作中：
tint.set(None); // 恢复原生默认值
tint.set(Some(AdaptiveColor::rgb(0x5080ff, 0x5080ff)));
```

```tsx
<View style={{ height: 80, borderRadius: 16, backdropFilter: "blur(12px)", glassEffect: "regular", glassTintColor: "rgba(255, 210, 120, 0.35)" }} />
```

在 macOS 上，`macos={{ backdrop: { material, blending, state } }}` 选择独立的 `NSVisualEffectView` 材质，不需要模糊滤镜。`material` 可取 `"titlebar"`、`"selection"`、`"menu"`、`"popover"`（默认）、`"sidebar"`、`"headerView"`、`"sheet"`、`"windowBackground"`、`"hudWindow"`、`"fullScreenUI"`、`"toolTip"`、`"contentBackground"`、`"underWindowBackground"` 或 `"underPageBackground"`；`blending` 为 `"withinWindow"`（默认）或 `"behindWindow"`；`state` 为 `"followsWindowActiveState"`、`"active"`（默认）或 `"inactive"`。显式背景优先于 `glassEffect` 和 `backdropFilter`；不设置时，macOS 26 及更高版本使用玻璃，其他版本使用模糊。Rust 使用 `.macos_backdrop(backdrop)`，该结构体标注了 `#[non_exhaustive]`：从 `MacOsBackdrop::default()` 开始，再设置 `material`、`blending` 和 `state`；`None`（默认）保留回退行为。`"behindWindow"` 只有在透明窗口中才能显示窗口背后的内容。窗口属性可以请求透明；自定义 Rust 宿主也可以用 `AppOptions { transparent: true, .. }` 提供初始默认值，显式主窗口属性及后续窗口更新优先。标准宿主默认不透明，视图的混合方式本身不会改变窗口透明度。嵌入的 `AppView` 由宿主窗口决定。

```tsx
<View macos={{ backdrop: { material: "hudWindow", blending: "behindWindow" } }} style={{ height: 64 }} />
```

在 Windows 11 及更高版本上，`windows={{ backdrop: { material: "blur" } }}` 用系统对窗口背后内容的模糊填充视图的边框盒（在圆角之内），位于视图自身的背景、边框和内容之下；半透明背景会为它着色。与 `"behindWindow"` 一样，它只在透明窗口中显示。在不透明窗口中、较早的 Windows 上，或系统无法创建模糊时，视图下方不绘制任何内容，视图其余部分照常绘制。外观由系统决定；窗口不活动时，它仍跟随窗口背后的内容变化。Rust 使用 `.windows_backdrop(Some(WindowsBackdrop::default()))`；`None`（默认）不绘制。窗口显示这样的视图时，自带窗口的原生组件（见[原生组件](./native-components.md)）位于 NSH 内容之下，而不是之上。显示这样视图的窗口每一帧都完整重绘；模糊按其祖先裁剪区域的外接矩形裁剪（可能露出祖先圆角之外）；位于 `filter`、`mixBlendMode` 或 3D 变换之内的视图不显示模糊。

```tsx
<View windows={{ backdrop: { material: "blur" } }} style={{ height: 64, borderRadius: 12, backgroundColor: "rgba(255, 255, 255, 0.4)" }} />
```

### 渐进式模糊

沿某条边逐渐增强的模糊（如顶栏下方、图片说明文字背后）由多层 `backdropFilter` 组成：每层比上一层更强，并用 `maskImage` 往后渐显。五层、半径逐层翻倍即可看不出分层：

```tsx
const LAYERS = 5;

function ProgressiveBlur(props: { radius: number; style: ViewStyle }) {
  return (
    <View style={{ pointerEvents: "none", ...props.style }}>
      <Each of={Array.from({ length: LAYERS }, (_, i) => i)}>
        {(i) => (
          <View
            style={{
              position: "absolute",
              left: 0,
              right: 0,
              top: 0,
              bottom: 0,
              backdropFilter: `blur(${props.radius / 2 ** (LAYERS - 1 - i())}px)`,
              maskImage: `linear-gradient(to bottom, transparent ${(i() / LAYERS) * 100}%, black ${((i() + 1) / LAYERS) * 100}%)`,
            }}
          />
        )}
      </Each>
    </View>
  );
}
```

在 Rust 中，用 `.mask_linear(deg(90.0), [transparent_black(), black(), transparent_black()])` 让两侧渐隐，`.mask_radial([black(), transparent_black()])` 从中心径向渐隐，`.mask_none()` 清除遮罩。角度和色标向量接受信号或闭包；空色标向量清除遮罩。位置使用 `(color, percentage(0.2))` 或 `(color, px(12.0))`。

带遮罩的 `backdropFilter` 只绘制模糊本身，不带系统材质的色调，半径也是精确的，iOS 和 macOS 同样如此。每一层在每帧都要模糊窗口内容，所以层数要少、面积要小。Linux 和 GPUI 不绘制 `backdropFilter`，如果上面的文字必须清晰可读，请给这块区域加上渐隐的 `backgroundImage`。

GPUI 目前不绘制 `maskImage`：带遮罩的视图会完整绘制，用遮罩做的渐隐在 GPUI 上是硬边。

## 轮廓线、不透明度与可见性

- `outlineWidth`、`outlineColor`、`outlineStyle`、`outlineOffset`（`.outline(..)`、`.outline_color(..)`、`.outline_dashed()`、`.outline_offset(..)`）：边框之外、不占空间的一条线（负偏移会画在内侧）。与 CSS 一样，`outlineStyle: "none"`（或 `"hidden"`，`.outline_none()`）会隐藏轮廓，无论宽度是多少。
- `opacity`（`.opacity(n)`）：0 到 1，作用于视图及其子视图。
- `visibility: "hidden"`（Rust 中为 `.invisible()`）：视图不绘制，但保留所占空间；与浏览器中一样，屏幕阅读器也会跳过它及其子树。用在 span（`Text` 里的 `Text`）上时，它让 span 的字符原地隐藏，复制时也会略过（[Text 元素](../elements/text.md#隐藏片段)）。`display: "none"`（`.hidden()`）则将它移出布局。
- `zIndex`（`.z_index(n)`）：在兄弟视图中的顺序，也是原生的层叠顺序（值相同时保持稳定）。
- `cursor`（`.cursor(..)`、`.cursor_pointer()`）：鼠标指针在视图上的形状，用于指针设备和桌面平台。

## 变换

变换就是 CSS 的变换。在 TSX 中，`translate`、`rotate` 和 `scale` 各是独立的属性，`transform` 接受 CSS 的函数字符串或一个步骤列表；无论键的顺序如何，它们都按 CSS 的顺序组合：先 `translate`，再 `rotate`，再 `scale`，最后 `transform`。在 Rust 中，变换是方法（`.translate_x(..)`、`.rotate(..)`、`.scale(..)` 等），按同样的顺序组合：

```tsx tabs
<View style={{ translate: "20px 0", rotate: "-8deg", scale: 0.9 }} />
<View style={{ transform: "perspective(600px) rotateY(35deg)", backfaceVisibility: "hidden" }} />
<View style={{ transformOrigin: "top left", rotate: "30deg" }} />
```

```rust tabs
view().translate_x(px(20.0)).rotate(deg(-8.0)).scale(0.9)
view().perspective(px(600.0)).child(view().rotate_y(deg(35.0)).backface_hidden())
view().origin_top_left().rotate(deg(30.0))
```

| 属性 | 取值 |
|---|---|
| `translate` | `"10px 20px"`、`"-50% 0"`（视图自身尺寸的百分比）、一个数字（沿 x 的点数），或 `[x, y]`，每个轴一个数字、字符串或动画值 |
| `rotate` | `"45deg"`、`"0.25turn"`、绕某个轴 `"x 90deg"`、一个数字（度）或一个动画值（度） |
| `scale` | `1.5`、`"150%"`、`"1 2"`（x 和 y）、一个动画值（两个轴）或 `[x, y]` |
| `transform` | CSS 的函数：`translate()`、`translateX()`、`translateY()`、`scale()`、`scaleX()`、`scaleY()`、`rotate()` / `rotateZ()`、`rotateX()`、`rotateY()`、`skew()`、`skewX()`、`skewY()`、`perspective()`；长度用 `px`（平移也可用 `%`），角度用 `deg`、`rad` 或 `turn`；`"none"`；或一个步骤列表（`[{ perspective: 800 }, { rotateY: angle }]`），其数值可以是动画值 |

与类名一样，每个都是独立的属性：样式中的 `scale` 替换 `scale-95` 类，并保留 `rotate-3`。动画值以原生方式驱动 `translate`、`rotate` 和 `scale`；CSS 字符串无法容纳动画数值的变换，例如 3D 旋转，给 `transform` 一个步骤列表：`translateX`、`translateY`、`scale`、`scaleX`、`scaleY`、`rotate`（`rotateZ`）、`rotateX`、`rotateY`、`skewX`、`skewY` 和 `perspective`（[动画](./animation.md)）。样式的 `transform` 取其中一种形式，因此动画步骤之前的透视也写成列表中的一个步骤。

Rust 的 `.perspective(..)` 是 CSS 的 `perspective` 属性，与 Tailwind 的 `perspective-*` 相同：它给视图的子视图景深；而 `transform` 中的 `perspective()` 函数作用于视图自身的变换。`transformOrigin` 接受关键字、百分比和长度（`"top left"`、`"50% 0"`、`[10, 20]`；Rust 中的 `.origin_top_left()`、`.transform_origin(..)`），默认为中心。变换不影响布局：兄弟视图的位置按视图未变换时计算。

Android 从 Android 10 起支持斜切（skew）变换。GPUI 无法旋转图片的像素：旋转或斜切的 `Image` 按自身尺寸正放绘制，中心位于原本的位置。

## 过渡

只要指明要动画的属性，视图就会为自身样式的变化播放动画。动画在原生侧运行，每一帧都不会执行你的代码。

```tsx tabs
<View
  onPress={() => open.set(!open())}
  style={{
    width: 150,
    height: 72,
    borderRadius: open() ? 36 : 12,
    backgroundColor: open() ? "#8250df" : "#54aeff",
    translate: open() ? 120 : 0,
    transitionProperty: "all",
    transitionDuration: 300,
    transitionTimingFunction: "ease-in-out",
  }}
/>
```

```rust tabs
let open = signal(false);

view()
    .on_press(move || open.update(|o| *o = !*o))
    .w(px(150.0))
    .h(px(72.0))
    .rounded(move || px(if open.get() { 36.0 } else { 12.0 }))
    .bg(move || if open.get() { rgb(0x8250df) } else { rgb(0x54aeff) })
    .translate_x(move || px(if open.get() { 120.0 } else { 0.0 }))
    .transition_all()
    .duration(300.0)
    .ease_in_out()
```

| 属性 | 取值 | Rust |
|---|---|---|
| `transitionProperty` | 要动画的属性：`"all"`，或用逗号分隔的名称：颜色（`"colors"`、`"backgroundColor"`、`"borderColor"` 等）、`"opacity"`、`"transform"`（所有变换属性）、`"boxShadow"`、`"borderRadius"` / `"borderWidth"`、`"filter"`（单独的 `blur()` 半径）、`"clip-path"`、`"mask-image"` | `.transition()`、`.transition_all()`、`.transition_colors()`、`.transition_opacity()`、`.transition_transform()`、`.transition_shadow()`、`.transition_filter()`、`.transition_clip_path()`、`.transition_mask()` |
| `transitionDuration` | `300`、`"300ms"`、`"0.3s"` | `.duration(300.0)` |
| `transitionDelay` | 同时长 | `.delay(100.0)` |
| `transitionTimingFunction` | `"linear"`、`"ease"`、`"ease-in"`、`"ease-out"`、`"ease-in-out"`、`"cubic-bezier(x1, y1, x2, y2)"`、`"spring(stiffness, damping)"`、`"spring(stiffness, damping, mass)"` | `.ease_linear()`、`.ease_in()`、`.ease_out()`、`.ease_in_out()`、`.ease_bezier(x1, y1, x2, y2)`、`.ease_spring(Spring { .. })` |

`y` 超出 0..1 的 `cubic-bezier()` 会越过目标再回来，与 CSS 一致（`"cubic-bezier(0.3, 1.25, 0.6, 1)"`）。`spring()` 则让过渡按弹簧的物理运动：刚度、阻尼（系数，不是阻尼比）和质量（省略时为 1），从静止开始。弹簧自己决定时长，持续到它稳定为止，因此不使用 `transitionDuration`；`"spring(620, 36)"` 越过目标约 4%，约 380 ms 稳定。对应的类是 `ease-spring-[620,36]`（带质量时为 `ease-spring-[620,36,1]`），弹出层的离开同样会等它的弹簧播放完毕。打断另一个弹簧的弹簧会保留当时的速度：半途被送回的面板先减速，再转向。

```tsx tabs
<View class="transition-transform ease-spring-[620,36]" style={{ scale: open() ? 1 : 0.95 }} />
```

```rust tabs
view()
    .transition_transform()
    .ease_spring(Spring { stiffness: 620.0, damping: 36.0, ..Spring::default() })
    .scale(move || if open.get() { 1.0 } else { 0.95 })
```

尺寸和位置属于布局而不是样式，不会产生过渡；要为布局变化做动画，使用 `LayoutAnimation`，或用原生动画驱动数值（[动画](./animation.md)）。

### 关键帧动画

`animationName` 以原生方式运行 Tailwind 内置的关键帧动画之一：`"spin"`、`"ping"`、`"pulse"` 或 `"bounce"`，配合 `animationDuration`、`animationDelay`、`animationTimingFunction` 和 `animationIterationCount`（数字或 `"infinite"`），顺序不限。在 Rust 中，`.animate_spin()`、`.animate_ping()`、`.animate_pulse()` 和 `.animate_bounce()` 以 Tailwind 的时间参数运行它们，`.animation(KeyframeAnimation::new(..))` 则使用你自己的参数：

```tsx tabs
<View style={{ width: 24, height: 24, borderRadius: 4, backgroundColor: "#0969da", animationName: "spin", animationDuration: 1000, animationIterationCount: "infinite", animationTimingFunction: "linear" }} />
```

```rust tabs
view()
    .size(px(24.0))
    .rounded(px(4.0))
    .bg(rgb(0x0969da))
    .animation(KeyframeAnimation::new(Keyframes::Spin).duration(1000.0).easing([0.0, 0.0, 1.0, 1.0]))
```

## 按压反馈

按压反馈是应用为按下状态设置的样式，由原生应用，无需与你的代码往返；悬停、聚焦和禁用状态也以同样方式设置样式（Rust 中的 `.hover(..)`、`.focus(..)`、`.disabled_style(..)`；TSX 中的 `hoverStyle`、`focusStyle` 和 `disabledStyle`，或 `hover:`、`focus:`、`disabled:`）：

| Rust | TSX | 按下时的效果 |
|---|---|---|
| `.active(\|s\| s.opacity(0.6))` | `activeStyle={{ opacity: 0.6 }}` | 视图淡化到该不透明度 |
| `.active(\|s\| s.bg(rgb(0xeaeef2)))` | `activeStyle={{ backgroundColor: "#eaeef2" }}` | 背景变为该颜色 |
| `.ripple(Ripple { color: Some(rgba(0x00000022).into()), ..Ripple::default() })` | `android={{ ripple: { color: "#0002" } }}` | Android 的 Material 水波纹 |
| `.active(\|s\| s.bg(ZINC.shade(100)).scale(0.95))` | `class="active:bg-zinc-100 active:scale-95"` | 任意样式 |

参见[触摸与手势](./touch-and-gestures.md)。

## 扩展

以下样式键和类承载原生平台超出 CSS 的能力：

| 样式键 | 类 | 作用 |
|---|---|---|
| `placeholderColor` | `placeholder:text-*` | `<Input>` 占位文字的颜色 |
| `selectionColor` | `selection:bg-*` | `<Input>` 或可选中 `<Text>` 的选区高亮：不透明的颜色是着色，按系统自身高亮的不透明度绘制；半透明的颜色按原样作为高亮（`selection:bg-primary/20`） |
| `tintColor` | `tint-*` | 重新给 `<Image>` 的不透明像素上色（模板图片、图标） |
| `borderCurve` | | `"continuous"`：与边平滑衔接的圆角，与系统自身的圆角一致（Apple 的连续圆角） |
| `glassEffect` | | 在 iOS 26 和 macOS 26 上于视图背后绘制 Apple 的 Liquid Glass，在 Android 13 上绘制外观一致的材质，其他平台使用 `backdropFilter` |
| `glassTintColor` | | 该玻璃在 iOS 26、macOS 26 和 Android 13 上的染色；`null` 恢复原生默认值 |
| `writingDirection` | | 文字的基础方向：`"auto"`（默认，按内容判断，与平台自带的文字控件一致）、`"ltr"` 或 `"rtl"`；布局方向由 `direction` 设置 |
| `textAlignVertical` | | 文字比 `<Text>` 的框矮时的位置：`"top"`（默认）、`"center"` 或 `"bottom"` |
| `textAlign: "auto"` | | 文字的自然一侧，由其方向决定（默认） |
| `selectedStyle` | `selected:` | `accessibilityState.selected` 为 `true` 时的样式（选中的 `Button`、标签页） |
| `transitionTimingFunction: "spring(…)"` | `ease-spring-[…]` | 让过渡按弹簧的刚度、阻尼和质量运动，持续到它稳定为止（[过渡](#过渡)） |
| | `ios:`、`android:`、`web:` | 只在某个平台生效的类（`ios:pt-2`） |

会变化的值在 CSS 只接受字符串的地方也接受数字：`transform` 可以写成步骤列表，`translate` 和 `scale` 写成 `[x, y]`，`boxShadow` 和 `textShadow` 写成各层。

## 相关内容

- [Tailwind](./tailwind.md)：以类名表达同样的样式，并提供深色模式、按下状态和断点等变体，以及它们对应的类型化写法。
- [布局](./layout.md)和[文本](./text.md)。
- [样式参考](../modules/style-reference.md)：所有样式属性及其类型。
