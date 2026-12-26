---
title: DiffView
description: DiffView 组件：两段文本之间或一个补丁中的改动，并排或合并显示，高亮行内改动的单词，未改动的行折叠成可以展开的分隔行，带语法高亮、自动换行、针对每处改动的操作、可选择的代码、行选择和评审批注。
group: base
demo: el-diff-view
---

# DiffView

`DiffView` 像代码评审工具那样显示两段文本之间的改动：并排显示时旧文本在左、新文本在右，行与行对齐；合并显示时删除的行在新增的行上方。改动的行内，变化的单词会被高亮；改动之间未改动的行折叠成可以展开的分隔行；文本使用 [`Editor`](./editor.md) 的语法颜色高亮。它显示两段文本（`oldValue` 和 `newValue`）或统一 diff 格式中的各个文件（`patch`：`git diff` 的输出、拉取请求的 diff），每个文件位于自己的标题之下，为评审改动而设计，其中包括 AI 提出的修改：应用在每处改动上的操作可以保留或撤销它。只创建视野中的行，所以长文件滚动起来与短文件一样流畅。

`DiffView` 负责行为，并带有一套由主题令牌构成的默认外观：主题的 `font-mono`，13pt 字号、20pt 行高，行号用 `muted-foreground`，新增的行染上绿色、删除的行染上红色，改动的单词颜色更深，每个改动行的行号栏边缘有一条竖条，分隔行在 `muted` 底色上。每个部件都在这些默认值之上接受应用的样式（`classes` 和 `styles`）。Rust 用 `nsh_base::diff_view()` 创建它，TSX 用 `nsh/base` 中的 `<DiffView>`。

```tsx tabs
import { mount } from "nsh";
import { DiffView } from "nsh/base";
import { Window } from "nsh/desktop";

const OLD = `fn total(prices: &[u32]) -> u32 {
    prices.iter().sum()
}
`;
const NEW = `fn total(prices: &[u64]) -> u64 {
    prices.iter().copied().sum()
}
`;

function App() {
  return <DiffView oldValue={OLD} newValue={NEW} language="rust" class="flex-1" />;
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::diff_view;
use nsh_core::prelude::*;

const OLD: &str = "fn total(prices: &[u32]) -> u32 {\n    prices.iter().sum()\n}\n";
const NEW: &str = "fn total(prices: &[u64]) -> u64 {\n    prices.iter().copied().sum()\n}\n";

fn review() -> impl IntoElement {
    diff_view().old_value(OLD).new_value(NEW).language("rust").flex_1()
}
```

应用没有给它高度时，视图和它的行（加上 `contentInset`）一样高，最高到它的 `max-h-*`（`class="max-h-96"`），超过后滚动，就像多行 `Input` 随内容增高。否则它填满应用给它的盒子（`flex-1`、一个高度），在其中滚动：纵向滚动所有行，横向滚动到最长的一行，并排视图的两侧一起滚动。设置 `softWrap` 时长行在这一侧的宽度处换行，并排的一行和较高的一侧一样高，两侧始终对齐。断行位置与 [`Editor`](./editor.md) 相同：代码和拉丁文字在空格处换行；中日韩文字按 Unicode 的断行规则换行，可以在字与字之间换行，`，` 等收尾标点不会出现在行首，`「` 等开头标点不会留在行尾。

<a id="two-texts-or-a-patch"></a>

## 两段文本或一个补丁

- **两段文本**：`oldValue` 和 `newValue`。逐行按原样比较，所以增加或去掉末尾的换行符也是一处改动，与 git 的显示相同。
- **一个补丁**：`patch`，一个或多个文件的统一 diff（`git diff`、`git format-patch`、`diff -u`；重命名、文件模式、新增、删除和二进制文件，以及前面的提交信息，都按 git 的写法读取）。视图显示它各个 hunk 的行，行号与文件中相同，每个 hunk 位于显示其标题（所在的函数）的分隔行之下；有多个文件时，每个文件位于自己的标题之下（[补丁中的文件](#files-of-a-patch)）。未设置 `language` 时，由每个文件的路径决定它的语言。

```tsx
const PATCH = `diff --git a/src/total.rs b/src/total.rs
--- a/src/total.rs
+++ b/src/total.rs
@@ -10,3 +10,3 @@ impl Cart {
-    fn total(&self) -> u32 {
+    fn total(&self) -> u64 {
         self.prices.iter().sum()
     }
`;

<DiffView patch={PATCH} layout="unified" class="flex-1" />
```

`language` 的写法与 `Editor` 相同：名称、别名、扩展名或文件名（`"rust"`、`"tsx"`、`"main.go"`、`"Dockerfile"`）。

<a id="files-of-a-patch"></a>

## 补丁中的文件

包含多个文件的补丁把每个文件显示在一个标题行之下：默认显示它的路径（重命名时为 `旧 → 新`）、新增和删除的行数，以及 `▾`；点击标题会把文件折叠到只剩标题（`▸`），或重新展开。`renderFileHeader` 按应用的方式绘制标题（只有一个文件的补丁也会显示标题），并告诉它这个文件（`DiffFile`）：`index`、`path`、`oldPath`（重命名或复制的来源）、`status`（`"modified"`、`"added"`、`"deleted"`、`"renamed"`、`"copied"`）、`binary`（补丁中没有它的行）、`added`、`deleted`、`hunks`、`firstHunk` 和 `collapsed`。应用的标题调用 ref 的 `toggleFile(path)`；`collapseFile` 和 `expandFile` 设置折叠状态，每次变化都由 `onFileToggle({ file })` 报告。新的 `patch` 仍包含某个已折叠的文件时，它保持折叠。

改动跨文件按顺序计数：一个文件的改动是第 `firstHunk` 到第 `firstHunk + hunks - 1` 处，`goToHunk`、`renderHunkActions` 和 `hunks()` 都用这个序号（`DiffHunk` 的 `file` 是它所在文件的序号，它的行号在该文件中计数），`stats()` 是所有文件之和。`goToHunk` 会先展开已折叠的文件。

```tsx
let diff!: DiffViewRef;
const files = signal<DiffFile[]>([]);

<View class="flex-1 flex-row">
  <View class="w-48">
    <Each of={files()}>
      {(file) => (
        <Button onPress={() => diff.scrollToFile(file().path)} class="px-2 py-1">
          <Text class="text-sm">{file().path} +{file().added} −{file().deleted}</Text>
        </Button>
      )}
    </Each>
  </View>
  <DiffView
    ref={(r) => {
      diff = r;
      r.files().then((list) => files.set(list));
    }}
    patch={PULL_REQUEST}
    renderFileHeader={(file) => (
      <Button onPress={() => diff.toggleFile(file.path)} class="flex-1 flex-row items-center gap-2 bg-muted px-2">
        <Text>{file.collapsed ? "▸" : "▾"}</Text>
        <Text class="flex-1 text-sm font-medium">{file.oldPath ? `${file.oldPath} → ${file.path}` : file.path}</Text>
        <Text class="text-xs text-muted-foreground">{file.binary ? "Binary" : file.status}</Text>
      </Button>
    )}
    class="flex-1"
  />
</View>
```

<a id="layout-and-inline-changes"></a>

## 布局与行内改动

`layout` 是 `"split"`（默认：并排，每个删除的行放在与它最相似的新增行旁边）或 `"unified"`（一列，一处改动的删除行在新增行上方，两种行号都显示）。`inline` 决定改动行内高亮什么：

| `inline` | 高亮的内容 |
|---|---|
| `"wordAlt"`（默认） | 改动的单词，相隔一个字符时合并，使改动的短语作为一个整体呈现 |
| `"word"` | 每个改动的单词 |
| `"char"` | 每个改动的字符 |
| `"none"` | 不高亮：只有行的底色 |

单词是由字母、数字和 `_` 组成的连续字符；每个汉字、假名和韩文音节各自是一个单词，所以句子中改动了一个字时只标记这一个字。几乎整行都改动了的行只显示行的底色。

`indicators` 在行号旁标记改动的行：`"bars"`（默认，行号栏边缘的一条竖条）、`"classic"`（文本前的 `+` 和 `−`）或 `"none"`。`background={false}` 让改动的行不染色，`lineNumbers={false}` 隐藏行号。

```tsx
<DiffView oldValue={before()} newValue={after()} language="md" layout="unified" inline="word" indicators="classic" class="flex-1" />
```

<a id="ignoring-whitespace"></a>

## 忽略空白

`ignoreWhitespace` 在比较行时去掉行内的空白，所以只在空格、制表符或缩进上有变化的行不算改动，与 `git diff -w` 和代码评审工具的 “Hide whitespace” 相同。这些行仍按原样显示，只有空白变化的行读起来像未改动的上下文。换行符不算空白：末尾缺少换行符仍然是一处改动。补丁中的每个 hunk 也按同样方式比较；只有空白变化的 hunk 保留它的标题和行，但不计入改动。

```tsx
<DiffView oldValue={before()} newValue={after()} ignoreWhitespace class="flex-1" />
```

<a id="your-own-highlighting"></a>

## 应用自己的高亮

`decorations` 用应用自己的高亮器给任一侧文本中的范围着色：TextMate 或 VS Code 主题的颜色、语言服务器的语义记号、应用标出的某个符号。一个装饰就是 [`Editor`](./editor.md#decorations) 的装饰再加上 `side`：`"old"` 或 `"new"`，表示 `range` 按哪一侧的文本计算。行从 0 开始计，列按 UTF-16 码元计，和 JS 字符串及 `Editor` 一样。装饰的 `class` 和 `style` 设置范围内文本的样式；`lineClass` 和 `lineStyle` 设置它在这一侧所覆盖各行的样式，盖在改动底色之上、文本之下。`token` 按内置高亮给这类记号的颜色给文本着色（`comment`、`keyword`、`string`、`number`、`title`、`attr`、`built`、`deletion`）。`highlighting={false}` 关闭内置高亮器：文本不再解析，只由装饰着色。

```tsx tabs
import { DiffView, type DiffDecoration } from "nsh/base";

// `highlight` 代表应用的高亮器：给出每个记号的行、列和颜色。
function colored(side: "old" | "new", text: string): DiffDecoration[] {
  return highlight(text).map((t) => ({
    side,
    range: { start: { line: t.line, column: t.start }, end: { line: t.line, column: t.end } },
    style: { color: t.color },
  }));
}

<DiffView
  oldValue={OLD}
  newValue={NEW}
  highlighting={false}
  decorations={[...colored("old", OLD), ...colored("new", NEW)]}
  class="flex-1"
/>
```

```rust tabs
use nsh_base::{
    DiffDecoration, DiffSide, diff_view,
    editor::{EditorPosition, EditorRange},
};
use nsh_core::{element::StyleRefinement, prelude::*};

const OLD: &str = "fn total(prices: &[u32]) -> u32 {\n    prices.iter().sum()\n}\n";
const NEW: &str = "fn total(prices: &[u64]) -> u64 {\n    prices.iter().copied().sum()\n}\n";

fn review() -> impl IntoElement {
    // 新文本第一行的 `fn`，紫色。
    let range = EditorRange::new(EditorPosition::new(0, 0), EditorPosition::new(0, 2));
    let keyword = DiffDecoration::new(DiffSide::New, range)
        .style(StyleRefinement::default().text_color(rgb(0xc678dd)));
    diff_view()
        .old_value(OLD)
        .new_value(NEW)
        .highlighting(false)
        .decorations(vec![keyword])
        .flex_1()
}
```

- **重叠。** 装饰重叠时，最内层的那个优先：开始得晚的优先，其次是更短的，再其次是列表中靠后的。它的 `token` 生效，它的 class 和 style 盖在其他装饰之上。
- **改动的单词**在装饰的颜色下保留底色（`wordAdded`、`wordDeleted`）。装饰的 `bg-*` 会盖住这层底色。
- **统一布局。** 删除的行显示旧侧的装饰，其余各行显示新侧的装饰，因为未改动的行显示的是新文本。
- **按行列，不按文字。** 折叠和展开行不影响装饰。文本变化后，装饰仍作用在新文本的同一行同一列上，所以换文本时请一并给出新文本的装饰。
- **超出范围。** 超过行尾的列止于行尾，超过最后一行的范围不起作用。结束在后面某行第 0 列的范围止于前一行，和 `Editor` 相同。
- **补丁。** 显示 `patch` 时，装饰用 `path` 指明文件（`files()` 给出的 `path`），`range` 按该文件的行计算：第 `n` 行就是行号为 `n + 1` 的那一行。视图只显示文件中各 hunk 的行，其他行上的装饰不起作用。补丁中没有 `path` 的装饰不起作用；显示两段文本时不读取 `path`。
- **行的尺寸不变。** `DiffView` 按同一字体的列宽测量各行，所以装饰不设字体、不显示标签，也没有行号栏标记和概览标尺标记：`Editor` 装饰中的这些字段不在 `DiffDecoration` 里。

<a id="decorating-the-lines-in-view"></a>

### 只装饰视野中的行

给长文件整个加装饰（两侧的每个 token）会得到一个长到无法传递的列表，所以应用改为只装饰视野中的行。`onVisibleRangeChange({ visibleRange })` 在视图完成布局时报告这些行，之后在它们变化时再报告：滚动、改变大小、切换布局、换了文本、展开或折叠了行或文件、一条批注完成了布局。滚动后视野中仍是同样的行时不报告。`visibleRange()` 给出同样的值。`DiffVisibleRange` 是 `{ old, new }`，每侧的行是若干段 `DiffVisibleLines`：`{ path?, start, end }`，即第 `start` 到第 `end` 行（都包含在内，从 0 开始）。只显示了一部分的行也算在内，前后不额外多给行。一段只包含连续的行：行之间有折叠的行、hunk 标题或文件标题时，就开始下一段，所以一段不会包含视图隐藏的行。显示 `patch` 时，一段的 `path` 指明它所在的文件，行号按该文件计算，与装饰相同。视图完成布局之前，两个列表都是空的。

```tsx
let decorations = signal<DiffDecoration[]>([]);

// `colors(side, start, end)` 代表应用的高亮器：这些行的装饰。
function decorate({ visibleRange }: { visibleRange: DiffVisibleRange }) {
  decorations.set([
    ...visibleRange.old.flatMap((run) => colors("old", run.start, run.end)),
    ...visibleRange.new.flatMap((run) => colors("new", run.start, run.end)),
  ]);
}

<DiffView
  oldValue={OLD}
  newValue={NEW}
  highlighting={false}
  decorations={decorations()}
  onVisibleRangeChange={decorate}
  class="flex-1"
/>
```

<a id="collapsed-lines"></a>

## 折叠的行

每处改动周围显示 `contextLines` 行未改动的行（默认 3 行）；改动之间、第一处改动之前和最后一处改动之后未改动的行折叠成一个分隔行，标明它隐藏了多少行。点击它会显示全部。`expandAll` 显示所有行；ref 的 `expand`、`expandAll()` 和 `collapseAll()` 由应用展开和折叠它们。

`renderSeparator` 按应用的方式绘制分隔行。它得到分隔行的信息（`DiffSeparator`）：`gap`，折叠段的序号（第一处改动之前为 0，改动 `i - 1` 和 `i` 之间为 `i`）；`lines`，隐藏的行数；`first` 和 `last`；补丁的话还有 hunk 的 `header`。`expand(gap, direction, lines)` 显示 `"all"`，即全部行（默认），或者 `lines` 行（默认 20 行）：`"up"` 是分隔行下方那处改动紧上方的行，`"down"` 是分隔行上方那处改动紧下方的行。第一个分隔行向上展开，最后一个向下展开。

```tsx
let diff!: DiffViewRef;

<DiffView
  ref={diff}
  oldValue={before()}
  newValue={after()}
  language="ts"
  renderSeparator={(sep) => (
    <View class="flex-1 flex-row items-center gap-1 bg-muted px-2">
      <If when={!sep.first}>
        <Button onPress={() => diff.expand(sep.gap, "down")} class="px-1"><Text>↓</Text></Button>
      </If>
      <If when={!sep.last}>
        <Button onPress={() => diff.expand(sep.gap, "up")} class="px-1"><Text>↑</Text></Button>
      </If>
      <Button onPress={() => diff.expand(sep.gap)} class="flex-1">
        <Text class="text-xs text-muted-foreground">{sep.header ?? `${sep.lines} unchanged lines`}</Text>
      </Button>
    </View>
  )}
  class="flex-1"
/>
```

<a id="keeping-and-reverting-changes"></a>

## 保留和撤销改动

`renderHunkActions` 把应用的操作放在视野中每处改动的右上角，并告诉它这处改动（`DiffHunk`：`index`、`oldStart`、`oldLines`、`newStart`、`newLines`，行号从 0 开始；以及 `file`，补丁中它所在文件的序号）。这些操作调用 ref：`revertHunk(index)` 把这处改动的旧行放回新文本，`acceptHunk(index)` 让它的新行成为旧文本的内容。视图立即显示结果，并用 `onChange({ change })`（`{ oldValue, newValue }`）报告两段文本，由应用把它们设为属性。逐处保留或撤销 AI 的修改就是这样：

```tsx
import { signal, Text, View } from "nsh";
import { Button, DiffView, type DiffViewRef } from "nsh/base";

function Proposal(props: { file: string; current: string; proposed: string; onApply: (text: string) => void }) {
  let diff!: DiffViewRef;
  const current = signal(props.current);
  const proposed = signal(props.proposed);
  return (
    <View class="flex-1">
      <DiffView
        ref={diff}
        oldValue={current()}
        newValue={proposed()}
        language={props.file}
        onChange={({ change: { oldValue, newValue } }) => {
          current.set(oldValue);
          proposed.set(newValue);
          props.onApply(oldValue);
        }}
        renderHunkActions={(hunk) => (
          <View class="flex-row gap-1">
            <Button onPress={() => diff.revertHunk(hunk.index)} class="rounded bg-background px-2 py-0.5 border border-border">
              <Text class="text-xs">Revert</Text>
            </Button>
            <Button onPress={() => diff.acceptHunk(hunk.index)} class="rounded bg-primary px-2 py-0.5">
              <Text class="text-xs text-primary-foreground">Keep</Text>
            </Button>
          </View>
        )}
        class="flex-1"
      />
    </View>
  );
}
```

这里旧文本就是文件现在的内容：保留一处改动就把它应用到文件（`onApply`），撤销它就把它从提议中去掉。显示 `patch` 的视图显示的是文件的片段，它的改动保持原样。

<a id="methods"></a>

## 方法

`ref={diff}` 提供视图的方法（`DiffViewRef`）。返回值的方法（`hunks()`、`stats()`）在 JS 中返回一个 `Promise`，所以要 `await` 它们：`const changes = await diff.hunks()`。要在界面上显示的统计数字，由 `onStatsChange` 在变化时报告。方法收到差异中没有的改动、分隔处或文件时什么也不改变，并在日志中记一条警告，写明方法和那个值。在视图首次布局之前（例如挂载时对 ref 的 effect 里）调用 `goToHunk`、`scrollToFile` 和 `revealLine`，会在视图有了尺寸后直接滚动过去（不带动画）；以最后一次调用为准，`setScrollOffset` 会取消尚未执行的那次。

| 方法 | 说明 |
|---|---|
| `hunks()` | `Promise<DiffHunk[]>`：所有改动，按顺序。 |
| `stats()` | `Promise<DiffStats>`：`{ added, deleted, hunks }`，新增和删除的行数，以及改动的数量。 |
| `goToHunk(index)` | 把第 `index` 处改动滚动到视野中，它的第一行在顶部。 |
| `revealLine(side, line, options?)` | 把一侧第 `line` 行（从 0 开始）滚动到视野中，先展开遮住它的部分（见[显示某一行](#revealing-a-line)）。 |
| `revertHunk(index)` | 把第 `index` 处改动的旧行放回新文本，并报告两段文本（`onChange`）。 |
| `acceptHunk(index)` | 让第 `index` 处改动的新行成为旧文本的内容，并报告两段文本（`onChange`）。 |
| `expand(gap, direction?, lines?)` | 显示分隔行 `gap` 隐藏的行：`"all"`（默认），或者 `lines` 行（默认 20 行），`"up"` 或 `"down"`。 |
| `expandAll()` | 显示所有未改动的行。 |
| `collapseAll()` | 重新折叠未改动的行。 |
| `nextHunk()` | `Promise<number \| null>`：把下一处改动滚动到顶部，并给出它的序号（最后一处之后是第一处）。 |
| `previousHunk()` | `Promise<number \| null>`：把上一处改动滚动到顶部，并给出它的序号（第一处之前是最后一处）。 |
| `currentHunk()` | `Promise<number \| null>`：视图仍停在上次跳转到的改动时就是它，否则是视图顶部的改动，或视野中的第一处。 |
| `selectedLines()` | `Promise<DiffLineRange \| null>`：在行号上选中的行。 |
| `lineInfo(side, line)` | `Promise<DiffLine \| null>`：一侧第 `line` 行（从 0 开始）的行号 `number`，补丁还有它所在文件 `file`；用在 `DiffLineRange` 的两端。超出最后一行时为 `null`。 |
| `setSelectedLines(range)` | 选中一侧的若干行（`null`：不选），不触发 `onLineSelectionChange`。 |
| `selectedText()` | `Promise<string>`：选中各行的文本。 |
| `files()` | `Promise<DiffFile[]>`：补丁中的文件，按顺序，带有各自的统计数字（两段文本时为空）。 |
| `scrollToFile(path)` | 把路径为 `path` 的文件的标题滚动到顶部。 |
| `collapseFile(path)` | 只显示路径为 `path` 的文件的标题。 |
| `expandFile(path)` | 重新显示路径为 `path` 的文件的行。 |
| `toggleFile(path)` | 折叠路径为 `path` 的文件，已折叠时则展开它。 |
| `hunkBounds()` | `Promise<DiffHunkBounds[]>`：每处改动在行中的位置，按顺序（见[概览标尺](#an-overview-ruler)）。 |
| `scrollOffset()` | `Promise<Point>`：行滚动了多远（`x` 为 0）。 |
| `setScrollOffset(offset)` | 立即把行滚动到 `offset.y`（最多滚到行的末尾），就像拖动的滑块跟随指针那样。 |
| `visibleRange()` | `Promise<DiffVisibleRange>`：每侧在视野中的行（见[只装饰视野中的行](#decorating-the-lines-in-view)）。 |

视图停在上次跳转到的改动时，`nextHunk()` 和 `previousHunk()` 从那处改动继续，否则从视图顶部算起，所以靠近末尾、无法滚动到顶部的改动也会被数到。上一处和下一处改动的按钮，以及来自 `onStatsChange` 的统计数字：

```tsx
let diff!: DiffViewRef;
const stats = signal<DiffStats>({ added: 0, deleted: 0, hunks: 0 });

<View class="flex-row items-center gap-2 p-2">
  <Text class="text-sm text-green-600">+{stats().added}</Text>
  <Text class="text-sm text-red-600">−{stats().deleted}</Text>
  <Text class="text-sm text-muted-foreground">{stats().hunks} changes</Text>
  <Button onPress={() => diff.previousHunk()}><Text>Previous</Text></Button>
  <Button onPress={() => diff.nextHunk()}><Text>Next</Text></Button>
</View>
<DiffView ref={diff} oldValue={before()} newValue={after()} onStatsChange={(e) => stats.set(e.stats)} class="flex-1" />
```

<a id="revealing-a-line"></a>

### 显示某一行

`revealLine(side, line, options?)`（Rust 为 `reveal_line(side, line, Some(options))`）把旧文本或新文本的某一行带到视野中，就像应用的查找功能跳到各个匹配处那样。`line` 从 0 开始计数，与装饰的范围相同。`options` 是一个 `DiffRevealOptions`：

- `vertical` 决定这一行在视口中的位置：`"nearest"`（默认）只在这一行没有完整显示时才滚动，并把它带到它越过的那一边；`"start"`、`"center"` 和 `"end"` 把它放在顶部、中间或底部，最多滚到行的尽头。这些值与视图的 `reveal` 相同。
- `animated`（默认 `true`）让滚动带动画，与 `goToHunk` 一样。
- `path` 指明这一行所在的 `patch` 文件（`files()` 给出的 `path`）。这时行号在该文件中计数：第 `n` 行就是编号为 `n + 1` 的那一行。补丁只显示各个 hunk 中的行，所以该文件的其他行不会被显示，没有 `path` 的行也不会。两段文本时不读取 `path`。

这一行按照它布局后的位置放置：折行和它上方的批注都计算在内，它下方的批注不算作这一行的一部分。位于折叠的未改动行中的行会先显示出来：它所在的分隔行从较近的一端展开（第一处改动上方的分隔行向上展开，最后一处改动下方的分隔行向下展开，与按下它们时的展开方向相同），直到这一行连同它之外的 `contextLines` 行都显示出来。补丁中已折叠文件里的行会展开该文件（由 `onFileToggle` 报告）。超出该侧最后一行的行，或补丁中没有显示的行，什么也不改变，并在日志中记一条警告。

```tsx tabs
// 应用的查找：新文本一侧每个匹配所在的行，从 0 开始。
let diff!: DiffViewRef;
const matches = signal<number[]>([]);
const current = signal(0);

function show(index: number) {
  current.set(index);
  diff.revealLine("new", matches()[index], { vertical: "center" });
}

<DiffView ref={diff} oldValue={before()} newValue={after()} class="flex-1" />
```

```rust tabs
use nsh_base::{DiffRevealOptions, DiffSide, DiffView, DiffViewApi};
use nsh_core::prelude::*;

fn show(diff: ComponentRef<DiffView>, line: u32) {
    if let Some(api) = diff.api::<DiffViewApi>() {
        let options = DiffRevealOptions::default().vertical(ScrollAlignment::Center);
        api.reveal_line(DiffSide::New, line, Some(options));
    }
}
```

### 不挂载视图直接统计

`DiffView.stats(oldText, newText, options?)`（Rust 为 `DiffView::stats(old_text, new_text, options)`）返回的 `DiffStats`，与显示这两段文本的视图所报告的一致，无需挂载视图，适合折叠行或变更文件列表里的“+12 −3”。`options.ignoreWhitespace` 与同名属性的含义相同。它在调用线程上同步计算差异。

```tsx
const { added, deleted } = DiffView.stats(before, after, { ignoreWhitespace: true });
```

<a id="an-overview-ruler"></a>

## 概览标尺

`onScroll({ offset, contentSize, size })` 报告行所在的位置，键与[`Scroll`](./scroll.md) 的相同：`offset.y` 是行滚动了多远（行纵向滚动，与视图同宽，两侧各自横向滚动，所以 `offset.x` 为 0），`contentSize` 是所有行合起来的尺寸，`size` 是视口的尺寸。视图完成布局时触发一次，之后其中任何一项变化时再触发：行滚动时、视图改变大小时，以及行的高度变化时（换了文本、`layout` 或 `softWrap`，展开或折叠了一个文件或分隔行，一条批注完成了布局）。`hunkBounds()` 给出每处改动在行中的位置（`DiffHunkBounds`：`{ index, bounds }`，`bounds` 从它第一行的顶部到最后一行的底部，包括其下的批注，横跨整个视图），只包括显示出来的改动：折叠的文件中的改动没有行。`onHunkBoundsChange({ hunkBounds })` 在视图完成布局时给出同一个列表，之后每当某处改动移动了位置或改变了大小时再给出，即使行的总高度没有变化（例如一处改动从一行换到了另一行）：标尺应当根据它绘制标记，而不是在 `onScroll` 中重新读取。`scrollOffset()` 读出行滚动到的位置，`setScrollOffset({ x, y })` 立即把行滚动到 `y`，让拖动的滑块在同一帧里跟随指针。

把它们合起来，就能在视图旁边做一个代码编辑器里那样的概览标尺：每处改动一个标记，一个滑块盖住视野中的行，点击或拖动即可滚动到那里。下面的标尺与视图等高：

```tsx tabs
import { Each, signal, View, type ViewRef } from "nsh";
import { DiffView, type DiffHunkBounds, type DiffViewRef } from "nsh/base";

let diff!: DiffViewRef;
let ruler!: ViewRef;
let rulerTop = 0;
const rows = signal({ y: 0, height: 0, view: 0 });
const marks = signal<DiffHunkBounds[]>([]);
// Points of the rows per point of the ruler.
const scale = () => Math.max(rows().height, 1) / Math.max(rows().view, 1);
// The thumb's middle at the pointer.
const follow = (pageY: number) => diff.setScrollOffset({ x: 0, y: (pageY - rulerTop) * scale() - rows().view / 2 });

<View class="flex-1 flex-row">
  <DiffView
    ref={diff}
    oldValue={before()}
    newValue={after()}
    onScroll={({ offset, contentSize, size }) => rows.set({ y: offset.y, height: contentSize.height, view: size.height })}
    onHunkBoundsChange={({ hunkBounds }) => marks.set(hunkBounds)}
    class="flex-1"
  />
  <View
    ref={ruler}
    class="w-3 bg-muted"
    onStartShouldSetResponder={() => true}
    onResponderGrant={async (e) => {
      const y = e.pageY;
      rulerTop = (await ruler.measure())?.pagePosition.y ?? 0;
      follow(y);
    }}
    onResponderMove={(e) => follow(e.pageY)}
  >
    <Each of={marks()}>
      {(mark) => (
        <View
          class="absolute inset-x-0 bg-amber-500"
          style={{ top: mark().bounds.origin.y / scale(), height: Math.max(mark().bounds.size.height / scale(), 2) }}
        />
      )}
    </Each>
    <View class="absolute inset-x-0 bg-foreground/20" style={{ top: rows().y / scale(), height: rows().view / scale() }} />
  </View>
</View>
```

```rust tabs
use nsh_base::{DiffHunkBounds, DiffView, DiffViewApi, DiffViewEvent, diff_view, theme};
use nsh_core::prelude::*;

fn review(old: SharedString, new: SharedString) -> impl IntoElement {
    let diff = component_ref::<DiffView>();
    let ruler = element_ref();
    let ruler_top = stored(px(0.0));
    // How far the rows are scrolled, their height and the viewport's.
    let rows = signal((px(0.0), px(0.0), px(0.0)));
    let marks = signal(Vec::<DiffHunkBounds>::new());
    // Points of the rows per point of the ruler.
    let scale = move || {
        let (_, height, view) = rows.get();
        height.max(px(1.0)) / view.max(px(1.0))
    };
    // The thumb's middle at the pointer.
    let follow = move |page_y: Points| {
        let view = rows.get_untracked().2;
        let y = (page_y - ruler_top.get()) * scale() - view / 2.0;
        if let Some(api) = diff.api::<DiffViewApi>() {
            api.set_scroll_offset(point(px(0.0), y));
        }
    };
    view()
        .flex_1()
        .flex_row()
        .child(
            diff_view()
                .old_value(old)
                .new_value(new)
                .on_scroll(move |e: &DiffViewEvent| {
                    if let DiffViewEvent::Scroll(offset, content, size) = e {
                        rows.set((offset.y, content.height, size.height));
                    }
                })
                .on_hunk_bounds_change(move |list: &Vec<DiffHunkBounds>| marks.set(list.clone()))
                .component_ref(&diff)
                .flex_1(),
        )
        .child(
            view()
                .element_ref(&ruler)
                .w(px(12.0))
                .bg(move || theme().muted)
                .claim_touches(TouchClaim::on_start())
                .on_responder_grant(move |e: &ResponderEvent| {
                    let y = e.page.y;
                    spawn(async move {
                        ruler_top.replace(ruler.measure().await.map_or(px(0.0), |m| m.page.y));
                        follow(y);
                    });
                })
                .on_responder_move(move |e: &ResponderEvent| follow(e.page.y))
                .child(each(
                    marks,
                    |mark: &DiffHunkBounds| mark.index,
                    move |mark, _| {
                        view()
                            .absolute()
                            .left(px(0.0))
                            .right(px(0.0))
                            .bg(rgb(0xf59e0b))
                            .top(move || mark.get().bounds.origin.y / scale())
                            .h(move || (mark.get().bounds.size.height / scale()).max(px(2.0)))
                    },
                ))
                .child(
                    view()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .bg(move || theme().foreground.opacity(0.2))
                        .top(move || rows.get().0 / scale())
                        .h(move || rows.get().2 / scale()),
                ),
        )
}
```

标记的 `index` 就是该改动在 `hunks()` 中的序号，它的 `oldLines` 和 `newLines` 可以区分新增的改动（没有旧行）和删除的改动（没有新行），用来给标记上色。

<a id="selecting-the-code"></a>

## 选择代码

代码是可选择的文本：在代码上拖动可以跨行选中，双击选中一个单词，三击选中一行，按住 Shift 扩展选区，用平台的复制操作（Cmd+C 或 Ctrl+C；终端里是 Ctrl+Shift+C）复制。并排视图的两侧各自选择，选区停留在开始的那一侧；统一视图的一列是一段文本。行号、`+` / `−` 标记和竖条、分隔行、文件标题以及应用的控件和批注都不进入选区，复制得到的只有代码。开启 `softWrap` 时，换行的一行复制时完整给出，换行处没有换行符，三击会选中它的所有行。在行号上选中行的方式如下文所述，与选择代码互不影响。

虽然只有视野内的行会挂载，全选仍会选中这一侧（或合并视图）的所有行，滚出视野的行也会留在选区里。折叠在分隔行后面的行和已折叠文件里的行不包含在内。在 Web 上，以及放在应用自己的 `selectable` 视图里的 `DiffView` 中，选区只覆盖已挂载的行。

<a id="review-comments"></a>

## 评审评论

行号用来选中一侧的行：点击选中一行，按住 Shift 点击把选区扩展到这一行，用鼠标在行号上拖动选中经过的各行。`onLineSelectionChange` 以 `range` 报告选中的行（`DiffLineRange`：`{ side, start, end }`，行号从 0 开始，没有选中时为 `null`），点击行号还会报告 `onLineNumberPress({ line })`（`{ side, line, number, file }`，补丁中 `file` 是它所在文件在 `files()` 里的序号：回传给 `DiffAnnotation`、`DiffLineRange` 或 `setSelectedLines` 时使用 0 基 `line`；用于展示或对应源文件/补丁行号时使用包含补丁偏移的 1 基 `number`）。开启 `selectLineOnPress` 后，点击代码也会同样选中该行并触发 `onLineNumberPress`，长按仍归文本选择。ref 读取选区（`selectedLines()`、`selectedText()`）并可以设置它。

`annotations` 把应用的内容放在行的下方：每个 `{ id, side, line }` 由 `renderAnnotation` 绘制，横跨所在行的一侧（合并显示时横跨整个视图），高度就是它布局后的高度。它在所在行第一次进入视野或靠近视野时创建，所在行显示期间一直保留，所以其中保存的内容（例如正在写的评论）不会因为视图滚远而丢失；所在行被折叠或被应用移除的批注，会在它的行再次靠近视野时重新创建；`layout` 在分栏和合并之间切换时，每个批注的外层容器与之前一样会重新创建，`renderAnnotation` 返回的内容会在同一个键下重新渲染或移到新的容器，不要依赖批注自身的状态在切换后保留。`renderAddAnnotation` 是应用用来添加批注的控件，显示在指针所在行和最后一个选中行的行号栏右侧；所在行被选中时它拿到选中的各行，否则拿到这一行。

```tsx
type Comment = { id: string; side: "old" | "new"; line: number; text: string };
const comments = signal<Comment[]>([]);
const drafting = signal<DiffLineRange | null>(null);

<DiffView
  oldValue={before()}
  newValue={after()}
  annotations={comments().map(({ id, side, line }) => ({ id, side, line }))}
  renderAnnotation={(a) => (
    <View class="m-2 rounded-md border border-border bg-card p-2">
      <Text class="text-sm">{comments().find((c) => c.id === a.id)?.text}</Text>
    </View>
  )}
  renderAddAnnotation={(range) => (
    <Button onPress={() => drafting.set(range)} class="size-4 items-center justify-center rounded bg-primary">
      <Text class="text-xs text-primary-foreground">+</Text>
    </Button>
  )}
  class="flex-1"
/>
```

<a id="styling-the-parts"></a>

## 部件样式

`class` 和 `style` 设置视图盒子的样式。`classes` 按部件接受 Tailwind 类，`styles` 按部件接受内联样式；部件的类在它自己的默认样式之后应用，因此优先，它的 `styles` 又优先于类。字体用 `fontFamily`、`fontSize` 和 `lineHeight` 设置；和所有文本一样，它随用户的文字大小（`fontScale()`）放大，行和两侧也随之变大。

```tsx
<DiffView
  oldValue={before()}
  newValue={after()}
  language="py"
  fontSize={12}
  lineHeight={18}
  class="flex-1 rounded-lg border border-border"
  classes={{
    gutter: "bg-muted",
    lineAdded: "bg-blue-500/10",
    wordAdded: "bg-blue-500/30",
    indicatorAdded: "bg-blue-500",
    separator: "bg-transparent",
  }}
/>
```

| 部件 | 是什么 | 默认值 |
|---|---|---|
| `side` | 每一侧（并排）或唯一的一列（合并） | 两侧之间一条 `border` 线 |
| `gutter` | 一侧的行号和标记 | |
| `lineNumber` | 每个行号 | 右对齐，`muted-foreground` |
| `lineNumberAdded` | 新增行的行号，在 `lineNumber` 之后应用 | |
| `lineNumberDeleted` | 删除行的行号，在 `lineNumber` 之后应用 | |
| `content` | 一侧的文本，在行号栏旁边 | 文本前后各 8pt |
| `line` | 一侧的每一行 | |
| `lineAdded` | 新增的行，在 `line` 之后应用 | 绿色底色 |
| `lineDeleted` | 删除的行，在 `line` 之后应用 | 红色底色 |
| `filler` | 并排行中另一侧没有对应行时空着的一半 | 淡淡的 `muted` 填充 |
| `wordAdded` | 新增行内改动的单词 | 更深的绿色 |
| `wordDeleted` | 删除行内改动的单词 | 更深的红色 |
| `indicatorAdded` | 新增行的竖条（`"bars"`）或 `+`（`"classic"`） | 绿色，3pt 宽 |
| `indicatorDeleted` | 删除行的竖条或 `−` | 红色，3pt 宽 |
| `separator` | 折叠行的分隔行，或补丁的 hunk 标题 | `muted` 底色上的 `⋯` 和行数 |
| `hunkActions` | 应用在一处改动上的操作所在的盒子 | 改动的右上角 |
| `lineSelected` | 覆盖在选中各行所在一侧的行上 | 主题的选区颜色（与 `Editor` 的选区一致） |
| `annotation` | 一条批注的盒子，在所在行的下方 | 横跨所在行的一侧 |
| `addAnnotation` | 添加控件的盒子，与行号栏同宽、一行高 | 控件在它的右侧 |
| `fileHeader` | 补丁中一个文件的标题 | `secondary` 底色上的路径和行数，下方一条 `border` 线 |

<a id="props"></a>

## 属性

| 属性 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `oldValue` | `.old_value(..)` | `string` | | 旧文本。 |
| `newValue` | `.new_value(..)` | `string` | | 新文本。 |
| `patch` | `.patch(..)` | `string` | | 一个或多个文件的统一 diff，在未设置 `oldValue` 和 `newValue` 时显示。 |
| `language` | `.language(..)` | `string` | 纯文本（补丁：每个文件的语言） | 语言的名称、别名、扩展名或文件名。 |
| `ignoreWhitespace` | `.ignore_whitespace(..)` | `boolean` | `false` | 只有空白不同的行不算改动。 |
| `layout` | `.layout(..)` | `"split" \| "unified"` | `"split"` | 并排或一列。 |
| `inline` | `.inline(..)` | `"wordAlt" \| "word" \| "char" \| "none"` | `"wordAlt"` | 改动行内高亮的内容。 |
| `indicators` | `.indicators(..)` | `"bars" \| "classic" \| "none"` | `"bars"` | 在行号旁如何标记改动的行。 |
| `contextLines` | `.context_lines(..)` | `number` | `3` | 每处改动周围显示的未改动行数。 |
| `expandAll` | `.expand_all(..)` | `boolean` | `false` | 显示所有未改动的行。 |
| `lineNumbers` | `.line_numbers(..)` | `boolean` | `true` | 行号。 |
| `background` | `.background(..)` | `boolean` | `true` | 改动的行带底色。 |
| `fontFamily` | `.font_family(..)` | `string` | 主题的 `font-mono` | 文本的字体。 |
| `fontSize` | `.font_size(..)` | `number` | `13` | 字号，单位为点。 |
| `lineHeight` | `.line_height(..)` | `number` | `20` | 一行的高度，单位为点；在终端里一行就是一个 Cell。 |
| `renderSeparator` | `.render_separator(..)` | `(separator: DiffSeparator) => JSX.Element` | | 绘制折叠行的分隔行。 |
| `renderHunkActions` | `.render_hunk_actions(..)` | `(hunk: DiffHunk) => JSX.Element` | | 应用在每处改动上的操作。 |
| `softWrap` | `.soft_wrap(..)` | `boolean` | `false` | 长行在这一侧的宽度处换行。 |
| `contentInset` | `.content_inset(EdgeInsets { .. })` | `Partial<Edges>` | | 滚动内容中差异行周围的额外留白（例如 `top` 让内容滚到半透明顶栏下方，`bottom` 为底部悬浮控件留白，`left`/`right` 为左右留白）。 |
| `selectLineOnPress` | `.select_line_on_press(..)` | `boolean` | `false` | 点击代码时像点击行号一样选中该行并触发 `onLineNumberPress`（长按仍归文本选择）。 |
| `annotations` | `.annotations(..)` | `DiffAnnotation[]` | `[]` | 放在行下方的应用内容：`{ id, side, line }`。 |
| `renderAnnotation` | `.render_annotation(..)` | `(annotation: DiffAnnotation) => JSX.Element` | | 在所在行的下方绘制一条批注。 |
| `renderAddAnnotation` | `.render_add_annotation(..)` | `(range: DiffLineRange) => JSX.Element` | | 应用用来添加批注的控件，在指针所在行和最后一个选中行旁边。 |
| `renderFileHeader` | `.render_file_header(..)` | `(file: DiffFile) => JSX.Element` | | 绘制补丁中每个文件的标题，高一行。 |
| `decorations` | `.decorations(..)` | `DiffDecoration[]` | `[]` | 应用为任一侧文本设置样式的范围：`{ side, range, path?, class?, style?, token?, lineClass?, lineStyle? }`（[应用自己的高亮](#your-own-highlighting)）。 |
| `highlighting` | `.highlighting(..)` | `boolean` | `true` | 内置的语法高亮；关闭后不解析文本（[应用自己的高亮](#your-own-highlighting)）。 |
| `classes` | `.classes(..)` | `DiffViewClasses` | `{}` | 按部件的 Tailwind 类。 |
| `styles` | `.styles(..)` | `DiffViewStyles` | `{}` | 按部件的内联样式，优先于类。 |
| `class`、`style` | 样式方法 | `string`、`StyleProp<ViewStyle>` | | 视图的盒子。 |

<a id="events"></a>

## 事件

| 事件 | Rust | 说明 |
|---|---|---|
| `onChange` | `.on_change(\|change: &DiffChange\| ..)` | 一处改动被保留或撤销：`{ change }`，现在的两段文本（`{ oldValue, newValue }`）。 |
| `onLineNumberPress` | `.on_line_number_press(\|line: &DiffLine\| ..)` | 行号（或开启 `selectLineOnPress` 时的代码行）被点击：`{ line }`，一个 `{ side, line, number, file }`。 |
| `onLineSelectionChange` | `.on_line_selection_change(\|range: &Option<DiffLineRange>\| ..)` | 选中的行变了：`{ range }`，一个 `{ side, start, end }` 或 `null`。 |
| `onStatsChange` | `.on_stats_change(\|stats: &DiffStats\| ..)` | 统计数字变了：`{ stats }`，一个 `{ added, deleted, hunks }`。视图创建时触发一次，之后每次比较文本得到不同的数字时再触发，用于显示“+8 −8 · 5 处改动”这样的一行。 |
| `onFileToggle` | `.on_file_toggle(\|file: &DiffFile\| ..)` | 补丁中的一个文件被折叠或展开（通过它的标题或 ref）：`{ file }`，现在的 `DiffFile`。 |
| `onScroll` | `.on_scroll(\|e: &DiffViewEvent\| ..)` | 行滚动了，或者行或视口的尺寸变了：`{ offset, contentSize, size }`，与 `Scroll` 的相同（Rust 中为 `DiffViewEvent::Scroll(offset, content_size, size)`）。视图完成布局时触发一次，之后其中任何一项变化时再触发。 |
| `onHunkBoundsChange` | `.on_hunk_bounds_change(\|bounds: &Vec<DiffHunkBounds>\| ..)` | 改动在行中的位置变了：`{ hunkBounds }`，即 `hunkBounds()` 给出的列表。视图完成布局时触发一次，之后每当某处改动移动或改变大小时再触发，无论行的总高度是否变化，用于概览标尺的标记。 |
| `onVisibleRangeChange` | `.on_visible_range_change(\|range: &DiffVisibleRange\| ..)` | 视野中的行变了：`{ visibleRange }`，即 `visibleRange()` 给出的值。视图完成布局时触发一次，之后每当滚动、改变大小或行的变化改变了这些行时再触发，同样的行不会报告两次。 |

<a id="related"></a>

## 相关内容

- [Editor](./editor.md)：代码编辑器，`DiffView` 使用它的语法颜色和语言。
- [TextView](./text-view.md)：Markdown 和 HTML 文档，用于评审周围的文字。
- [`nsh/base`](../modules/nsh-base.md)：其他基础组件。
