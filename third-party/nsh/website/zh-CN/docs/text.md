---
title: 文字
description: 用 TSX 和 Rust 的 text 元素显示文字：嵌套 span 与链接、行内视图、字体与装饰线、截断、系统字号、选择以及 onTextLayout。
order: 60
group: ui
---

# 文字

所有文字都通过文本元素显示：Rust 中是 `text(..)`，TSX 中是 `<Text>`。一个文本元素就是一个段落，在布局时由平台的文本引擎（Apple 平台上是 CoreText，Android 上是 `StaticLayout`）在引擎线程上排版，主线程只负责绘制。嵌套的文本元素是同一段落中的 span，而不是独立的视图。

```tsx tabs
<Text style={{ fontSize: 16, lineHeight: 24, color: "#1f2328" }}>
  By continuing you agree to the{" "}
  <Text style={{ color: "#0969da", textDecorationLine: "underline" }} onPress={openTerms}>
    Terms of service
  </Text>
  .
</Text>
```

```rust tabs
text("By continuing you agree to the ")
    .text_size(px(16.0))
    .line_height(px(24.0))
    .text_color(rgb(0x1f2328))
    .child(
        text("Terms of service")
            .text_color(rgb(0x0969da))
            .underline()
            .on_press(open_terms),
    )
    .child(".")
```

> [!IMPORTANT]
> 字符串由文本元素显示。在 TSX 中，直接放在 `<View>` 中的字符串不会显示：请把它包在 `<Text>` 里。

元素本身的说明见 [text](../elements/text.md)；本页介绍如何使用它。

## 字符串与空白

在 Rust 中，文本的内容就是一个字符串，按原样显示：`\n` 表示换行。读取 signal 的内容写成闭包，signal 变化时文本随之更新。在 TSX 中，JSX 中的文字遵循与 React 相同的规则：每一行首尾的空白被去掉，只含空白的行被丢弃，剩下的行用一个空格连接。同一行内的空白会保留，所以 `{first} {last}` 中间的空格不会丢。在行首或行尾需要空格时用 `{" "}`，需要换行时用 `{"\n"}`：

```tsx tabs
<Text>
  Hello,
  {name()}!{"\n"}
  Welcome back.
</Text>
```

```rust tabs
text(move || format!("Hello, {}!\nWelcome back.", name.get()))
```

文字中的表达式会跟随它读取的值：`text(move || format!("{} items", count.get()))` 和 `<Text>{count()} items</Text>` 都会在 `count` 变化时更新。

## Span 与继承

文本中的文本是一个 span。它继承父元素的文字样式，并覆盖自己设置的部分：

```tsx tabs
<Text style={{ fontSize: 17, color: "#1f2328" }}>
  <Text style={{ fontWeight: "300" }}>Light </Text>
  <Text style={{ fontWeight: "700" }}>Bold </Text>
  <Text style={{ fontStyle: "italic" }}>Italic </Text>
  <Text style={{ letterSpacing: 4 }}>Spaced</Text>
</Text>
```

```rust tabs
text("")
    .text_size(px(17.0))
    .text_color(rgb(0x1f2328))
    .child(text("Light ").font_weight(FontWeight::LIGHT))
    .child(text("Bold ").font_weight(FontWeight::BOLD))
    .child(text("Italic ").italic())
    .child(text("Spaced").letter_spacing(px(4.0)))
```

文字样式也会像 CSS 一样从视图向下传递：Rust 中的 `view().text_color(white()).text_sm()` 和 TSX 中的 `<View class="text-white text-sm">` 会为其中的文本和输入元素设置样式。

### 链接

带有按下处理（`.on_press(..)` 或 `.on_long_press(..)`；`onPress` 或 `onLongPress`）的 span 就是链接：按在它的字符上会交给这个 span，按在其他位置则交给整个段落。嵌套 span 中的链接同样有效。

```tsx tabs
<Text onPress={() => log("the sentence")}>
  Read the <Text style={{ color: "#0969da" }} onPress={() => open(termsUrl)}>terms</Text> first.
</Text>
```

```rust tabs
text("Read the ")
    .on_press(move || tapped.set("the sentence"))
    .child(text("terms").text_color(rgb(0x0969da)).on_press(move || tapped.set("terms")))
    .child(" first.")
```

### Span 的背景

Span 的背景色和圆角会在它所在的每一行、字符后面画一个与字体等高的方框；文字排版不变，复制时内容完整，所以行内代码就是一个 span（[Text 元素](../elements/text.md#片段背景)）：

```tsx tabs
<Text>
  先运行 <Text style={{ fontFamily: "ui-monospace", backgroundColor: "#eff1f3", borderRadius: 4, paddingHorizontal: 4 }}>npm test</Text>。
</Text>
```

```rust tabs
text("先运行 ")
    .child(text("npm test").font_family("ui-monospace").bg(rgb(0xeff1f3)).rounded(px(4.0)).px(px(4.0)))
    .child("。")
```

span 上的水平 padding 会在它两端的行内占位，背景也覆盖这段空间，与 CSS 行内盒一致；padding 与 span 的文字一起换行，一行不会只以 padding 开头或结尾。垂直 padding 会让背景向文字上下延伸，但不改变行高；边框对 span 不起作用。`fontSize` 用相对值时，span 无论放在哪里都和所在段落保持比例：

```tsx
<Text style={{ fontSize: 16 }}>
  运行 <Text style={{ fontSize: "0.875em", backgroundColor: "#eff1f3", borderRadius: 4, paddingHorizontal: 3 }}>npm test</Text>。
</Text>
```

### 隐藏的 Span

Span 上的 `visibility: "hidden"` 让它的字符原地隐藏：文字的排版与显示时相同，字符（以及其中的视图和图片）不绘制，复制和屏幕阅读器也会略过它们。重新显示时只重绘、不移动任何内容，所以仍在生成的段落可以逐个显示末尾的词（[Text 元素](../elements/text.md#隐藏片段)）：

```tsx tabs
<Text>
  Loading <Text style={{ visibility: "hidden" }}>the next words</Text>
</Text>
```

```rust tabs
text("Loading ").child(text("the next words").invisible())
```

### 文字中的视图和图片

文本中除文本以外的任何元素都会以行内方式布局在基线上，并随文字一起换行。它也可以有自己的按下处理：

```tsx tabs
<Text style={{ fontSize: 16, lineHeight: 26 }}>
  Made with <Image src={logo} style={{ width: 18, height: 18 }} /> nsh. Status{" "}
  <View style={{ backgroundColor: "#1a7f37", borderRadius: 9, paddingHorizontal: 7, height: 18, justifyContent: "center" }}>
    <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "700" }}>LIVE</Text>
  </View>
</Text>
```

```rust tabs
text("Made with ")
    .text_size(px(16.0))
    .line_height(px(26.0))
    .child(image(LOGO).size(px(18.0)))
    .child(" nsh. Status ")
    .child(
        view()
            .bg(rgb(0x1a7f37))
            .rounded(px(9.0))
            .px(px(7.0))
            .h(px(18.0))
            .justify_center()
            .child(text("LIVE").text_color(white()).text_size(px(11.0)).font_weight(FontWeight::BOLD)),
    )
```

被 `numberOfLines` 或省略号截掉的行内元素会被隐藏；复制文字时也不会包含它们，设置了 `copyText`（`.copy_text(..)`）的元素除外：
复制结果在它的位置放上这段文字（例如行内公式的 `$x^2$`）。行内元素里的文字沿用外围文字的颜色（如同 CSS 的
`color` 会传到行内块），自己设置了颜色时除外（上面的 `LIVE` 标签即是）；字体和行高仍是它自己的。

行内元素在文本内容区的宽度内布局，与 CSS 布局 `inline-block` 的方式一致：百分比宽度（`width: "100%"`）按这个宽度计算，比它宽的内容会换行（例如装着一段长句的卡片），比它窄的元素保持自身尺寸。文本宽度变化时，其中的行内元素会按新宽度重新布局。

样式键 `verticalAlign` 决定行内元素在所在行中的位置，与 CSS 的 `vertical-align` 摆放图片的方式一致：`"baseline"`（默认）让元素底边落在基线上，`"text-top"` 和 `"text-bottom"` 让元素顶边或底边对齐文本字体的顶部或底部，`"middle"` 让元素中心位于基线上方半个 x 高度处。元素超出字体的部分会撑高所在行，设置了固定 `lineHeight` 时也是如此。段首图标若要像 Android 的 `ImageSpan` 那样与文字底部对齐，使用 `"text-bottom"`。对应的类是 `align-baseline`、`align-text-top`、`align-text-bottom` 和 `align-middle`；Rust 中是同名的 `.align_text_bottom()` 等方法。

`"super"` 和 `"sub"` 抬高或降低基线本身，与 CSS 的 `vertical-align` 对 `<sup>` 和 `<sub>` 的作用一致：用在嵌套的 `<Text>` 上时移动其中的字符（周围字号的三分之一或五分之一，再加一点），长度则按该距离移动（`verticalAlign: 4`、`"0.25rem"`，负值向下；百分比相对于该片段的行高）。所在行会撑高以容纳移动后的字符。对应的类是 `align-super`、`align-sub` 和 `align-[4px]`；Rust 中是 `.align_super()` 和 `.align_sub()`。用在行内视图或图片上时，抬高或降低它所站的基线。macOS、iOS、Windows、Android 和 Web 会绘制移动后的字符；Linux 和 GPUI 目前仍把这些字符画在基线上，行内视图则会移动。

```tsx
<Text style={{ fontSize: 16 }}>
  E = mc<Text style={{ fontSize: "0.75em", verticalAlign: "super" }}>2</Text>，H<Text style={{ fontSize: "0.75em", verticalAlign: "sub" }}>2</Text>O
</Text>
```

```tsx
<Text style={{ fontSize: 16 }}>
  <Image src={badge} style={{ width: 16, height: 16, verticalAlign: "text-bottom" }} /> 认证卖家
</Text>
```

在基线上时，内部有文字的视图以其首行文字的基线站在所在行上，与 CSS 摆放 `inline-block` 或 `inline-flex` 盒子的方式一致：句子里的胶囊、标签或 @ 提及，不论内边距和字号多大，其中的文字都与周围文字落在同一条线上，所在行会为视图在这条基线上方和下方的部分留出空间。没有文字的视图（图片、色块）以自己的底边站在基线上，与图片一样。

```tsx
<Text style={{ fontSize: 15, lineHeight: 24 }}>
  今天加仓了{" "}
  <View style={{ flexDirection: "row", paddingHorizontal: 6, paddingVertical: 2, borderRadius: 4 }}>
    <Text style={{ fontSize: 13 }}>NVDA</Text>
  </View>
</Text>
```

## 文字样式

| 属性 | 取值 | Rust |
|---|---|---|
| `color` | 一个[颜色](./styling.md#颜色)。默认黑色 | `.text_color(..)` |
| `fontSize` | 点。默认 14。也可以相对继承的字号，同 CSS 的 `em` 和百分比：`"0.875em"`、`"87.5%"` | `.text_size(px(..))`、`.text_size(relative(0.875))`、`.text_sm()`、`.text_lg()` 等 |
| `fontWeight` | `"normal"`（400）、`"bold"`（700），或 `100`–`900`（数字或字符串） | `.font_weight(FontWeight::BOLD)` |
| `fontStyle` | `"normal"`、`"italic"`：没有斜体字形的字体族倾斜显示，彩色表情保持正体 | `.italic()` |
| `fontFamily` | 系统字体族、通用字体族或[导入的字体](./fonts.md) | `.font_family(..)` |
| `lineHeight` | 点 | `.line_height(px(..))` |
| `letterSpacing` | 点 | `.letter_spacing(px(..))` |
| `textAlign` | `"auto"`、`"left"`、`"center"`、`"right"`、`"justify"`、`"start"`、`"end"`：`left` 和 `right` 在从右到左时保持各自的一侧，`start` 和 `end` 跟随方向 | `.text_left()`、`.text_center()`、`.text_right()`、`.text_justify()` |
| `textIndent` | 点，或相对字号的 `em`（`"2em"`）：每个段落第一行从起始边缩进的距离；负值按 0 处理（首行不向外悬挂） | `.text_indent(px(..))` |
| `textAlignVertical` | `"auto"`、`"top"`、`"center"`、`"bottom"`：文字比所在框矮时的位置 | |
| `textTransform` | `"none"`、`"uppercase"`、`"lowercase"`、`"capitalize"` | `.normal_case()`、`.uppercase()`、`.lowercase()`、`.capitalize()` |
| `textDecorationLine` | `"none"`、`"underline"`、`"line-through"`、`"underline line-through"` | `.no_underline()`、`.underline()`、`.line_through()` |
| `textDecorationColor`、`textDecorationStyle` | 颜色；`"solid"`、`"double"`、`"dotted"`、`"dashed"`、`"wavy"` | `.text_decoration_color(..)`、`.text_decoration_wavy()` 等 |
| `textDecorationThickness`、`textUnderlineOffset` | 点或 `"auto"`（粗细还可以是 `"from-font"`） | `.text_decoration_thickness(px(..))`、`.underline_offset(px(..))` |
| `textShadow` | CSS 的 `text-shadow`，字形后面的阴影：`"2px 2px 4px rgb(0 0 0 / 0.6)"`（偏移、模糊、颜色），或以数字写出的各层，`[{ x: 2, y: 2, blur: 4, color: "#00000099" }]`；多层按最宽的一层绘制 | `.text_shadow([TextShadow { .. }])`、`.text_shadow_sm()` 等、`.text_shadow_color(..)` |
| `fontVariant` | OpenType 特性：`["tabular-nums"]`、`"small-caps"`、`"oldstyle-nums"`、`"lining-nums"`、`"proportional-nums"` | `.tabular_nums()`、`.small_caps()`、`.oldstyle_nums()`、`.lining_nums()`、`.proportional_nums()` |
| `fontFeatureSettings`、`fontVariationSettings` | CSS 文本：按标签设置 OpenType 特性（`"'liga' off"`），以及可变字体的轴（`"'GRAD' 150, 'wdth' 75"`）；见[字体](./fonts.md#可变字体) | `.font_feature_settings(..)`、`.font_variation_settings(..)` |
| `writingDirection` | `"auto"`、`"ltr"`、`"rtl"`：段落的基础方向 | `.writing_direction(WritingDirection::Rtl)` |
| `fontSmoothing` | 字形渲染方式，会继承。默认值 `"auto"` 使用平台原有的渲染方式。选用 `"antialiased"` 可在 macOS 上开启灰度抗锯齿，笔画看起来更轻。 | `.font_smoothing(FontSmoothing::Antialiased)` |

这个设置在 macOS 的浏览器上生效。Web 上的文本和 `<Input>` 未设置时遵循 CSS 继承。设置 `"auto"`（或使用 `subpixel-antialiased` 类）可重置继承的值。macOS 的原生 `<Input>` 由 AppKit 渲染。

文本元素同时也是视图：它支持背景、边框、圆角、内边距以及其他[视图样式](./styling.md)。

```tsx tabs
<Text style={{ fontSize: 18, fontVariant: ["tabular-nums"] }}>{price().toFixed(2)}</Text>
<Text style={{ textDecorationLine: "underline", textDecorationStyle: "wavy", textDecorationColor: "#cf222e" }}>Typo</Text>
<Text style={{ fontSize: 26, fontWeight: "800", color: "#ffffff", textShadow: "2px 2px 4px rgba(0,0,0,0.6)" }}>
  Shadow
</Text>
```

```rust tabs
text(move || format!("{:.2}", price.get())).text_size(px(18.0)).tabular_nums()
text("Typo").underline().text_decoration_wavy().text_decoration_color(rgb(0xcf222e))
text("Shadow")
    .text_size(px(26.0))
    .font_weight(FontWeight::EXTRA_BOLD)
    .text_color(white())
    .text_shadow([TextShadow {
        offset_x: px(2.0),
        offset_y: px(2.0),
        radius: px(4.0),
        color: rgba(0x00000099).into(),
    }])
```

`tabular-nums` 让所有数字等宽，计数器和价格变化时就不会左右跳动。

## 截断

```tsx tabs
<Text style={{ numberOfLines: 2 }}>{longDescription}</Text>
<Text style={{ numberOfLines: 1, textOverflow: "ellipsis-middle" }}>{filePath}</Text>
```

```rust tabs
text(long_description).number_of_lines(2)
text(file_path).number_of_lines(1).text_overflow(EllipsizeMode::Middle)
```

| 样式键 / 属性 | Rust | 说明 |
|---|---|---|
| `numberOfLines`（样式） | `.number_of_lines(n)` | 最多显示的行数；`0`（默认）显示全部行 |
| `textOverflow`（样式） | `.text_overflow(EllipsizeMode::Middle)` | 放不下时如何截断：省略号在末尾（`"ellipsis"`，默认；紧跟最后一个显示的字或词，前面不留空格）、开头（`"ellipsis-start"`）或中间（`"ellipsis-middle"`），或者 `"clip"` 直接裁掉 |
| `adjustsFontSizeToFit` | `.shrink_to_fit(min_scale)` | 缩小字号，直到文字能放进其行数和框内 |
| `minimumFontScale` | | `adjustsFontSizeToFit` 最多能缩小到的比例（0–1） |

```tsx tabs
<Text adjustsFontSizeToFit minimumFontScale={0.5} style={{ numberOfLines: 1, fontSize: 48, width: 200 }}>
  {total()}
</Text>
```

```rust tabs
text(move || total.get())
    .number_of_lines(1)
    .shrink_to_fit(0.5)
    .text_size(px(48.0))
    .w(px(200.0))
```

Tailwind 类 `line-clamp-*`、`text-ellipsis` 和 `text-clip` 设置同样的键，`truncate`（`.truncate()`）是单行并以省略号截断；作为样式键，它们也能用在状态样式和变体中。

在桌面平台和桌面浏览器中，指针停在被截断的文字上时，会用提示显示它的全文；放得下的文字不显示。应用不需要添加或判断任何东西，AppKit 的 expansion tooltip 也是这样做的。提示使用主题的 popover 外观。文字本身或外层元素设置了 [`tooltip`](../elements/tooltip.md) 时显示应用自己的提示，链接则显示它的目标地址；设置了 `textOverflow: "clip"` 的文字不显示提示。

宽度由内容决定的文本（绝对定位，或在列中靠一侧对齐而不是拉伸铺满）不会比它最长的单词更窄，与网页一致：空间不够时单词保持完整，文本取最长单词的宽度。给定了宽度的文本（设置了宽度、最大宽度，或拉伸铺满所在的列）保持这个宽度，比它更长的单词在字符之间断开。

`whitespace-nowrap`（`.whitespace_nowrap()`）让文本保持一行；加上 `overflow-hidden text-ellipsis` 时，这一行末尾显示省略号，与 `truncate` 相同。`text-pretty`（`.text_pretty()`）换行时不让末行只剩一两个字：末行短于宽度四分之一时，在不增加行数的前提下从上面几行挪字过来。同时设了 `line-clamp-*` 时，文本在行数上限内放得下就照样处理，超过上限被截断的保持原样。`whitespace-normal`（`.whitespace_normal()`）按常规换行。设在视图上时，它们会像 CSS 的 `white-space` 一样作用到其中的文本：

```tsx tabs
<Text class="text-pretty">{description}</Text>
```

```rust tabs
text(description).text_pretty()
```

## 系统字号

文字默认跟随用户的字号设置（iOS 上的“动态字体”，Android 上的字体大小）。

| 属性 | Rust | 说明 |
|---|---|---|
| `allowFontScaling` | `.allow_font_scaling(false)` | 设为 `false` 时字号固定。默认 `true` |
| `maxFontSizeMultiplier` | `.max_font_size_multiplier(1.5)` | 允许的最大缩放比例，例如 `1.5`。`0` 表示不限 |

Rust 中的 `font_scale()` 和 TSX 中 [`nsh` 的设备 API](../modules/nsh.md#device) 的 `fontScale()` 是当前的缩放比例，会在用户修改设置时变化。应用可以用 `set_font_scale`（`setFontScale`）设置自己的文字大小（[文字大小](./device-and-environment.md#文字大小)）。输入框同样支持 `allowFontScaling` 和 `maxFontSizeMultiplier`。

```tsx tabs
<Text maxFontSizeMultiplier={1.3} style={{ fontSize: 13 }}>Tab label</Text>
```

```rust tabs
text("Tab label").max_font_size_multiplier(1.3).text_size(px(13.0))
```

与其关闭缩放，不如限制缩放比例：大字号是很多人依赖的辅助功能设置。

在 Android 12 及以上，文字、输入框和画布还会跟随系统的“粗体文字”设置：每种字重都会加粗，幅度和系统自带的文本视图相同。加粗后的文字可能更宽，请给它留出换行的空间。

## 选择

样式键 `userSelect: "text"`（`.select_text()`，类 `select-text`）允许用户像在系统自带的文本视图中那样选择和复制文字：长按选中手指下的词，拖动选择柄移动选区两端，编辑菜单提供“拷贝”和“全选”（iOS 还有查询、翻译和共享；Android 还有分享）。选区只在一个文本块之内。样式键 `selectionColor`（`.selection_color(..)`、`selection:bg-*`）设置高亮和选择柄的颜色。不透明的颜色是着色，高亮按系统自身高亮的不透明度绘制；自带透明度的颜色按原样作为高亮（`selection:bg-primary/20`）。设在视图上的 `userSelect` 作用于其中未自行设置的文本。

在桌面浏览器中，文字默认可以选择，和网页一样，但交互元素（带按压或触摸处理的视图，如按钮和可按压的列表行）里的文字除外；`userSelect: "none"`（`.select_none()`，类 `select-none`）让文字在那里也不可选择。手机和平板浏览器遵循原生规则。

```tsx tabs
<Text style={{ userSelect: "text", selectionColor: "#7c3aed" }}>{orderNumber}</Text>
```

```rust tabs
text(order_number).select_text().selection_color(rgb(0x7c3aed))
```

要在代码中复制（比如“复制”按钮），在 Rust 中使用 `set_clipboard_text(..)`，在 TSX 中使用 [`Clipboard`](../modules/nsh.md#clipboard)。

在终端宿主中，拖过可选择的 View 或 Text 即可按完整字素选择文本，双击选择一个词，三击选择其段落，双击或三击后继续拖动则按词或段落扩展选区，选中的 Cell 以反色显示。
用 Ctrl+C、Ctrl+Shift+C、Ctrl+Insert、Alt+W 或 Cmd+C 复制，宿主通过 OSC 52 把文本发送到终端剪贴板。
Shift+单击扩展选区，Ctrl+A / Cmd+A 选择区域内全部文本，Esc 或其他任意键清除选区。没有选区时，Ctrl+C 退出终端宿主。

## onTextLayout

`onTextLayout`（Rust 中的 `TextLayout` 事件）在每次布局后报告排好的各行，坐标位于文字的内容框中：

```tsx tabs
<Text
  onTextLayout={(e) => {
    lines.set(e.lines.length);
    console.log(e.lines.map((l) => `${l.text} (${l.bounds.size.width.toFixed(0)}pt)`));
  }}
>
  {body()}
</Text>
```

```rust tabs
text(move || body.get()).on(EventKind::TextLayout, move |e: &EventPayload| {
    if let EventPayload::TextLayout(laid_out) = e {
        lines.set(laid_out.len());
    }
})
```

每一行包含 `text`、`x`、`y`、`width`、`height`、`ascender`、`descender`、`capHeight` 和 `xHeight`（Rust 中为 `cap_height` 和 `x_height`）。可以用它让其他内容与基线对齐，或了解文字占了几行。`text` 是这一行对应的原文，包括被省略号代替的字符；被截断的文字会[自己显示全文](#截断)。

## 无障碍

屏幕阅读器会朗读文本元素的内容。为充当标题的文字设置角色（`.role(AccessibilityRole::Header)`、`role="header"`），为链接设置链接角色（`AccessibilityRole::Link`、`role="link"`）。参见[无障碍](./accessibility.md)。

## 相关内容

- [字体](./fonts.md)：自定义字体与字重。
- [text 元素](../elements/text.md)：所有属性。
- [表单与键盘](./forms-and-keyboard.md)：文字输入。
