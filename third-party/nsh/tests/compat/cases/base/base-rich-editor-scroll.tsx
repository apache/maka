import { Text, View, signal } from "nsh";
import { RichEditor, createRichEditor, type RichEditorRef } from "nsh/base";

const target = 352;
const lines = Array.from({ length: 400 }, (_, i) => {
  if (i === target) return "Jump target";
  if (i === target - 3) return "This paragraph wraps across many lines. ".repeat(12);
  return `Block ${i}`;
});
const pos = lines.slice(0, target).reduce((size, line) => size + line.length + 2, 0);
const blocks = lines.map((text, i) => ({
  type: i === target ? "heading" : "paragraph",
  content: [{ type: "text", text }],
}));

export default function App() {
  const editor = createRichEditor({ content: { type: "doc", content: blocks } });
  const initialSelection = editor.selection;
  const height = signal(120);
  const scroll = signal({ offset: { x: 0, y: 0 }, contentSize: { width: 0, height: 0 }, size: { width: 0, height: 0 } });
  const extentBeforeGrowth = signal(0);
  const result = signal("Waiting");
  let ref!: RichEditorRef;

  return (
    <View class="bg-background text-foreground" style={{ flex: 1, paddingTop: 64, paddingHorizontal: 12, gap: 8 }}>
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
        <View onPress={async () => {
          const { x, y } = await ref.scrollOffset();
          result.set(`Read offset ${x},${y}, target unmounted ${editor.nodeRect(pos) === null}`);
        }}><Text>Read offset</Text></View>
        <View onPress={() => height.set(156)}><Text>Resize editor</Text></View>
        <View onPress={() => ref.setScrollOffset({ x: 50, y: 96 })}><Text>Restore offset</Text></View>
        <View onPress={() => ref.scrollToPosition(pos, { block: "center" })}><Text>Jump to heading</Text></View>
        <View onPress={() => ref.scrollToPosition(pos, { animated: false })}><Text>Nearest heading</Text></View>
        <View onPress={async () => {
          result.set("Checking heading");
          const offset = await ref.scrollOffset();
          const box = editor.nodeRect(pos) as { y: number; height: number } | null;
          const centered = box !== null && Math.abs(box.y + box.height / 2 - offset.y - scroll().size.height / 2) <= 1;
          const sameSelection = editor.selection.anchor === initialSelection.anchor && editor.selection.head === initialSelection.head;
          result.set(`Centered ${centered}, selection preserved ${sameSelection}, offset matches ${offset.x === 0 && offset.y === scroll().offset.y}`);
        }}><Text>Check heading</Text></View>
        <View onPress={() => {
          extentBeforeGrowth.set(scroll().contentSize.height);
          editor.setContent({ type: "doc", content: [...blocks, ...blocks.slice(0, 40)] });
        }}><Text>Grow document</Text></View>
        <View onPress={() => ref.setScrollOffset({ x: 0, y: 0 })}><Text>Back to top</Text></View>
        <View onPress={() => ref.setSelection(pos + 1, pos + 1)}><Text>Move caret to heading</Text></View>
      </View>
      <RichEditor
        editor={editor}
        ref={r => (ref = r)}
        style={{ width: 280, height: height(), flexShrink: 0 }}
        styles={{ content: { paddingLeft: 12, paddingTop: 16 }, nodes: { paragraph: { lineHeight: 20 }, heading: { lineHeight: 32 } } }}
        onScroll={scroll.set}
      />
      <Text>{`Offset ${Math.round(scroll().offset.y)}`}</Text>
      <Text>{`Viewport ${scroll().size.width} × ${scroll().size.height}`}</Text>
      <Text>{`Scrollable ${scroll().size.height > 0 && scroll().contentSize.height > scroll().size.height}`}</Text>
      <Text>{`Document grew ${extentBeforeGrowth() > 0 && scroll().contentSize.height > extentBeforeGrowth()}`}</Text>
      <Text>{result()}</Text>
    </View>
  );
}
