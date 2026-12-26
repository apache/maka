---
title: 文字选择
description: 可选择的视图：在视图内的文字之间、跨越视图、Text 元素和 TextView 的同一个选区，就像网页中的文字一样选择。
order: 130
group: primitives
demo: el-text-selection
---

# 文字选择

设置了 `selectable` 的 [`View`](./view.md) 让其中的文字一起选择，就像网页一样：一个选区可以从一段文字中的某处延伸到另一段文字中的某处，按阅读顺序跨越视图、[`Text`](./text.md) 元素和 [`TextView`](./text-view.md)。让聊天记录可选择后，选区可以从一条消息开始、在下一条结束；复制会把选中的文字放到剪贴板，并排的文字用制表符连接，下一行的文字用换行连接，分开的块（段落、消息）用空行连接。Rust 用 `view().selectable(true)` 设置，TSX 用 `<View selectable>`；单段文字能否被选择由它的 `userSelect` 样式决定。

```tsx tabs
import { Text, View } from "nsh";
import { TextView } from "nsh/base";

function ReleaseNotes(props: { notes: string }) {
  return (
    <View selectable class="gap-3 p-4">
      <Text class="font-semibold">Release notes</Text>
      <TextView markdown={props.notes} />
      <View class="flex-row gap-2">
        <Text style={{ userSelect: "none" }} class="text-neutral-500">Updated</Text>
        <Text>October 21</Text>
      </View>
    </View>
  );
}
```

```rust tabs
use nsh_base::text_view;
use nsh_core::prelude::*;

fn release_notes(notes: &'static str) -> impl IntoElement {
    view()
        .selectable(true)
        .gap_3()
        .p_4()
        .child(text("Release notes").font_weight(FontWeight::SEMIBOLD))
        .child(text_view().markdown(notes))
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(text("Updated").select_none().text_color(rgb(0x737373)))
                .child(text("October 21")),
        )
}
```

视图的布局和外观是应用的样式，内容是它的子元素。选区本身是平台的：视图不为它绘制任何东西。

## 聊天记录

放在一个可选择视图中的聊天记录像一个页面一样选择：拖动从一条回复开始、在另一条结束，复制会取得其间每条消息的文字。

```tsx tabs
import { Scroll, View } from "nsh";
import { TextView } from "nsh/base";

<Scroll class="flex-1">
  <View selectable class="gap-4 p-4">
    <Each of={replies}>{(reply) => <TextView markdown={reply()} />}</Each>
  </View>
</Scroll>
```

```rust tabs
use nsh_base::text_view;
use nsh_core::prelude::*;

fn transcript(replies: Signal<Vec<SharedString>>) -> impl IntoElement {
    scroll().flex_1().child(
        view().selectable(true).p_4().gap_4().child(each(
            replies,
            |reply: &SharedString| reply.clone(),
            |reply, _index| text_view().markdown(move || reply.get()),
        )),
    )
}
```

## 读取选中的文字

在可选择视图上设置 `onSelectionChange`（Rust 中为 `.on_text_selection_change(..)`），每次选区变化时都会收到选中的文字：`{ text, start, bounds, pageBounds, anchor, focus, dragging }`，即复制会得到的内容、它在整个视图文字中的起始位置、它在视图中和所在根视图中的外框（macOS 和 Windows；锚定在 `pageBounds` 的 `Overlay` 就是选区上方的操作栏）、两端所在的列表项（见下文），以及指针或选区手柄是否仍在拖拽中（`dragging`，松手后翻为 `false`，方便操作栏在拖拽稳定后再弹出而不闪烁）；不再有选中内容时（点击别处、按 Escape、另一个视图开始选择）收到 `""`。按下可选择视图之外的按钮或其他控件会保留选区，因此按钮的操作可以使用选中的文字。只在文字、外框、两端或 `dragging` 变化时报告。可选择视图嵌套时由外层视图报告，因为选区只有一个。设置了 `selectable` 的 [`TextView`](./text-view.md) 也以同样方式报告自己的选区（`onSelectionChange`，Rust 中为 `.on_selection_change(..)`）。聊天应用可以用它引用读者在回答中选中的部分：

```tsx tabs
import { signal, View } from "nsh";
import { TextView } from "nsh/base";

const quote = signal("");

<View selectable onSelectionChange={({ text }) => quote.set(text)}>
  <TextView markdown={reply} />
</View>
```

```rust tabs
use nsh_core::prelude::*;

fn reply(markdown: SharedString, quote: Signal<String>) -> impl IntoElement {
    view()
        .selectable(true)
        .on_text_selection_change(move |e: &TextSelectionEvent| quote.set(e.text.clone()))
        .child(nsh_base::text_view().markdown(markdown))
}
```

### 选区在哪些列表项里

可选择视图里有 [`List`](./list.md) 时，事件还会按列表对列表项的命名说明选区从哪一项开始、到哪一项结束：`anchor` 是选区开始的地方（按下处），`focus` 是它现在到达的地方，各为 `{ key, offset }`。`key` 是列表项的 key（`keyExtractor` 给出的，否则是列表项的 `key` 或 `id`，再否则是它的下标，与 `onViewableItemsChange` 相同），`offset` 是这一端在该项文字中的位置，按复制整个列表项得到的文字计算（UTF-16 单位）。向上拖选时，`focus` 所在的项在 `anchor` 之前。文字相同的两项不会混淆，选区存在期间在它上方插入的项、被替换的项也一样：每次事件给出的都是两端在该事件发生时所在的项（行重建了文字时选区会清空，和任何文字消失时一样）。某一端所在的项滚出视口后仍保留它的 key。列表嵌套在另一个列表的项里时，给出的是最内层的项；列表项里组件自带的列表（[`Tree`](./tree.md)、`Listbox`）交给外层的项命名。不在列表项里的一端没有对应字段；列表给不出 key 的行（`keyExtractor` 抛出异常，异常和应用抛出的其他异常一样上报；或者返回的既不是字符串也不是数字）里的一端也没有。聊天记录可以据此引用每条消息中被选中的部分：

```tsx
<View selectable onSelectionChange={({ text, anchor, focus }) => quote.set({ text, from: anchor, to: focus })}>
  <List each={messages()} keyExtractor={(m) => m.id}>
    {(m) => <TextView markdown={m().text} />}
  </List>
</View>
```

Rust 中对应的是 `TextSelectionEvent::anchor` 和 `focus`（`TextSelectionEndpoint { key, offset }`）。外层没有 TSX 列表为其命名时，Rust `list` 的行按下标命名（`"3"`），因为它的 `.keys(..)` 可以是任意可哈希的值。Web 目前还不报告这两端。

在可选择视图（或它里面的视图）的 ref 上调用 `clearSelection()` 会清除选区，效果和点击别处一样：高亮消失，`onSelectionChange` 收到 `""`。选区上方的操作栏在完成操作后调用它即可。Rust 中为 `ElementRef::clear_selection`。

`ref.selectAll()` 正好相反：它选中这个节点所在（或本身就是）的可选择视图里的全部文字，效果和选区菜单里的“全选”一样。在手机上会显示选择手柄和编辑菜单，用户可以再缩小选区、只复制一部分。长按已经另有用途时用它，比如聊天消息长按弹出菜单，菜单里有“选择文本”：

```tsx
let message!: ViewRef;

<View ref={message} selectable>
  <Text>
    Prices rose <Text class="font-bold">4%</Text> this quarter.
  </Text>
</View>;

// 菜单里的“选择文本”：
message.selectAll();
```

文字保留原有样式，换成 `Input` 就会丢掉。`onSelectionChange` 收到选中的文字，和拖动选择之后一样。Rust 中为 `ElementRef::select_all`。

### 读取为 Markdown 或 HTML

设置了 `selectable` 的 `TextView` 可以通过 ref 在需要时读取选区：`selectedText({ format })` 返回选中的文字（`"plain"`，默认值，与复制得到的相同），或把选中的那部分文档按 `"markdown"`、`"html"` 返回。内容由选区覆盖的节点重新生成，所以周围的强调、链接、列表项和代码块都会保留（有序列表保留编号，表格的行保留表头）。选中全部时，若文档本来就是这种格式，则原样返回源文。没有选中内容时返回 `""`。Rust 中为 `TextViewApi::selected_text`，传入 `TextSelectionOptions::format(TextSelectionFormat::Markdown)`。

```tsx tabs
import { signal } from "nsh";
import { TextView, type TextViewRef } from "nsh/base";

let doc: TextViewRef | undefined;
const quote = signal("");

<TextView
  ref={(r) => (doc = r)}
  selectable
  markdown={reply}
  onSelectionChange={async () => quote.set((await doc?.selectedText({ format: "markdown" })) ?? "")}
/>
```

```rust tabs
use nsh_base::{TextSelectionFormat, TextSelectionOptions, TextView, TextViewApi, text_view};
use nsh_core::prelude::*;

fn reply(markdown: SharedString, quote: Signal<String>) -> impl IntoElement {
    let doc = component_ref::<TextView>();
    text_view()
        .markdown(markdown)
        .selectable(true)
        .component_ref(&doc)
        .on_selection_change(move |_| {
            if let Some(api) = doc.api::<TextViewApi>() {
                let options = TextSelectionOptions::format(TextSelectionFormat::Markdown);
                quote.set(api.selected_text(Some(options)));
            }
        })
}
```

它读取的是该视图持有的选区：可选择视图嵌套时选区由外层视图持有，内层 `TextView` 的 ref 返回 `""`。

在 macOS、Windows 和 Linux 上，可选择视图的文字被右键单击时，如果该视图（或其中包住这段文字的视图）监听了 `onContextMenu`，就由它收到事件，选区保持不变，即使文字本身可选择：应用用 `Menu.popup` 显示自己的菜单。在 Windows 上，该菜单的 `copy` 和 `selectAll` 角色作用于选区，旁边是应用针对选中内容的菜单项。没有监听时，平台会打开编辑菜单（“复制”和“全选”）。

`contextMenu` 在手机和桌面上把选区菜单替换为应用的 `MenuItem`：设置后不再合并系统菜单项，空列表表示不显示菜单，应用可以据此在 `onSelectionChange` 给出的 `pageBounds` 上绘制自己的操作栏，高亮、选择手柄、复制、`clearSelection()`、`selectAll()` 和 `onSelectionChange` 都保留。未设置时沿用平台自己的菜单。`copy` 和 `selectAll` 角色会保留，使用平台的标签并作用于当前选区；其他角色、子菜单、快捷键和勾选标记会被省略。与 `TextView` 的 `contextMenu={[]}` 把右键交给平台不同，这里的空列表不会打开菜单。Rust 中为 `.context_menu(vec![..])`（空列表：`.context_menu(Vec::new())`；取消设置：`.context_menu(None)` 或不设置）。在 web 上浏览器仍显示自己的菜单。

[`Input`](./input.md) 的 `onSelectionChange` 是它自己的：输入框文字中的光标和选区（`{ start, end }`）。

## 如何选择

| 平台 | 如何选择 |
|---|---|
| macOS、Windows、Linux、GPUI | 在文字上拖动；双击选择一个词，三击选择一个段落，之后的拖动按词或段落继续。Shift+点击扩展选区。Ctrl / Cmd+A 选择视图中的全部内容，Ctrl / Cmd+C 复制，Escape 或在外部按下会清除选区。在 macOS 上，Shift 加方向键会从按下的位置扩展可选择视图的选区，与文本视图一致：按字符或按行，加 Option 按词或按段落，加 Cmd 到行或视图的开头 / 结尾（Shift+Home / End 亦可）。 |
| iOS、Android | 长按选择一个词；平台的选择手柄可以扩展它，编辑菜单中有拷贝和全选。 |
| Web | 浏览器自己的选择，以及它的手势、菜单和快捷键。 |

Web 之外，一个词是一串字母、数字和 `_`，双击只选择这个词。在 iOS 和 Android 上，长按会完整选中主机名、URL、路径或 ID
（`demo-app.pages.dev`、`https://x.y/a-b?c=1`、`~/a/b-c.md`、`v0.5.1`），就像手机自己的文本视图完整保留链接一样：词之间的标点把它们连在一起，而它后面的标点（句末的 `foo.`）和运算符（`a=b`、`x+y`）不在其中。

## 选择的范围

- **不参与的文字**：设置了 `userSelect: "none"`（Rust 中为 `.select_none()`，类 `select-none`；标签、按钮的文字）的文字会被选区及其手势跳过。
- **嵌套的视图**：一个可选择视图放在另一个之中时，属于外层视图，一个选区覆盖两者。
- **TextView**：设置了 `selectable` 的 [`TextView`](./text-view.md) 自己作为一体选择：它的段落、列表项、单元格和代码块一起选择。放在可选择视图中时，它加入外层的选区。
- **单独的文字**：不在任何可选择视图中、设置了 `userSelect: "text"` 的文字单独选择，见 [Text](./text.md#属性)。
- **外观**是平台的高亮，颜色为每段文字的 `selectionColor`（`selection:bg-*`）：不透明的颜色是着色，按系统自身高亮的不透明度绘制；半透明的颜色按原样作为高亮。没有设置颜色的文字取外层最近的视图上设置的颜色：视图的 `selection:bg-*` 类，或 Rust 中的 `.selection_color(..)`（优先于类）。在可选择视图上设置一次就能给整个选区着色；手机上的选择柄用起点文字的颜色去掉透明度后的不透明色，和系统的一样醒目。
- **分成多段文字的一行**：把一行排成多段文字的 Rust 组件（软换行的代码行）给后面的各段设置 `.continues_text(true)`；复制时这一行完整给出，断开处没有换行，三击会选中它的所有部分。[`DiffView`](./diff-view.md) 的换行就是这样处理的。
- **列表**：在虚拟化的 [List](./list.md) 中，选区覆盖已挂载的行；回收到视野之外的行会离开选区。

## 相关内容

- [View](./view.md)：`selectable` 属性。
- [Text](./text.md)：`userSelect`、`selectionColor` 以及单段文字的选择。
- [TextView](./text-view.md)：各个块作为一体选择的文档。
