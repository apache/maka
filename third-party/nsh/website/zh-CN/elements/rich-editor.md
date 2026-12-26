---
title: RichEditor
description: nsh/base 的富文本编辑器：由应用的 schema 定义的文档、命令、插件、历史、键位、输入规则和 Markdown，按 ProseMirror 的架构构建，状态在 Rust 中。
group: base
demo: el-rich-editor
---

# RichEditor

`RichEditor` 是按 ProseMirror 的架构构建的富文本编辑器。应用用 schema 定义文档由什么组成（段落、标题、列表、提及，以及它需要的任何节点和标记类型），编辑器让每个文档都符合它。修改是归入事务的步骤，所以它们可以撤销、映射位置，并以 JSON 传递；行为来自插件（历史、键位、输入规则、Markdown 快捷方式、应用自己的插件）；命令是工具栏运行和询问的值。编辑器的状态、命令和插件在 Rust 中运行：输入、键位绑定和输入规则从不等待 JS，应用在需要时以 JSON 读取状态。

一个编辑器有两部分：会话（`createRichEditor`），它拥有状态，由应用的代码驱动；视图（`<RichEditor editor={…} />`），它原生地渲染会话，并把平台的输入变成事务。多个视图可以显示同一个会话。

编辑器的内核是 Marijn Haverbeke 的 [ProseMirror](https://prosemirror.net) 的 Rust 移植，扩展层遵循 [Tiptap](https://tiptap.dev)：它们的数据结构、命令和名称都沿用下来，你对它们的了解在这里同样适用。两者都以 MIT 许可发布，移植自它们的部分适用其许可。

```tsx
import { mount } from "nsh";
import { RichEditor, createRichEditor, history, inputRules, keymap, markdown, markdownRules, starterKeymap, baseKeymap, toggleMark } from "nsh/base";
import { Window } from "nsh/desktop";

const editor = createRichEditor({
  content: "# Notes\n\nStart typing…",
  format: "markdown",
  plugins: [
    history(),
    keymap({ "Mod-b": toggleMark("bold"), "Mod-i": toggleMark("italic") }),
    starterKeymap(),
    baseKeymap(),
    inputRules(markdownRules()),
    markdown(),
  ],
});

function App() {
  return <RichEditor editor={editor} class="flex-1" />;
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

省略 `schema` 时编辑器使用起步 schema（`starterSchema()`）；省略 `plugins` 时它得到起步套件（`starterKit()`：起步的输入规则和键位绑定、基础键位绑定和历史）。空的 `plugins` 数组创建一个完全没有插件的编辑器。

`onCompositionChange({ composing })` 在此视图开始输入法组合输入时报告 `true`，结束时报告 `false`，取消也会报告结束。组合中的文本更新保持当前状态。回调执行时，会话的 `composing` 值和已提交文本已经更新，应用可以在组合输入期间保留编辑器视图，在结束时释放它。开始或取消组合输入可以保持文档及其修订号不变；`onChange` 报告文档修改。

输入法正在某个视图中组合输入时，应用修改了组合输入所在的文本（例如聊天输入框的发送按钮调用 `clearContent()` 或 `setContent()`，或 `dispatch` 替换了光标前后的文本），这次组合输入就此结束，与平台文本视图在文本被设置时的行为一致：`onCompositionChange` 报告 `false`，正在组合的文本被丢弃，不会在之后输入到新内容里。输入法已经提交的文本照常在文档中；修改文档其他位置不会打断组合输入。

`onReadonlyInput()` 在用户往不可编辑的编辑器（`editable={false}`、编辑器的 `editable: false` / `setEditable(false)`，或插件的 `editable`）里输入文字时触发，这些文字不会进入文档：硬件键盘输入的字符、软键盘的输入和输入法提交的文字，每次变化触发一次。应用可以用它提示进入编辑，例如阅读视图在用户开始打字时切换到编辑。应用自己插入的文字、删除和粘贴不会报告。键盘替换已输入的词时（自动更正、选候选词）会再触发一次，所以它只表示用户在打字，不能当作字数。

```tsx
<RichEditor editor={editor} editable={false} onReadonlyInput={() => showEditHint()} />
```

## 样式

编辑器以应用的外观绘制文档：`classes` 和 `styles` 设置它的各个部件（`root`、`content`、`caret`、`selection`、`placeholder`、`composition`、`selectedNode`、`bulletMarker`、`orderedMarker`、任务项的 `taskCheckbox` 及其中的 `taskCheckmark`、触摸选区的手柄 `selectionHandle`、`selectionHandleStart`、`selectionHandleEnd`，以及表格的 `selectedCell`、`tableGrip`、`tableResizeHandle`、`tableDropIndicator`），按类型设置节点（`nodes: { heading: "text-2xl font-bold", "heading[level=2]": "text-xl" }`），以及设置标记（`marks: { bold: "font-bold" }`）。节点规格把 `extra.listMarker` 设为 `"bullet"` 或 `"ordered"` 的列表（starter schema 的列表）中，每一项都显示标记：项目符号列表在 `bulletMarker` 部件中按层级显示 `•`、`◦`、`▪`，编号列表在 `orderedMarker` 部件中从列表的 `start` 开始编号，放在列表项之前、列表的缩进中（如浏览器缩进 `ul`，在列表上设置 `pl-6`）。任务项的勾选框是应用自己的方框（`taskCheckbox`，其 `checked:` 类跟随任务项）。给 `taskCheckmark` 部件设置类或样式后，任务完成时方框中显示 `✓`（12 点、粗体，默认 `foreground` 颜色；描边方框上用 `text-primary`，实心方框上用 `text-primary-foreground`）；不设置时方框本身不绘制任何内容。

```tsx
<RichEditor
  editor={editor}
  classes={{
    nodes: { heading: "text-2xl font-bold", bulletList: "pl-6", codeBlock: "font-mono bg-muted p-3 rounded-md" },
    marks: { bold: "font-bold", italic: "italic", code: "font-mono bg-muted" },
    bulletMarker: "text-muted-foreground",
    orderedMarker: "text-muted-foreground",
  }}
/>
```

`content` 部件是编辑器滚动视图中文档的盒子：它的内边距（`content: "px-6 py-5"`）就是文本周围的留白，滚动条贴着编辑器自己的边缘。拖动选择越过编辑器的上下边缘时，文档随之滚动，指针越远滚得越快。

### 尺寸

编辑器的尺寸如同 `height: auto` 的块：不设高度时，它的高度是文档按其宽度排版后的高度加上内边距，并随每次编辑增高或变矮。`maxHeight`（`max-h-*`）让它停在该高度，此后文档在其中滚动，并保持光标可见，与多行 `Input` 一样；`minHeight`（`min-h-*`）让它至少有该高度。编辑器周围的滚动视图同样会保持光标可见，所以放在 `Scroll` 中、不设高度的编辑器会随输入位置增高并保持该行可见。设置高度或弹性尺寸（`h-*`、`flex-1`）时，它是一个固定的盒子，文档在其中滚动。聊天输入框就是设置了 `maxHeight`、不设高度的编辑器：

```tsx
<RichEditor editor={editor} class="max-h-40 px-3 py-2" />
```

`onContentSizeChange={({ contentSize }) => …}` 与 `Input` 的同名事件一样，在已排版文档的尺寸变化时报告，每帧最多一次。`contentSize` 是完整内容流的尺寸，单位为点，包含视口外的块，不含 `content` 部件的内边距，且独立于固定的视口高度。滚动不会触发该事件，滚动偏移请用 `onScroll`。

### 滚动

使用 `onScroll={({ offset, contentSize, size }) => …}` 跟踪阅读位置。首次排版完成后会触发一次，此后滚动偏移、可滚动内容尺寸或视口尺寸变化也会触发。三者的单位都是点。`offset.x` 为零。`contentSize` 包含 `content` 部件的内边距，至少与视口一样大。

| Ref 方法 | 用途 |
| --- | --- |
| `scrollOffset()` | 异步返回当前偏移。保存这个值，之后就能恢复阅读位置。 |
| `setScrollOffset(offset)` | 立即滚动到偏移的 `y` 坐标，超出时取可滚动范围内的最近值。 |
| `scrollToPosition(pos, options?)` | 滚动到 ProseMirror 文档位置，同时保留选区。`block` 控制块或文本行的对齐方式，可取 `"start"`、`"center"`、`"end"` 或 `"nearest"`（默认）。 |

`scrollToPosition` 默认带动画。在选项中设置 `animated: false` 即可立即滚动。长文档中的块即使尚未排版，也可以滚动到其中的位置。

编辑器框变矮时（软件键盘顶起页面、窗口被缩小等），如果光标之前就在可视区域内，编辑器会滚动以保持光标可见，像多行 `Input` 一样；光标本来就在视野之外（用户滚去了别处）时，尺寸变化不会把视图拉回光标。

### 触摸选区

在 iOS 和 Android 上，编辑器像平台自己的文本视图一样选择文本。长按选中手指下的词，之后移动手指按整词扩展选区；在空白处长按则放置光标。双击选中一个词，三击选中整段。触摸产生的选区两端各有一个手柄（`selectionHandle`，主题 `primary` 色的圆点；在 iOS 上圆点连着一条同色的竖线，沿那一端所在的行），手指拖动手柄即可移动那一端。手指抬起时，系统编辑菜单在选区上方打开，提供剪切、拷贝、粘贴和全选；点按选区会再次打开它，点按光标则打开粘贴和全选。菜单只提供适用的操作：全部选中后不再提供全选，只读编辑器只提供拷贝和全选。每个操作都是编辑器的事务，因此工具栏的 `isActive` 跟随选区，`toggleMark` 作用于它，撤销可以撤回剪切或粘贴。在 iOS 17 及更高版本上，键盘的触控板（按住空格键，或在 iPad 的键盘上用两指）像在文本视图中一样移动光标：沿着一行移动，也能移到上一行或下一行，并滚动以让光标保持可见。点按、键盘、输入法和鼠标的选择方式不变。

### 键盘上方的工具栏

`inputAccessoryViewID`（Rust 中为 `.input_accessory(id)`）在编辑器获得焦点时，把 `nativeID` 为该值的 [`InputAccessoryView`](../docs/forms-and-keyboard.md#键盘上方的工具栏inputaccessoryview) 显示在键盘顶部，与 `Input` 的 `ios={{ inputAccessoryViewID }}` 一样：它随键盘出现和消失，并由原生跟随键盘移动。其中的格式按钮作用于会话，焦点仍留在编辑器中：

```tsx
import { Text, View } from "nsh";
import { Button, RichEditor, command } from "nsh/base";
import { InputAccessoryView } from "nsh/mobile";

<RichEditor editor={editor} inputAccessoryViewID="format" />
<InputAccessoryView nativeID="format">
  <View style={{ flexDirection: "row", padding: 8, gap: 8 }}>
    <Button onPress={() => editor.run(command("toggleBold"))}>
      <Text>Bold</Text>
    </Button>
    <Button onPress={() => editor.blur()}>
      <Text>Done</Text>
    </Button>
  </View>
</InputAccessoryView>
```

输入附件视图是 iOS 的功能，其他平台上编辑器不显示它。

### 自动更正与自动大写

`autoCorrect` 和 `autoCapitalize`（Rust 中为 `.auto_correct(true)`、`.auto_capitalize(AutoCapitalize::Sentences)`）就是 [`Input`](./input.md) 的同名属性，设置在编辑器用来输入的输入框上。两者默认关闭，因为文档里可能有代码和标识符。编辑正文（笔记、消息）时把它们打开：

```tsx
<RichEditor editor={editor} autoCorrect autoCapitalize="sentences" />
```

打开 `autoCorrect` 后，键盘像在 `Input` 中一样更正输入的内容，软键盘显示候选词；键盘替换的词在文档中也被替换。`autoCapitalize` 可取 `"none"`、`"sentences"`、`"words"` 或 `"characters"`；取 `"sentences"` 时，软键盘在每句话和每个新块的开头使用大写。被更正的单词保留原有格式：粗体单词仍是粗体。代码块中的文本总是按原样输入。

### 气泡菜单

`bubbleMenu` 即 Tiptap 的气泡菜单：应用的内容显示在选区旁，默认在其上方（`bubbleMenuPlacement`，没有空间时翻到另一侧），相距 `bubbleMenuOffset` 点（8），位于一个随文本滚动的浮层中。应用在希望显示它时传入，依据会话的状态：

```tsx
const revision = signal(editor.revision);
editor.on("revision", ({ revision: r }) => revision.set(r));
const inLink = () => (revision(), editor.isActive("link"));

<RichEditor
  editor={editor}
  bubbleMenu={inLink() ? <LinkMenu href={editor.getAttributes("link").href} /> : undefined}
  bubbleMenuPlacement="bottom"
/>
```

链接菜单用 `chain([extendMarkRange("link"), command("setLink", { href })])` 编辑光标所在的链接，用同样的 `extendMarkRange` 之后的 `command("unsetLink")` 移除它。

`contentLayer` 是应用自己铺在文档上的一层，位于滚动的内容框之内：它里面的内容与文字在同一帧一起移动。它的子元素按内容框的点来摆放，`editor.nodeRect(pos)`（从 `pos` 开始的块的框）和 `editor.coordsAtPos(pos)` 用的就是这套坐标：块边距里的手柄、节点旁的标记。这一层本身不接收按压，它的子元素接收。位置正好落在软换行处时，`editor.coordsAtPos(pos, -1)` 给出上一行的行尾，`editor.coordsAtPos(pos)` 给出下一行的行首，与 ProseMirror 的 `side` 参数相同。

```tsx
const box = editor.nodeRect(blockStart);

<RichEditor
  editor={editor}
  contentLayer={box ? <Handle style={{ position: "absolute", left: box.x - 28, top: box.y }} /> : undefined}
/>
```

### 复制和粘贴

复制或剪切时，选区以两种形式放到剪贴板上，和 ProseMirror 一样：纯文本（启用 `markdown` 扩展的 `copyAsMarkdown` 时为
Markdown），以及按 schema 的 `renderHTML` 写出的 HTML，邮件、文档和其他编辑器粘贴时会保留格式。HTML 上标记了复制的切片
（`data-pm-slice`），所以粘贴回 `RichEditor` 时得到同样的节点：提及等行内节点保留，列表项的一部分仍是列表项的一部分，空格
也保留。其他来源的 HTML 按 schema 的解析规则读取。剪贴板里只有纯文字时，粘贴的文字和打字一样，带上没选中文字时打开或关掉的格式
（比如粘贴前刚点了工具栏的粗体），没有这样的格式时用插入处的格式；带格式的内容保留自己的格式。Rust 插件可以用
`transform_copied` 修改复制的内容。

### 粘贴和拖入的文件

文件交给应用，由应用决定它们变成什么（图片节点、附件、指向上传副本的链接）；编辑器不为它们插入任何内容，选区保持不变，应用在选区处插入自己生成的内容。粘贴图片或在文件管理器中复制的文件时调用 `onPasteFiles`，参数为 `{ paste: { files, tooLarge, uris, text, html } }`：`files` 是带字节的图片（`{ name, mime, data }`），`uris` 是被复制文件的 `file:` URL，`text` 和 `html` 是随文件一起复制的文字（从 Office 复制时会同时带上选区截图和文字），应用可改为插入文字。在原生平台上，收到事件的应用可以读取这些 URL 对应的文件，范围与粘贴到 `Input` 时相同。`pasteMaxSize` 指定读取每个文件的字节上限。超过上限的文件以 `{ name, mime, size }` 列在 `tooLarge` 中，即使所有文件都超过了上限。在桌面平台上，从其他应用拖到编辑器上的文件或网页链接调用它的 `onFileDrop`，参数为 `{ uris, mimeTypes, links }`，与[视图的文件拖放](./view.md#桌面文件拖放)相同；`onFileDragEnter` / `onFileDragLeave` 跟随拖动，可用于显示「松开以添加附件」之类的提示。没有 `onFileDrop` 时，拖入的文件和链接交给外层监听的视图。

从其他应用或其他视图拖到编辑器上的文字插在松手的位置：光标移到那里，文字像粘贴一样插入（拖动带 HTML 时一并使用，经过 `transformPasted` 和 `handlePaste`），算一步撤销。目前 iOS 会派发文字拖放；桌面平台和 Android 上文字拖动仍由平台处理。

```tsx
<RichEditor
  editor={editor}
  onPasteFiles={({ paste }) => attach(paste.files)}
  onFileDrop={({ uris, mimeTypes, links }) => attachFiles(uris, mimeTypes, links)}
/>
```

选区滚动进可视区域时（输入、移动光标、`scrollIntoView` 命令），编辑器与边缘保留 `scrollMargin` 的距离，与 ProseMirror 的 `scrollMargin` 相同：一个数字表示四边相同，或 `{ top, right, bottom, left }`。编辑器顶部浮着工具栏时，用 `scrollMargin={{ top: 58 }}` 让光标不被遮挡；布局不变。默认 0。

## Schema

`defineSchema(spec)` 读取 ProseMirror 形式的 schema，并在出错时抛出错误说明哪里不对。节点类型声明它们的 `content`（内容表达式：`"inline*"`、`"paragraph+"`、`"(heading | paragraph) block*"`）、`group`、是否为 `inline` 或 `atom`、允许的 `marks`，以及带默认值和校验（`"string"`、`"number"`、`"boolean"`）的 `attrs`。第一个块类型是默认类型：回车创建的、填充必需内容的类型。spec 中其他的键作为类型的附加数据保留，供构建在编辑器之上的框架使用。

```tsx
import { createRichEditor, defineSchema } from "nsh/base";

const schema = defineSchema({
  nodes: {
    doc: { content: "block+" },
    paragraph: { content: "inline*", group: "block" },
    mention: { group: "inline", inline: true, atom: true, attrs: { id: {}, label: { default: "" } } },
    text: { group: "inline" },
  },
  marks: { bold: {}, link: { attrs: { href: {} }, inclusive: false } },
});

const editor = createRichEditor({ schema, doc: schema.parse("Hello") });
```

`RichSchema` 读写文档：`parse(content, format?)`（默认纯文本，也可以是 `"markdown"`、`"html"` 或 JSON）、`parseMarkdown(markdown)`、`serialize(doc, format?)`（默认 Markdown，也可以是 `"text"`、`"html"`、`"json"`）以及 `check(doc)`，它返回填好属性默认值的文档。`nodes`、`marks` 和 `topNode` 列出它的类型。Markdown 对应起步 schema 的名称（`paragraph`、`heading`、`blockquote`、`codeBlock`、`bulletList`、`orderedList`、`listItem`、`bold`、`italic`、`code`、`link`、`strike`）。

粗体和斜体可以从同一处开始，在不同位置结束。例如，`**_重要_：请保存**` 导出为 Markdown 再导入后，整句仍为粗体，只有“重要”两个字同时为斜体。

导出 Markdown 时，文字首尾的 Unicode 空格会移到粗体、斜体和删除线标记外。例如，`**&#160;计划**` 会导出为一个不换行空格，后面紧跟 `**计划**`。

导入 `[https://example.org](/guide "Guide")` 时，链接显示 `https://example.org`，跳转地址是 `/guide`，标题是 `Guide`。
链接文字或图片替代文字中的网址（例如 `https://example.org/file_name`）在导出 Markdown 再导入后保持原样。
引用式链接和图片可以使用文档中任意位置的定义。导出 Markdown 时，目标地址和可选标题会写在链接或图片旁边。
RichEditor 会将链接文字、图片替代文字、地址和标题中的回车和换行分别导出为 `&#13;` 和 `&#10;`。这样即使文字中有空行，重新导入时也能保留完整的链接和图片。
地址中含有空格、制表符或其他 ASCII 控制字符时，RichEditor 会用尖括号括住地址。
如果链接或图片的地址或标题里含有 `&copy;` 这六个字符，RichEditor 会将它们导出为 `\&copy;`，再次导入时保留原文。

取消链接后，将文档导出为 Markdown 再导入，原来的网址或邮箱仍是普通文本。
例如，RichEditor 会将纯文本 `https://example.org` 写成 `https\://example.org`，也会转义 `www.example.org` 中的第一个点和邮箱地址中的 `@`。

导出 Markdown 再导入时，段落会保留行首和行尾的空格与制表符。例如，`# 计划` 前面有一个空格时，RichEditor 会将这行文字写成 `&#32;# 计划`，再次导入后仍是普通段落。
软换行前有多个空格时，RichEditor 会将最后一个空格写成 `&#32;`，避免软换行变成硬换行。

导出 Markdown 再导入时，标题会保留首尾的空格和制表符。例如，`## &#32;# 计划&#9;` 会保留 `# 计划` 前的空格和末尾的制表符。

多行标题导出为 Markdown 后再导入，各行仍属于同一个标题。RichEditor 可以在一级、二级标题下方分别加上 `===` 和 `---`，保留行间的硬换行。
如果直接换行会拆开标题或丢失空格，RichEditor 会用 `&#13;` 或 `&#10;` 保留换行。标题末尾的硬换行，以及三至六级标题中的硬换行，导入后会变成文本中的换行符。

列表项可以用标题、引用、代码块或子列表开头。导出为 Markdown 再导入后，这些内容仍在原来的列表项中。

相邻的列表导出为 Markdown 后再导入，仍各自独立。有序列表会保留各自的起始编号。
例如，RichEditor 可以用 `1.` 开始第一组列表，用 `5)` 开始第二组。

导出 Markdown 时，RichEditor 会把代码块语言标识里的反引号和 ASCII 空白字符写成字符引用。
例如，`Objective C` 会写成 `Objective&#32;C`，反引号会写成 `&#96;`。
再次导入时，语言标识保持完整，代码正文也保持原样。

## 命令

命令是一个值：`toggleMark("bold")` 创建一个对象，应用可以保存它、绑定到按键、传给编辑器。`editor.run(command)` 运行它并返回是否生效；`editor.can(command)` 只询问而不做任何修改，工具栏用它决定按钮是否可用。修改被拒绝时（例如超出[字数上限](#链接字数统计与建议)），`run` 和 `insertContent` 也返回 `false`。设置了 `dispatchTransaction` 时，即使处理函数丢弃了修改，它们也返回 `true`。`editor.isActive(name, attrs?)` 判断某个标记或节点在选区处是否生效（`isActive("heading", { level: 2 })`）。

| 命令 | 作用 |
| --- | --- |
| `toggleMark(name, attrs?)` | 给选区加上标记，已有时去掉；在光标处作用于接下来输入的文字 |
| `setMark(name, attrs?)` / `unsetMark(name)` | 加上或去掉标记 |
| `setBlockType(name, attrs?)` | 把选中的文本块变成某个类型（`setBlockType("heading", { level: 2 })`） |
| `wrapIn(name, attrs?)` / `lift()` | 用一个节点包裹选中的块（引用）/ 把它们提出父节点 |
| `wrapInList(name, attrs?)` | 用列表包裹选中的块 |
| `splitListItem(name)` / `sinkListItem(name)` / `liftListItem(name)` | 拆分、缩进或减少缩进列表项 |
| `undo()` / `redo()` | 撤销或重做修改（需要 `history()`） |
| `selectAll()`、`setTextSelection(anchor, head?)`、`setNodeSelection(pos)` | 选择 |
| `insertText(text)`、`insertContent(content, format?)` | 在选区处插入文字或内容 |
| `setNodeAttribute(pos, attr, value)` | 设置某位置节点的属性，作为一次可撤销的修改 |
| `command(name)` | 按名称取无参数的命令：`"splitBlock"`、`"joinBackward"`、`"exitCode"`、`"newlineInCode"`、`"selectParentNode"`…… |
| `chain(commands)` | 依次运行命令，合成一个事务（一个撤销步骤）；所有命令都生效时才生效 |
| `first(commands)` | 运行第一个生效的命令 |

```tsx
editor.run(chain([setBlockType("heading", { level: 1 }), toggleMark("bold")]));
const canIndent = editor.can(sinkListItem("listItem"));
```

## 会话

`createRichEditor(options)` 返回一个 `RichEditorSession`，即 `RichEditor` 显示的对象（`editor={…}`）：

| 成员 | 含义 |
| --- | --- |
| `state`、`doc`、`selection` | 以 JSON 表示的状态、文档和选区，读取时生成 |
| `revision` | 状态已应用的事务数 |
| `isEmpty`、`undoDepth`、`redoDepth`、`composing` | 界面显示的编辑器信息 |
| `setContent(content, format?)` | 替换文档，作为一次可撤销的修改 |
| `insertContent(content, format?)` | 在选区处插入内容，返回是否插入 |
| `pasteHTML(html)`、`pasteText(text)` | 像粘贴一样把 HTML 或纯文本放到选区处；返回是否粘贴了内容 |
| `getJSON()`、`getHTML()`、`getMarkdown()`、`getText()`、`textBetween(from?, to?, separator?)` | 某种格式的文档 |
| `dispatch(tr)` | 应用以 JSON 给出的事务（其步骤基于当前文档） |
| `on(event, listener)` | 每次发生 `event` 后，在 JS 的下一轮以它的数据调用 `listener`：`revision`（`{ revision }`，每次修改之后，无论来自何处）、`update`、`selectionUpdate`、`transaction`、`focus`、`blur`、`delete`。返回一个停止监听的函数；在组件渲染期间添加的监听器随组件一起停止 |
| `focus()`、`blur()` | 把键盘焦点移到显示编辑器的视图，或从中移开 |

`insertContent` 收到文本、Markdown 或 JSON 时，内容会在边缘打开并适配插入位置：光标位于文本中时，一个段落会拼接进光标前后的文本；列表、表格等无法内联放入的结构仍作为块插入。HTML 字符串遵循 Tiptap 的 `insertContent`：裸文本或内联标记拼进文本，显式的块元素作为块插入。块落在只放得下内联内容的地方、而外面那层节点一劈开就得给它两半补上缺的内容时（`details` 就是这样：标题行只放得下字），块会放到那个节点后面：折叠还是一个折叠，块排在它旁边。

位置的计算与 ProseMirror 相同：文本按 UTF-16 码元计数，叶子节点计为一，有内容的节点计其两个边界。需要在编辑后仍然有效的东西，在节点属性或标记中保存一个 id。位置查询（`resolve(pos)`、`nodeAt(pos)`、`coordsAtPos(pos)`、`findParentNode(name, pos)` 等）在位置超出文档（`0` 到 `doc.content.size`）时抛出 `RangeError`，与 ProseMirror 的 `resolve` 相同；那里没有东西时回答 `null`（`nodeAt` 在节点末尾，`coordsAtPos` 在没有视图显示编辑器时）。`run` 和 `can` 遇到编辑器不认识的命令、节点或标记类型时抛出 `TypeError`。

### 接管事务

`editor.dispatchTransaction = (tr) => { … }` 让应用自己提交每个事务：处理函数以 JSON 收到每个事务，用 `editor.applyTransaction(tr)` 提交，或者丢弃它。协作、日志和需要通过应用检查的事务会用到它；设为 `null` 把提交交还给编辑器。处理函数在 JS 的下一轮收到输入产生的事务，文档在它提交时改变。

## 扩展

扩展即 Tiptap 的扩展：每个扩展一并带来它的节点或标记类型、按键绑定、输入规则与粘贴规则、插件和具名命令；由扩展创建的编辑器从中得到 schema、键位、规则和命令表。内置扩展是与 Tiptap 同名的类，可直接使用，也可配置：

```tsx
import { RichEditor, StarterKit, Underline, command, createRichEditor } from "nsh/base";

const editor = createRichEditor({
  extensions: [StarterKit.configure({ heading: { levels: [1, 2, 3] }, codeBlock: false })],
  content: "Hello",
  editable: true,
});

editor.run(command("toggleHeading", { level: 2 }));
editor.run(command("toggleBold"));
```

`StarterKit` 包含 `Document`、`Paragraph`、文本节点、`Heading`、`Blockquote`、`BulletList`、`OrderedList`、`ListItem`、`TaskList`、`TaskItem`、`CodeBlock`、`CodeBlockHighlight`、`HardBreak`、`HorizontalRule`、`RichImage`（Tiptap 的 `Image`）、`Bold`、`Italic`、`Strike`、`Code`、`Underline`、`RichLink`（Tiptap 的 `Link`）、`Highlight`、`Subscript`、`Superscript`、`RichTextStyle`（Tiptap 的 `TextStyle`）、`TextAlign`、`History`、`TrailingNode`、`Typography` 和 `ListKeymap`。以某个扩展命名的选项设为 `false` 即不包含它，设为对象则配置它（`heading: { levels }`、`history: { depth }`、`textAlign: { types }`、`codeBlock: { enableTabIndentation }`、`image: { inline }`）。每个类的 `configure(options)` 与 `extend({...})` 生成 `RichExtension`，它有 `name`、`type`、`priority` 和 `options`。每个编辑器还带有核心键位（Enter、Backspace、Delete、全选）。

图片是块，与 Tiptap 相同：`<p>a</p><img src="a.png"><p>b</p>` 里的图片留在两个段落之间。JSON、HTML 和 Markdown 里写在段落中间的图片会把段落分开，读成图片前的文字、图片和图片后的文字；带链接的图片会失去链接。`RichImage.configure({ inline: true })` 或 `StarterKit.configure({ image: { inline: true } })` 让图片和周围的文字在同一段里。Rust 里是 `kit::image().configure(json!({ "inline": true }))`。

写明语言的代码块（` ```rust `、`toggleCodeBlock({ language: "rust" })`）会按 `TextView` 给围栏代码着色的方式着色，语法库和配色都相同：这由 `CodeBlockHighlight` 负责，相当于 Tiptap 的 `CodeBlockLowlight`，只是不用传入高亮器。`StarterKit.configure({ codeBlockHighlight: false })` 让代码不着色。在长代码块里打字不用等着色：颜色在引擎线程之外算出，稍后显示。Web 上语法库在第一次需要时从页面下载一次，与 `TextView` 共用，不在首屏下载里。没有开启平台的 feature `highlight` 时，代码不着色。代码块的 `language` 认得 highlight.js 和 lowlight 用的语言名（`objectivec`、`plist`、`shellsession` 等），整段围栏信息按第一个词取语言（`ts title="a.ts"`、`rust,ignore`），从其他编辑器迁移来的文档也能保持着色。

没写语言的代码块不着色，除非扩展替它指定一种语言。`defaultLanguage`（Tiptap 的同名选项）给所有这样的代码块指定语言：`CodeBlockHighlight.configure({ defaultLanguage: "rust" })`，或 `StarterKit.configure({ codeBlockHighlight: { defaultLanguage: "rust" } })`。这个语言只用于着色，不写进文档，协作者和保存的内容都看不到变化。

Rust 里是 `kit::code_block_highlight()`，包含在 `kit::starter_kit()` 和 `starter::plugins` 里。`kit::code_block_highlight_with(options)` 还接受 `CodeBlockHighlightOptions`：`default_language`，以及 `detect_language`（`Arc<dyn Fn(&str) -> Option<String> + Send + Sync>`），即应用自己按代码内容猜代码块的语言，相当于 Tiptap 的 `CodeBlockLowlight` 在没设 `defaultLanguage` 时做的自动识别。优先级依次是代码块自己的 `language`、`detect_language`、`default_language`；都没有给出语言时，代码块不着色。没写语言的代码块每次代码变化时调用一次 `detect_language`，在引擎线程上执行，所以要保持很快。它只在 Rust 里提供：内置扩展的 TSX 选项里如果放函数，打字时就要执行 JS。

```rust
let mut options = CodeBlockHighlightOptions::default();
options.detect_language = Some(Arc::new(|code: &str| {
    code.trim_start().starts_with("fn ").then(|| "rust".to_owned())
}));
let highlight = kit::code_block_highlight_with(options);
```

每个扩展都加入 Tiptap 的命令，由 `command(name, args)` 运行：`toggleBold`、`setItalic`、`unsetStrike`、`toggleHeading({ level })`、`setParagraph`、`toggleBlockquote`、`toggleBulletList`、`toggleOrderedList`、`toggleTaskList`、`toggleCodeBlock({ language })`、`setHardBreak`、`setHorizontalRule`、`setImage({ src })`、`toggleHighlight({ color })`、`setTextAlign("center")`、`unsetTextAlign`，以及下文的链接、字数统计与建议命令。图片的 `src` 与 `Image` 接受的相同（URL、文件路径或 `file:` URL、`data:` URI）；不设 `width` 和 `height` 时按原始尺寸显示，只设其一时按该边和图片的宽高比显示。`classes.nodes.image` 限制了它的大小时（`"max-h-24"`、`"max-w-40"`），图片按宽高比缩小到放得下。

列表切换作用于整个列表，如同文字处理软件的列表按钮：在项目符号列表中执行 `toggleOrderedList` 会把它的每一层（包括嵌套列表）都改为编号列表，而列表自身的切换会把选中的块从它们所在的每一层列表中移出。

`extensions` 中的顺序是同优先级扩展之间的次序：排在后面的扩展先处理按键；其余情况由 `priority`（默认 100）排序。使用 `extensions` 时，编辑器的 `plugins` 排在扩展的插件之后。

### 应用的扩展

`defineExtension` 创建扩展。它的函数在用它创建编辑器时以扩展的选项运行一次，返回数据：即上文工厂函数生成的命令、规则与插件。

```tsx
import { StarterKit, command, createRichEditor, defineExtension, insertText, textRule } from "nsh/base";

const Signature = defineExtension({
  name: "signature",
  priority: 200,
  addOptions: () => ({ text: "— Sent from NSH" }),
  addCommands: (options) => ({ insertSignature: insertText(options.text) }),
  addKeyboardShortcuts: () => ({ "Mod-Alt-s": command("insertSignature") }),
  addInputRules: () => [textRule("\\(sig\\)$", "✍")],
});

const editor = createRichEditor({ extensions: [StarterKit, Signature.configure({ text: "Best, Ana" })] });
```

`node` 或 `mark`（`defineSchema` 的写法）使它成为节点或标记扩展；`addGlobalAttributes` 为其他类型添加属性；`addProseMirrorPlugins` 返回插件，包括 `RichEditorPlugin`；`addPasteRules` 返回作用于粘贴文本的 `textRule` 与 `markRule` 规则。内置类的 `extend({...})` 替换所给的部分：`Underline.extend({ addKeyboardShortcuts: () => ({ "Mod-Alt-u": toggleMark("underline") }) })`。

### 节点视图

`addNodeView` 返回一个组件，由它渲染该扩展节点类型的每个节点：正文里的股票标签、段落之间的卡片、@ 提及、嵌入内容。节点类型必须是原子节点（`atom: true` 或叶子节点）：方向键移到它时先把它作为节点选中，再按一次才越过它，与 ProseMirror 和 Tiptap 相同（`selectable: false` 的节点，如 @ 提及，被当作一个字符跳过），Backspace 删除它。有内容的节点会被拒绝。

```tsx
import { RichEditor, StarterKit, createRichEditor, defineExtension, type RichNodeViewProps } from "nsh/base";

function StockTag(props: RichNodeViewProps) {
  return (
    <View class={props.selected ? "rounded border border-primary px-1" : "rounded border border-transparent px-1"}>
      <Text>{`$${props.node.attrs.symbol}`}</Text>
    </View>
  );
}

const Stock = defineExtension({
  name: "stock",
  node: { group: "inline", inline: true, atom: true, attrs: { symbol: { default: "AAPL" } } },
  addNodeView: () => StockTag,
});

const editor = createRichEditor({ extensions: [StarterKit, Stock] });
```

组件对每个节点只运行一次。它的 props 跟随节点：在 JSX 或 effect 中读取时，节点的属性或选中状态变化，`node`（`{ type, attrs, textContent }`）与 `selected` 就地更新；在节点前后输入不会调用组件。`editor` 是节点所在的编辑器，`extension` 是 `{ name, options }`。`getPos()` 返回节点当前的起始位置（节点删除后为 `null`）；`updateAttributes(attrs)` 设置部分属性，`deleteNode()` 删除节点，两者都是经由编辑器（及其 `dispatchTransaction`）的一次可撤销修改。

按在视图自身的区域上会选中它的节点，并让编辑器获得焦点，行内视图和块级视图都是如此（ProseMirror 点击原子节点也会选中它）；按住 Shift 时改为扩展选区，按住 Mod 时与在文字上按下的效果相同。视图里的控件（`Button`、`Link`）照常处理自己的按下，选区保持不变。

应用的 crate 通过其 UI 集注册用 Rust 编写的扩展，JS 按名称取用：

```rust
use nsh_base::rich_editor::extensions::{Extension, RichExtensionRegistry};

#[native_module("app/native")]
fn native(registry: &mut Registry) {
    registry.rich_extension("mention", || Extension::new("mention") /* .add_plugins(...) */);
}
```

```tsx
const editor = createRichEditor({ extensions: [StarterKit, richExtension("mention", { char: "@" })] });
```

`richExtension(name, options)` 也按名称找到每个内置扩展（`"text"`、`"bold"` 等）。

## 插件

| 工厂函数 | 添加的内容 |
| --- | --- |
| `history({ depth?, newGroupDelay? })` | 撤销历史；`newGroupDelay` 毫秒（500）内的修改一起撤销 |
| `keymap(bindings)` | 按键名绑定命令：`"Mod-b"`（Apple 平台上为 Cmd，其他平台为 Ctrl）、`"Shift-Enter"`、`"Alt-ArrowUp"` |
| `baseKeymap()` | 回车、退格、删除、全选和平台的文本编辑按键 |
| `starterKeymap()` | 起步 schema 的键位：标记、标题、列表、代码块、硬换行 |
| `inputRules(rules)` | 光标前输入的文字匹配某条规则时变成规则生成的内容；紧接着按退格撤销它 |
| `markdown(options?)` | 边输入边转换的 Markdown、Markdown 粘贴和 Markdown 复制（`blockRules`、`inlineRules`、`paste`、`copyAsMarkdown`） |
| `starterKit()` | 起步的输入规则和键位、基础键位和历史 |

插件在列表中的位置就是它的优先级：列表中靠前的键位和输入规则先处理按键或文字。输入规则来自 `markdownRules()`（标题、引用、列表、代码围栏、分隔线、常用标记）、`typographyRules()`（智能引号、省略号、破折号）、`textRule(match, replacement)`、`markRule(match, mark)`、`wrappingRule(match, node)` 和 `textblockRule(match, node)`。规则的 `match` 是以 `$` 结尾的正则表达式，与光标前的文字匹配。

### 应用的插件

`new RichEditorPlugin(key)` 创建一个行为由应用决定的插件，用链式调用设置：

```tsx
import { RichEditorPlugin, createRichEditor, starterKit } from "nsh/base";

const suggestions = new RichEditorPlugin("suggestions")
  .captureKeys(["ArrowUp", "ArrowDown", "Enter", "Escape"], (key) => moveSuggestion(key))
  .filterTransaction((tr) => tr.meta?.locked !== true)
  .appendTransaction((trs, state) => null);

const editor = createRichEditor({ plugins: [starterKit(), suggestions] });

// 建议列表打开时，这些按键归列表处理。
suggestions.capturing = true;
editor.setDecorations("suggestions", [{ from: 5, to: 9, kind: "inline", attrs: { class: "bg-accent" } }]);
```

- `captureKeys(keys, handler)`：`capturing` 为 true 时，编辑器消费这些按键，并随即告诉 `handler` 按下的是哪一个；键盘响应与没有插件时一样快。handler 返回 `false` 时把按键交回（对应 ProseMirror 的 `handleKeyDown` 返回 `false`）：编辑器随后像没有捕获这个键一样移动光标或删除。返回值在下一个 JS 轮次才到，期间文档或选区变了（先输入了别的键），这次交回就会丢弃。
- `editor.setDecorations(key, decorations)`：不改变文档就能绘制的行内属性、节点属性和[文字里的组件](#components-in-the-text)。它们随每次修改移动，直到再次设置。属性有 `class`，以及与 ProseMirror 一样的 `style`：写成 CSS 声明（`"color: #f00; font-size: 20px"`），可用元素 `style` 支持的属性，并覆盖类名。
- `filterTransaction(hook)` 和 `appendTransaction(hook)` 在应用自己的调用（`run`、`dispatch`、`setContent`……）中看到这些调用产生的事务：`filterTransaction` 可以丢弃一个事务，`appendTransaction` 可以返回一个与之一起应用的事务。两者都可以读取编辑器（`editor.selection`、`editor.getJSON()`……），在它们返回之前，读到的是事务应用前的状态。要修改编辑器，请从 `appendTransaction` 返回事务：在这两个钩子里直接修改编辑器会被拒绝（`run`、`insertContent`、`pasteText` 和 `pasteHTML` 返回 `false`，`dispatch`、`setContent` 和 `setDecorations` 抛出错误）。`on("revision", …)` 收到每次修改，包括输入。

#### 文字里的组件

`kind: "view"` 的装饰在 `from` 所在的那一行里绘制一个组件：标题后的引用数、行尾的运行按钮、图片链接的预览。它不属于文档，因此不会被复制、保存，也不进入撤销记录。属于文档的内容请用[节点视图](#node-views)。

```tsx
import { Text } from "nsh";
import { Button, RichEditorPlugin, StarterKit, createRichEditor, type RichDecorationViewProps } from "nsh/base";

function ReferenceCount(props: RichDecorationViewProps) {
  return (
    <Button class="rounded bg-accent px-2" onPress={() => showReferences(props.getPos())}>
      <Text class="text-xs">3 references</Text>
    </Button>
  );
}

const editor = createRichEditor({ extensions: [StarterKit], plugins: [new RichEditorPlugin("references")] });

editor.setDecorations("references", [
  { from: 13, kind: "view", side: 1, view: ReferenceCount, spec: { key: "references-plan", class: "pl-2" } },
]);
```

- 组件得到 `editor` 和 `getPos()`：它现在的位置，消失后为 `null`。
- `side` 决定在同一位置插入的内容放在哪边：为负时在组件之后，否则在组件之前。
- `from` 要在一块文字之内：放在两个块之间时什么都不画。
- 删除组件所在一侧的字符会一并移除组件，撤销也不会恢复；需要时请重新设置装饰。
- `spec.key`（字符串或数字）是组件在多次调用之间的标识。在同一块文字里用相同的 key 再次设置时，已显示的组件连同状态和 `spec.class` 原样保留；没有 key 就重新创建。需要显示别的内容时，在组件里读取 signal，或者换一个 key。一个编辑器的所有插件共用这些 key，所以请以插件自己的 key 开头，例如 `references-plan`。
- `spec.class` 是组件外层盒子的样式。

屏幕阅读器读的是文档的文字，不读画在其中的组件：按钮能做的事，在菜单等其他地方也要提供。

在 Rust 中，插件的 `decorations` 返回 `Decoration::view(pos, side, render)`：

```rust
Decoration::view(pos, 1, |cx| {
    let get_pos = cx.get_pos();
    button()
        .on_press(move || show_references(get_pos()))
        .child(text("3 references"))
})
.with_spec([("key".to_owned(), json!("references-plan"))].into())
```

#### 粘贴

插件可以用 ProseMirror 的 `transformPasted` 和 `handlePaste` 参与粘贴：

```tsx
const paste = new RichEditorPlugin("paste")
  .transformPasted((slice) => slice)
  // Word 的列表项、Google Docs 的加粗、单独粘贴的视频链接：由应用自己读取剪贴板。
  .handlePaste((slice, clipboard) => {
    if (!isVideoLink(clipboard.text)) return false;
    editor.run(insertContent({ type: "video", attrs: { src: clipboard.text } }));
    return true;
  });
```

- `transformPasted(slice)` 在内容插入前修改它，各插件依次运行。内容是 `RichSliceJSON`（`{ content, openStart, openEnd }`），优先按 schema 的规则从剪贴板的 HTML 解析，没有 HTML 时从纯文本解析。
- `handlePaste(slice, clipboard)` 返回 `true` 表示应用已经处理了这次粘贴，编辑器不再插入内容。`clipboard` 是 `{ text, html }`，即剪贴板里的内容。应用如果要按自己的方式读取 Word 或 Google Docs 的 HTML、Markdown 或链接，就自己插入结果（`editor.run(insertContent(...))`）并返回 `true`。没有可插入内容的粘贴也会调用它：此时 `slice` 没有 `content`，`transformPasted` 不会运行。剪贴板里只有图片时，有些终端会发送这样的粘贴，`text` 和 `html` 都为空。

应用自己清洗剪贴板里的 HTML（Word 的列表、Google Docs 的外壳、转成 HTML 的 Markdown）时，用 `editor.pasteHTML(html)`
把结果接着粘贴进去并返回 `true`；纯文本用 `editor.pasteText(text)`。它们就是 ProseMirror 的 `pasteHTML` 和 `pasteText`：
内容按粘贴的方式读取，即按 schema 的规则解析并适配选区，所以标了 `isolating` 的节点（带图注的图片）会完整保留；
相比之下，传给 `insertContent` 的 JSON 或 Markdown 会在内容边缘打开，即使穿过这样的节点也一样。编辑器自己的粘贴步骤
（链接、字数限制、粘贴规则）照常生效。插件的 `transformPasted` 和 `handlePaste` 不会再被调用。返回值表示是否粘贴了内容。

```tsx
const paste = new RichEditorPlugin("paste").handlePaste((_slice, clipboard) => {
  const docs = /^<b id="docs-internal-guid-[^"]*">([\s\S]*)<\/b>$/.exec(clipboard.html);
  return docs ? editor.pasteHTML(docs[1]) : false;
});
```

粘贴是唯一会等待 JS 的输入：插件一旦有粘贴钩子，粘贴就会在钩子都给出结果之后（晚一个 JS 轮次）才插入。多次粘贴按发生的顺序插入。钩子运行期间文档或选区发生变化的粘贴，会按编辑器当时的状态重新执行。打字和按键从不等待。要插入需要更长时间的内容（例如上传），就让 `handlePaste` 返回 `true`，由应用在内容准备好时再插入。

## 链接、字数统计与建议

三个插件提供 Tiptap 的 Link、CharacterCount 和 Suggestion 行为，全部原生运行：

```tsx
import { RichEditor, characterCount, createRichEditor, insertMention, link, setSuggestionOpen, starterKit, starterSchema, suggestion, withMention } from "nsh/base";

const editor = createRichEditor({
  schema: withMention(starterSchema()),
  plugins: [
    suggestion({ key: "mention", char: "@", decorationClass: "text-primary", captureKeys: ["ArrowUp", "ArrowDown", "Enter"] }),
    starterKit(),
    link({ defaultProtocol: "https" }),
    characterCount({ limit: 280 }),
  ],
});

editor.on("transaction", () => {
  const s = editor.suggestion("mention");
  if (s?.active) {
    const people = peopleMatching(s.query);
    editor.run(setSuggestionOpen(people.length > 0, "mention"));
    showPeople(people, editor.coordsAtPos(s.range.from), s.lastKey);
  }
  setCount(`${editor.characters()} / ${editor.characterLimit}`);
});

// 列表选中了某人：
editor.run(insertMention(editor.suggestion("mention")!.range, "u1", "Joan"));
```

- `link(options?)`：在 URL 后输入空格或 Enter 时，URL 变为链接，粘贴文本中的 URL 也一样（`autolink`）；在选区上粘贴 URL 会给选区加上链接（`linkOnPaste`）；按住 Mod 点按链接，或在编辑器只读时点按，会通过应用的 URL 处理打开它（`openOnClick`）；`enableClickSelection` 点按时选中整个链接。带协议和不带协议的 URL（`nsh.dev`、`https://nsh.dev/docs`、电子邮件地址）都能识别，不带协议的主机名使用 `defaultProtocol`（`http`）。链接接受 `http`、`https`、`ftp`、`ftps`、`mailto`、`tel`、`callto`、`sms`、`cid`、`xmpp` 以及 `protocols` 中的协议，因此 `setLink({ href })`、`toggleLink(attrs?)` 和自动链接会把脚本（`javascript:`）和 data URL 挡在外面。链接标记读写 HTML 时会挡掉 `javascript:`、`vbscript:` 和 `data:` URL（不论大小写，协议名中夹有空白或控制字符也一样）：这样的 `<a>` 读入为普通文字，这样的 `href` 也不会写出。其他 URL，包括应用自己的协议，照原样读入和写出。`unsetLink()` 移除选区所在的链接。在桌面平台和桌面形态的 Web 上，指针停在带链接的文字上时，会在指针下方显示链接的 `title` 和目的地，与 [TextView 的链接](./text-view.md)相同；在链接里按压和输入照常进行。由应用的标记视图渲染的文字，显示应用元素自己的内容。应用自己显示链接卡片时，可用 `link({ hint: false })` 关掉这个提示，链接的去向改由应用显示。
- `characterCount(options?)`：`editor.characters(mode?)` 统计文本的字符（`"textSize"`，与 JS 的 `length` 一样按 UTF-16 单元）或文档的位置数（`"nodeSize"`）；`editor.words()` 统计词数（Unicode 词边界）。设置 `limit` 后，会超出上限的修改被拒绝，粘贴的内容被截到放得下的长度；超出上限的初始文档会被截短（`autoTrim`）。`setCharacterLimit(limit)` 修改上限，`editor.characterLimit` 读取上限。
- `suggestion(options?)`：跟踪光标前输入的触发字符（`char`，默认 `@`）。`allowSpaces` 让查询可以包含空格，`allowedPrefixes` 列出触发字符前可以出现的字符（默认一个空格；`anyPrefix` 接受任何字符），`startOfLine` 要求触发字符位于行首（`/` 命令菜单）。`editor.suggestion(key)` 给出 `{ active, range, query, text, lastKey, keyCount, open }`；活动范围带有应用的 `decorationClass`（查询为空时还有 `decorationEmptyClass`）。建议活动期间，`captureKeys` 中的按键归应用的列表：编辑器接收它们并把最后一个记录在状态中；Escape 关闭建议（`exitSuggestion(key)` 也可以）。`setSuggestionOpen(open, key?)` 告诉建议当前查询下列表是否显示（即状态中的 `open`）：关闭时，`captureKeys` 中的按键交给编辑器继续处理，没有匹配时 Enter 照常发送或换行，Escape 仍然关闭建议。它只对设置时的查询有效，查询每次变化都要重新设置；在此之前列表视为打开，按键归列表。异步加载条目的列表（例如远程搜索联系人）要等确定列表为空后再关闭，结果还在加载时不要关闭，否则 Enter 会在结果到达之前就生效。在 `plugins` 中，建议要放在 `starterKit()` 和应用自己的按键之前，按键才会先到达它。`replaceSuggestion(content, key?)` 用文本或 JSON 内容替换触发字符和查询。
- `withMention(schema, { name?, char? })` 添加 Tiptap 的提及节点：带 `id`、`label` 和触发字符的行内原子节点，在文本中写作 `@label`，在 HTML 中写作 `<span data-type="mention">`。`insertMention(range, id, label?)` 用一个提及和一个空格替换建议的范围。

弹出层属于应用：它读取建议的状态，放在 `coordsAtPos(range.from)` 处，并以自己的方式绘制条目。

## 查找与替换

`search` 插件就是 ProseMirror 的 [`prosemirror-search`](https://github.com/ProseMirror/prosemirror-search)，名称与它一致：设置查询后，所有匹配都会高亮，再用命令在匹配之间移动和替换。

```tsx
import { createRichEditor, findNext, findPrev, replaceAll, replaceNext, search, setSearchState, starterKit } from "nsh/base";

const editor = createRichEditor({ plugins: [starterKit(), search()] });

// 查找栏的输入变化时：
editor.run(setSearchState({ search: "colour", replace: "color", caseSensitive: false, wholeWord: true }));
const count = editor.getMatchHighlights().length;

editor.run(findNext()); // 选中下一个匹配（Enter），到末尾回到开头
editor.run(findPrev()); // 上一个（Shift-Enter）
editor.run(replaceNext()); // 替换选中的匹配，并选中下一个
editor.run(replaceAll()); // 全部替换，一次撤销
```

- `setSearchState(query, range?)` 设置查询：`search`（文本；`regexp: true` 时是正则表达式）、`caseSensitive`、`wholeWord`、`replace`，以及 `literal`。不设 `literal` 时，`search` 和 `replace` 里的 `\n`、`\t`、`\\` 分别是换行、制表符和反斜杠。`replace` 里 `$&` 表示整个匹配，`$1`..`$9` 表示正则表达式的分组。`range`（`{ from, to }`）只搜索文档的这一部分。空查询或无效的正则表达式找不到任何内容。
- 匹配只在一个段落（或其他块）之内，可以跨过粗体、链接等标记，但不会跨过图片或提及。
- `findNext()` / `findPrev()` 选中下一个 / 上一个匹配，到头后回绕；`findNextNoWrap()` / `findPrevNoWrap()` 到头即停。`replaceNext()` 替换选中的匹配并选中下一个（`replaceNextNoWrap()` 不回绕）；`replaceCurrent()` 替换后保持新文本选中；`replaceAll()` 作为一次修改替换全部匹配。什么都没做时返回 `false`。
- `editor.getSearchState()` 返回 `{ query, range }`（没有插件时为 `null`）；`editor.getMatchHighlights()` 按顺序返回各匹配的范围，「第 3 个，共 12 个」就是选区在其中的位置。在 `transaction` 事件里读取。
- 匹配用 `matchClass`（`bg-amber-400/30`）绘制，选中的匹配用 `activeMatchClass`（`bg-amber-400/70`）：`search({ matchClass, activeMatchClass })`。`search({ initialQuery, initialRange })` 可以带初始查询。

查找栏由应用自己实现：输入框、快捷键（Mod-f、Enter、Escape）和显示位置。

## 块编辑器

Notion 式的编辑器由上面这些部分组成，文档周围的界面是应用自己的。画廊的 Block editor 演示（`examples/gallery/demos/BlockEditorDemo.tsx`）就是一个：`/` 块菜单、每个块上的手柄，以及选区上方的工具栏。

```tsx
import { Overlay } from "nsh";
import { RichEditor, StarterKit, chain, command, createRichEditor, defineExtension, deleteRange, suggestion } from "nsh/base";

// 扩展排在键位之前，所以回车会先选中菜单项，再轮到它拆分段落。
const slash = defineExtension({
  name: "slashCommand",
  priority: 1000,
  addProseMirrorPlugins: () => [suggestion({ key: "slash", char: "/", captureKeys: ["ArrowUp", "ArrowDown", "Enter"] })],
});
const editor = createRichEditor({ extensions: [StarterKit, slash] });

// `editor.suggestion("slash")?.active` 时，菜单放进 `bubbleMenu`；选中一项就替换触发符和查询。
const { range } = editor.suggestion("slash")!;
editor.run(chain([deleteRange({ from: range.from, to: range.to }), command("toggleBulletList")]));

// 手柄：指针下的块，以及它在页面上的位置，供锚定在那里的 `Overlay` 使用。
const start = editor.posAtPageCoords(event.pagePosition);
const rect = editor.pageNodeRect(start!);
editor.dragBlock(start!, { x: e.pageX, y: e.pageY }); // 移动时 dragTo(point)，松开时 endDrag()
```

- `createRichEditor` 自己的 `plugins` 排在扩展和键位之后；键要先处理的插件（建议菜单的回车）写成 `priority` 较高的扩展。
- `pageNodeRect(pos)` 和 `posAtPageCoords(point)` 用页面点作答，与 `Overlay` 的 `anchor` 和指针事件的坐标相同，所以手柄可以作为跟随块的浮层放在编辑器的边距里。
- `dragBlock(pos, point)`、`dragTo(point)` 和 `endDrag()` 随指针移动一个块：落点线跟着指针，放下是一步撤销。点一下还要打开菜单的手柄，在指针移动之后才认领指针（`onMoveShouldSetResponder`），点按仍走 `onPress`；`Button` 自己处理按压，不会把拖动交给响应器。

## 折叠

`Details` 提供一个可折叠的块：一行标题，内容收起时不画（`<details><summary>`，像 Notion 的折叠块）。它不在 `StarterKit` 里，要自己加：

```tsx
import { Details, StarterKit, createRichEditor, insertContent } from "nsh/base";

const editor = createRichEditor({ extensions: [StarterKit, Details] });

editor.run(insertContent({
  type: "details",
  attrs: { open: true },
  content: [
    { type: "detailsSummary", content: [{ type: "text", text: "更多" }] },
    {
      type: "detailsContent",
      content: [{ type: "paragraph", content: [{ type: "text", text: "里" }] }],
    },
  ],
}));
```

三个节点，和 Tiptap 的 Details 一样：`details` 里先是 `detailsSummary`（标题行，行内内容就地编辑，标记和撤销都和普通文本一样），再是 `detailsContent`（它收起的块，一个 `<div>`）。

`open`（默认 `true`）是这个块第一次画出来时的状态：从文档里读（`<details open>`），之后的收合由视图自己记着。按标题行前面的三角开合；收合不是编辑，不是一步撤销、不会把文档标成改过，只读的编辑器也能开合。收起时内容不画，光标也就进不去——里面的光标会移到标题行末尾，想往里走的方向键停在标题行上。

## 表格

`TableKit` 提供 Tiptap 的表格：`RichTable`（Tiptap 的 `Table`）、`RichTableRow`、`RichTableHeader` 和 `RichTableCell`。它与 `StarterKit` 一起添加：

```tsx
import { RichEditor, StarterKit, TableKit, addRowAfter, createRichEditor, insertTable, mergeCells } from "nsh/base";

const editor = createRichEditor({
  extensions: [StarterKit, TableKit.configure({ table: { cellMinWidth: 40 } })],
});

editor.run(insertTable({ rows: 3, cols: 3, withHeaderRow: true }));
editor.run(addRowAfter());
```

表格接受选项 `resizable`（true）、`cellMinWidth`（25）、`lastColumnResizable`（true）、`allowTableNodeSelection`（false）、`fullWidth`（false）和 `HTMLAttributes`；`TableKit.configure({ tableHeader: false })` 不包含其中一个扩展。单元格包含块，带有 `colspan`、`rowspan` 和 `colwidth`（其跨越的每一列的宽度，以点为单位）；行带有 `height`。

Tab 与 Shift-Tab 在单元格之间移动，在最后一个单元格按 Tab 会添加一行。在单元格边缘按方向键会进入相邻单元格；Shift 加方向键，或跨单元格拖动，会选中一个矩形区域的单元格（类型为 `"cell"` 的选区，其 `anchor` 与 `head` 是首尾单元格之前的位置）。Backspace 与 Delete 清空选中的单元格，选中全部单元格时删除整个表格。

列宽随单元格中的文字和组件调整。长段落会换行，表格超出编辑器宽度时可以在表格内左右滚动。拖动或保存的列宽优先，每列至少为 `cellMinWidth` 宽，每行至少为保存的 `height` 高。设置 `fullWidth: true` 时，表格至少与编辑器正文同宽：没有保存列宽的列平分其余列剩下的宽度；所有列都有列宽后，剩下的宽度归最后一列，它保存的列宽是它的最小宽度。默认外观来自主题：1 点 `border` 网格线，表头单元格使用 `muted` 背景，单元格带内边距，选中的单元格覆盖一层 `selectedCell` 部件，使用选区颜色。`classes.nodes`（`table`、`tableCell`、`tableHeader`）和这些部件可以重新设置全部外观。在单元格的第一行或最后一行按上下方向键，会进入上方或下方的单元格。

文档可编辑时：

- 在桌面平台上，每列的右边框和每行的下边框可以调整尺寸：指针显示调整光标和 `tableResizeHandle` 线条，表格随拖动变化，松开时在一步中设置 `colwidth` 或 `height`，撤销可以一次撤回。`resizable: false` 关闭此功能，`lastColumnResizable: false` 保持最后一列的宽度。
- 选区所在的表格在其上边框每列上方、左边框每行旁边显示抓手（`tableGrip`）。按下抓手选中该列或该行；在桌面平台上拖动抓手会显示放置位置（`tableDropIndicator`），松开时移动到那里。
- 按下抓手后没有拖动就松开（触摸屏上为轻点），会在选中该列或该行之后调用 `onTableMenu`，参数为 `{ table, row, column, bounds }`：`table` 是表格之前的位置，行抓手带 `row`，列抓手带 `column`，`bounds` 是抓手在根视图中的边界，应用在这里打开该行或该列的菜单。拖动会移动行或列，不调用它；松开前抓手所在的表格或行列已被删除时也不调用。

```tsx
<RichEditor
  editor={editor}
  onTableMenu={({ table, row, column, bounds }) =>
    openLineMenu({ table, row, column, anchor: bounds })
  }
/>
```

```tsx
<RichEditor
  editor={editor}
  classes={{
    nodes: { tableHeader: "font-semibold", tableCell: "px-3 py-2" },
    selectedCell: "bg-primary/10",
    tableGrip: "bg-muted-foreground/60 rounded-full",
  }}
/>
```

这些命令都是 `nsh/base` 的辅助函数：

- `insertTable({ rows, cols, withHeaderRow })`（默认 3 × 3，带表头行）和 `deleteTable()`。
- `addColumnBefore()`、`addColumnAfter()`、`deleteColumn()`、`addRowBefore()`、`addRowAfter()`、`deleteRow()`。
- `mergeCells()`、`splitCell()` 和 `mergeOrSplit()`。
- `toggleHeaderRow()`、`toggleHeaderColumn()` 和 `toggleHeaderCell()`。
- `setCellAttribute(name, value)`、`setCellSelection({ anchorCell, headCell })`、`goToNextCell()`、`goToPreviousCell()` 和 `fixTables()`（修复缺少或重叠单元格的表格）。
- `moveTableRow({ from, to, select })` 与 `moveTableColumn({ from, to, select })` 移动一行或一列，连同其合并单元格跨越的行或列；`setColumnWidth({ col, width })` 与 `setRowHeight({ row, height })` 设置尺寸（`null` 表示随内容）。这些命令接受 `table`（表格之前的位置），以作用于选区所在表格之外的表格。

表格可读写 HTML（`<table>` 与 `<th>` / `<td>`、`colspan`、`rowspan` 和 `data-colwidth`）和 Markdown：带表头行且每个单元格只有一个段落的表格写成 GFM 管道表格，其他表格写成其 HTML，读回后保持不变。纯文本中，一行是用制表符分隔的单元格组成的一行文字。

## 无障碍

屏幕阅读器把编辑器读作一个多行文本框，以它的 `accessibilityLabel` 称呼（没有设置时用它的 `placeholder`），内容是文档显示出来的样子：行内节点读作它显示的文字（它的 `renderText`，提及读作 `@Alice`），行内图片读作它的 `alt`，换行另起一行，每个文本块（段落、标题、列表项）各占一行。光标和选区按它们在这段文字中的位置报告给屏幕阅读器。编辑器画在文字行里的内容只在这段文字里读，行内节点视图自身的元素也是如此：它读作什么由节点的 `renderText` 决定。编辑器绘制的控件可以单独到达：任务项的复选框，以及 `details` 块的折叠标记（以摘要称呼，并报告是否展开）；块级节点视图也可以单独到达。
