import { Overlay, pixelRatio, signal, Text, View } from "nsh";
import { InputAccessoryView } from "nsh/mobile";
import {
  RichEditor,
  RichEditorPlugin,
  type RichCommand,
  type RichEditorSession,
  StarterKit,
  TableKit,
  command,
  createRichEditor,
  redo,
  undo,
} from "nsh/base";
import { Button, colors, mono, richEditorClasses, Segmented } from "../ui";
import { NodeViewDemo } from "./NodeViewDemo";
import { IconButton, type LucideIconName, TOOL_GAP, ToggleGroup, type ToggleItem, ToolbarSeparator } from "./RichEditorUi";
import { createLinkMenu, LinkBubble, type LinkMenu } from "./RichEditorLink";

// `nsh/base`'s `RichEditor` renders a session the app makes with
// `createRichEditor` from Tiptap's extensions: the state, the commands and
// the plugins run in Rust, so typing, key bindings and Markdown shortcuts
// never wait for JS. What is around it is the app's: the toolbar runs
// Tiptap's commands and asks the session which apply and which are
// active, the bubble menu edits the link under the caret, and the zoom
// button gives the document the whole screen. Tables (`TableKit`) are
// grids of their cells: drag a column's or row's border to resize it, and
// the grips on the table's edges to select and move rows and columns.
// On iOS a bar rides on the keyboard while the document has the focus
// (`inputAccessoryViewID`): the marks and lists a thumb reaches while
// typing, and Done, which puts the keyboard away.

const DOC = `# Release notes

Type **Markdown** as you go: \`#\` and a space makes a heading, \`-\` a list, \`1.\` a numbered one, \`>\` a quote.

- Lists split on Enter
- Tab indents an item, Shift-Tab outdents it
  - The list buttons change every level at once
  - And take the selected items out of every level

Links open a menu under the caret: read the [NSH documentation](https://github.com/longbridge/nsh), edit it, or remove it. Select text and press Mod-K to link it.

> Select text and use the toolbar, or Mod-B and Mod-I.

## Details

Drag to select past the editor's edge and the document scrolls along. The zoom button in the toolbar gives the editor the whole screen.

1. Undo and redo keep every step
2. The document is Markdown when you switch to it below
3. Code, quotes and rules are blocks of their own

| Key | In a table |
| --- | --- |
| Tab | The next cell, a new row after the last |
| Shift-Tab | The previous cell |

---

\`\`\`
const editor = createRichEditor({ extensions: [StarterKit] });
\`\`\`
`;

// --- The toolbar ----------------------------------------------------------

type Block = "paragraph" | "h1" | "h2" | "h3" | "code";
type Mark = "bold" | "italic" | "strike" | "code" | "link";
type Wrap = "bullet" | "ordered" | "task" | "quote";

const BLOCKS: ToggleItem<Block>[] = [
  { value: "paragraph", icon: "pilcrow", label: "Text" },
  { value: "h1", icon: "heading-1", label: "Heading 1", short: "H1" },
  { value: "h2", icon: "heading-2", label: "Heading 2", short: "H2" },
  { value: "h3", icon: "heading-3", label: "Heading 3", short: "H3" },
  { value: "code", icon: "square-code", label: "Code block", short: "Code" },
];

const MARKS: ToggleItem<Mark>[] = [
  { value: "bold", icon: "bold", label: "Bold" },
  { value: "italic", icon: "italic", label: "Italic" },
  { value: "strike", icon: "strikethrough", label: "Strikethrough", short: "Strike" },
  { value: "code", icon: "code", label: "Inline code", short: "Inline" },
  { value: "link", icon: "link", label: "Link" },
];

const WRAPS: ToggleItem<Wrap>[] = [
  { value: "bullet", icon: "list", label: "Bulleted list", short: "Bullets" },
  { value: "ordered", icon: "list-ordered", label: "Numbered list", short: "Numbers" },
  { value: "task", icon: "list-todo", label: "Task list", short: "Tasks" },
  { value: "quote", icon: "text-quote", label: "Quote" },
];

/** What a block toggle runs (Tiptap's commands): pressed sets that type, released goes back to text. */
function blockCommand(block: Block, pressed: boolean): RichCommand {
  if (!pressed || block === "paragraph") return command("setParagraph");
  if (block === "code") return command("toggleCodeBlock");
  return command("toggleHeading", { level: Number(block[1]) });
}

const MARK_COMMANDS: Record<Exclude<Mark, "link">, string> = {
  bold: "toggleBold",
  italic: "toggleItalic",
  strike: "toggleStrike",
  code: "toggleCode",
};

/**
 * What a list or quote toggle runs: Tiptap's toggles, which wrap the
 * blocks, change a list of another kind (every level of it) or take the
 * blocks out.
 */
const WRAP_COMMANDS: Record<Wrap, string> = {
  bullet: "toggleBulletList",
  ordered: "toggleOrderedList",
  task: "toggleTaskList",
  quote: "toggleBlockquote",
};

/** The table buttons shown while the selection is in a table: Tiptap's table commands. */
const TABLE_ACTIONS: { icon: LucideIconName; label: string; command: string }[] = [
  { icon: "row-insert-above", label: "Add row before", command: "addRowBefore" },
  { icon: "row-insert-below", label: "Add row after", command: "addRowAfter" },
  { icon: "column-insert-left", label: "Add column before", command: "addColumnBefore" },
  { icon: "column-insert-right", label: "Add column after", command: "addColumnAfter" },
  { icon: "row-delete", label: "Delete row", command: "deleteRow" },
  { icon: "column-delete", label: "Delete column", command: "deleteColumn" },
  { icon: "table-cells-merge", label: "Merge cells", command: "mergeCells" },
  { icon: "table-cells-split", label: "Split cell", command: "splitCell" },
  { icon: "panel-top", label: "Toggle header row", command: "toggleHeaderRow" },
  { icon: "trash", label: "Delete table", command: "deleteTable" },
];

const INSERT_TABLE = command("insertTable", { rows: 3, cols: 3, withHeaderRow: true });

const WRAP_TYPES: Record<Wrap, string> = { bullet: "bulletList", ordered: "orderedList", task: "taskList", quote: "blockquote" };

/** The innermost list's kind (what the list buttons change), and a quote. */
function activeWraps(editor: RichEditorSession): Wrap[] {
  const lists = (["bullet", "ordered", "task"] as const)
    .map((kind) => ({ kind, found: editor.findParentNode(WRAP_TYPES[kind]) as { depth: number } | null }))
    .filter((l) => l.found)
    .sort((a, b) => b.found!.depth - a.found!.depth);
  return [...lists.slice(0, 1).map((l) => l.kind), ...(editor.isActive("blockquote") ? (["quote"] as const) : [])];
}

/** The toolbar: undo and redo, the block type, the marks and links, lists and quotes, indents, the zoom. */
function Toolbar(props: { editor: RichEditorSession; revision: number; link: LinkMenu; zoomed: boolean; onZoom: () => void }) {
  const editor = props.editor;
  // Read again on every change of the session.
  const on = (name: string, attrs?: Record<string, unknown>) => {
    void props.revision;
    return editor.isActive(name, attrs);
  };
  const can = (cmd: RichCommand) => {
    void props.revision;
    return editor.can(cmd);
  };
  const run = (cmd: RichCommand) => {
    editor.run(cmd);
    editor.focus();
  };
  const block = (): Block[] => {
    if (on("codeBlock")) return ["code"];
    for (const level of [1, 2, 3] as const) if (on("heading", { level })) return [`h${level}`];
    return on("paragraph") ? ["paragraph"] : [];
  };
  const marks = (): Mark[] => MARKS.map((m) => m.value).filter((m) => on(m));
  const wraps = (): Wrap[] => {
    void props.revision;
    return activeWraps(editor);
  };
  const indent = command("sinkListItem", { name: "listItem" });
  const outdent = command("liftListItem", { name: "listItem" });
  return (
    // One gap between every control, in a group or not (the toggle groups' own); the separators part the groups.
    <View testID="toolbar" style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", rowGap: 6, columnGap: TOOL_GAP }}>
      <IconButton icon="undo-2" label="Undo" disabled={!can(undo())} onPress={() => run(undo())} />
      <IconButton icon="redo-2" label="Redo" disabled={!can(redo())} onPress={() => run(redo())} />
      <ToolbarSeparator />
      <ToggleGroup
        type="single"
        items={BLOCKS.map((item) => ({ ...item, disabled: !can(blockCommand(item.value, true)) }))}
        value={block()}
        onToggle={(value, pressed) => run(blockCommand(value, pressed))}
      />
      <ToolbarSeparator />
      <ToggleGroup
        type="multiple"
        items={MARKS.map((item) => ({ ...item, disabled: item.value !== "link" && !can(command(MARK_COMMANDS[item.value as Exclude<Mark, "link">])) }))}
        value={marks()}
        onToggle={(value) => (value === "link" ? props.link.edit() : run(command(MARK_COMMANDS[value])))}
      />
      <ToolbarSeparator />
      <ToggleGroup
        type="multiple"
        items={WRAPS.map((item) => ({ ...item, disabled: !can(command(WRAP_COMMANDS[item.value])) }))}
        value={wraps()}
        onToggle={(value) => run(command(WRAP_COMMANDS[value]))}
      />
      <ToolbarSeparator />
      {/* The pair wraps as one, so a narrow bar never splits outdent from indent. */}
      <View style={{ flexDirection: "row", columnGap: TOOL_GAP }}>
        <IconButton icon="list-indent-decrease" label="Outdent" disabled={!can(outdent)} onPress={() => run(outdent)} />
        <IconButton icon="list-indent-increase" label="Indent" disabled={!can(indent)} onPress={() => run(indent)} />
      </View>
      <IconButton icon="minus" label="Divider" disabled={!can(command("setHorizontalRule"))} onPress={() => run(command("setHorizontalRule"))} />
      <ToolbarSeparator />
      <IconButton icon="table" label="Insert table" short="Table" disabled={!can(INSERT_TABLE)} onPress={() => run(INSERT_TABLE)} />
      <If when={on("table")}>
        <Each of={TABLE_ACTIONS}>
          {(action) => (
            <IconButton
              icon={action().icon}
              label={action().label}
              disabled={!can(command(action().command))}
              onPress={() => run(command(action().command))}
            />
          )}
        </Each>
      </If>
      <View style={{ flex: 1 }} />
      <IconButton icon={props.zoomed ? "minimize-2" : "maximize-2"} label={props.zoomed ? "Exit zoom" : "Zoom"} onPress={props.onZoom} />
    </View>
  );
}

/** The `nativeID` of the bar over the keyboard, which the editor names. */
const KEYBOARD_BAR = "document-keys";

const KEY_MARKS = MARKS.filter((m) => m.value !== "link" && m.value !== "code") as ToggleItem<Exclude<Mark, "link">>[];
const KEY_LISTS = WRAPS.filter((w) => w.value !== "quote");

/**
 * The bar over the iOS keyboard (an `InputAccessoryView` the editor names): the marks and lists in reach of a thumb
 * while typing, and Done, which gives the focus up and so puts the keyboard away. It comes and goes with the
 * keyboard; the other platforms show none.
 */
function KeyboardBar(props: { editor: RichEditorSession; revision: number }) {
  const editor = props.editor;
  const marks = () => {
    void props.revision;
    return KEY_MARKS.map((m) => m.value).filter((m) => editor.isActive(m));
  };
  const lists = () => {
    void props.revision;
    return activeWraps(editor).filter((w) => w !== "quote");
  };
  const run = (cmd: RichCommand) => {
    editor.run(cmd);
    editor.focus();
  };
  return (
    <InputAccessoryView nativeID={KEYBOARD_BAR} style={{ backgroundColor: colors.inset }}>
      <View
        testID="keyboard-bar"
        style={{
          flexDirection: "row",
          alignItems: "center",
          columnGap: TOOL_GAP,
          paddingHorizontal: 8,
          paddingVertical: 6,
          borderTopWidth: 1 / pixelRatio(),
          borderTopColor: colors.border,
        }}
      >
        <ToggleGroup type="multiple" items={KEY_MARKS} value={marks()} onToggle={(value) => run(command(MARK_COMMANDS[value]))} />
        <ToolbarSeparator />
        <ToggleGroup type="multiple" items={KEY_LISTS} value={lists()} onToggle={(value) => run(command(WRAP_COMMANDS[value]))} />
        <View style={{ flex: 1 }} />
        <Button label="Done" variant="secondary" onPress={() => editor.blur()} />
      </View>
    </InputAccessoryView>
  );
}

// A long document (about 5,000 Markdown lines, 1,200 top-level blocks):
// the editor mounts only the blocks near its viewport, so it opens as fast
// as a short one.
function longDocument(sections: number): string {
  const words = "alpha beta gamma delta epsilon zeta theta kappa lambda sigma omega".split(" ");
  const pick = (seed: number, n: number) => Array.from({ length: n }, (_, i) => words[(seed * 7 + i * 3) % words.length]).join(" ");
  const out: string[] = ["# A long document", ""];
  for (let s = 1; s <= sections; s++) {
    out.push(`## Section ${s}: ${pick(s, 4)}`, "");
    for (let p = 0; p < 3; p++) out.push(`${pick(s * 31 + p, 38)}. See **${pick(s + p, 2)}** and \`code_${p}\`.`, "");
    for (let i = 0; i < 5; i++) out.push(`- ${pick(s * 13 + i, 9)}`);
    out.push("", "```rust");
    for (let i = 0; i < 8; i++) out.push(`let v_${i} = f(${i * s});`);
    out.push("```", "", "| Key | Value | Note |", "| --- | --- | --- |");
    for (let i = 0; i < 4; i++) out.push(`| ${pick(s * 23 + i, 1)} | ${i * s} | ${pick(s * 29 + i, 4)} |`);
    out.push("", `> ${pick(s * 37, 16)}.`, "");
  }
  return out.join("\n");
}

function LongDocument() {
  const editor = createRichEditor({ extensions: [StarterKit, TableKit], content: longDocument(150), format: "markdown" });
  return <RichEditor testID="long-editor" editor={editor} accessibilityLabel="Long document" style={{ flex: 1 }} classes={richEditorClasses} />;
}

/** The editor panel's least height: its bars and a few lines of the document. */
const PANEL_MIN_HEIGHT = 360;

export function RichEditorDemo() {
  // Mod-K opens the link field, as in most editors.
  const keys = new RichEditorPlugin("linkKey");
  const editor = createRichEditor({ extensions: [StarterKit, TableKit], plugins: [keys], content: DOC, format: "markdown" });
  const revision = signal(editor.revision);
  const source = signal(editor.getMarkdown());
  const text = signal(editor.getText());
  editor.on("revision", ({ revision: r }) => revision.set(r));
  editor.on("update", () => {
    source.set(editor.getMarkdown());
    text.set(editor.getText());
  });
  const link = createLinkMenu(editor, revision);
  keys.captureKeys(["Mod-k"], () => link.edit());
  keys.capturing = true;

  const mode = signal<"edit" | "markdown" | "long">("edit");
  const zoomed = signal(false);
  const words = () => text().split(/\s+/).filter(Boolean).length;
  // The editor and its bars; zoomed, they cover the whole window.
  const panel = () => (
    <View
      testID="document"
      style={{
        flex: 1,
        minHeight: PANEL_MIN_HEIGHT,
        borderRadius: zoomed() ? 0 : 12,
        borderWidth: zoomed() ? 0 : 1,
        borderColor: colors.border,
        backgroundColor: colors.surface,
        overflow: "hidden",
      }}
    >
      <View style={{ paddingHorizontal: 8, paddingVertical: 6, borderBottomWidth: 1, borderColor: colors.border, backgroundColor: colors.inset }}>
        <Toolbar editor={editor} revision={revision()} link={link} zoomed={zoomed()} onZoom={() => zoomed.set(!zoomed())} />
      </View>
      <If
        when={mode() === "edit"}
        else={
          <If
            when={mode() === "markdown"}
            else={<LongDocument />}
          >
            <View style={{ flex: 1, paddingHorizontal: 24, paddingVertical: 20 }}>
              <Text testID="markdown-source" style={{ fontFamily: mono, fontSize: 13, lineHeight: 20, color: colors.text }}>
                {source()}
              </Text>
            </View>
          </If>
        }
      >
        <RichEditor
          testID="markdown-editor"
          editor={editor}
          accessibilityLabel="Document"
          placeholder="Write something…"
          style={{ flex: 1 }}
          classes={richEditorClasses}
          bubbleMenu={link.mode() === "closed" ? undefined : <LinkBubble menu={link} />}
          bubbleMenuPlacement="bottom"
          inputAccessoryViewID={KEYBOARD_BAR}
          autoCorrect
          autoCapitalize="sentences"
        />
      </If>
      {/* Takes no room here: it shows on the keyboard while the editor has the focus. */}
      <KeyboardBar editor={editor} revision={revision()} />
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          paddingHorizontal: 12,
          paddingVertical: 8,
          borderTopWidth: 1,
          borderColor: colors.border,
        }}
      >
        {/* No-break spaces keep each count whole: a narrow bar wraps between them. */}
        <Text style={{ flexShrink: 1, fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>
          {`${words()}\u00a0words · ${text().length}\u00a0characters`}
        </Text>
        <View>
          <Segmented
            size="small"
            options={[
              { value: "edit", label: "Edit" },
              { value: "markdown", label: "Markdown" },
              { value: "long", label: "Long" },
            ]}
            value={mode()}
            onChange={(value) => mode.set(value)}
          />
        </View>
      </View>
    </View>
  );
  return (
    <If
      when={zoomed()}
      else={
        <View style={{ flex: 1 }}>
          {/* No shorter than the panel (and the padding above it): in a short window the
              node views below give way rather than reach under it. */}
          <View style={{ flex: 1, minHeight: 16 + PANEL_MIN_HEIGHT, padding: 16, paddingBottom: 0 }}>{panel()}</View>
          {/* The app's components as nodes of a document (addNodeView). */}
          <NodeViewDemo />
        </View>
      }
    >
      <Overlay style={{ top: 0, left: 0, right: 0, bottom: 0 }} onCancel={() => zoomed.set(false)}>
        {panel()}
      </Overlay>
    </If>
  );
}
