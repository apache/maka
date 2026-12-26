// A case of the API's test suite (docs/dev/compatibility.md): the
// behaviour and look props of `Editor` of `nsh/base`. One editor in the
// app's font (`fontFamily`, `fontSize`) and row height (`lineHeight`),
// without line numbers or folds (`lineNumbers`, `folding`); one whose
// line numbers report a press (`onLineNumberPress`); one that neither
// closes brackets nor indents new lines (`autoClose`, `autoIndent`); one
// indenting two columns (`tabSize`) and one with tabs (`hardTabs`); one
// keeping rows around the caret in view (`cursorSurroundingLines`); and
// one whose `lineNumbers` is a function, another one after its press.
import { Text, View, signal } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

const caret = (line: number) => [{ anchor: { line, column: 0 }, head: { line, column: 0 } }];

export default function BaseEditorProps() {
  const read = signal("none");
  const numbered = signal("none");
  const plain = signal("none");
  const indented = signal("none");
  const tabbed = signal("none");
  const marked = signal(0);
  const marks = (at: number) => (line: number) => (line === at ? `here ${line}` : `away ${Math.abs(line - at)}`);
  let looks!: EditorRef;
  let surround!: EditorRef;
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 390, height: 80 }}>
        <Editor
          ref={r => (looks = r)}
          defaultValue={"fn main() {\n  go();\n}"}
          fontFamily="Courier"
          fontSize={16}
          lineHeight={24}
          lineNumbers={false}
          folding={false}
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 60 }}>
        <Editor defaultValue={"first\nsecond"} onLineNumberPress={({ line }) => numbered.set(`${line}`)} style={{ flex: 1 }} />
      </View>
      <View style={{ width: 390, height: 30 }}>
        <Editor
          accessibilityLabel="Plain"
          autoClose={false}
          autoIndent={false}
          onChange={e => plain.set(JSON.stringify(e.value))}
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 30 }}>
        <Editor accessibilityLabel="Indent" tabSize={2} onChange={e => indented.set(JSON.stringify(e.value))} style={{ flex: 1 }} />
      </View>
      <View style={{ width: 390, height: 30 }}>
        <Editor accessibilityLabel="Tabs" hardTabs onChange={e => tabbed.set(JSON.stringify(e.value))} style={{ flex: 1 }} />
      </View>
      <View style={{ width: 390, height: 100 }}>
        <Editor
          ref={r => (surround = r)}
          defaultValue={Array.from({ length: 30 }, (_, i) => `line ${i}`).join("\n")}
          cursorSurroundingLines={2}
          lineNumbers={false}
          scrollBeyondLastLine={false}
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 60 }}>
        <Editor defaultValue={"a\nb\nc"} lineNumbers={marks(marked())} onLineNumberPress={({ line }) => marked.set(line)} style={{ flex: 1 }} />
      </View>
      <Text>{() => `Read: ${read()}`}</Text>
      <Text>{() => `Numbered: ${numbered()}`}</Text>
      <Text>{() => `Plain: ${plain()}`}</Text>
      <Text>{() => `Indented: ${indented()}`}</Text>
      <Text>{() => `Tabbed: ${tabbed()}`}</Text>
      <View
        testID="measure"
        style={{ height: 20 }}
        onPress={async () => {
          looks.setSelections(caret(1));
          const box = await looks.caretBounds();
          looks.foldLevel(1);
          read.set(`caret ${box ? box.bounds.size.height : "none"} folds ${(await looks.folds()).length}`);
        }}
      />
      <View
        testID="surround"
        style={{ height: 20 }}
        onPress={async () => {
          surround.setSelections(caret(10));
          surround.revealPosition({ line: 10, column: 0 }, false);
          await new Promise(r => setTimeout(r, 50));
          read.set(`scroll ${(await surround.scrollOffset()).y}`);
        }}
      />
    </View>
  );
}
