// A case of the API's test suite (docs/dev/compatibility.md): `Editor`'s
// blocks (`blocks`, `renderBlock`), room between two lines holding the
// app's content, as a Markdown notes app shows an image under its source.
// In an editor of 20 point rows, a block 60 points tall below the first
// line and one 30 points tall above the third hold what `renderBlock`
// renders for them; the content is as tall as the rows and the blocks
// (`onScroll`), the second line's caret is 80 points below the first's
// and the third's 130, and a press on a block's content is its own: the
// caret stays where it is.
import { Text, View, signal } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

export default function BaseEditorBlocks() {
  const rows = signal("none");
  const pressed = signal(0);
  const content = signal("none");
  const caret = signal("none");
  let editor!: EditorRef;
  // The caret's box at the start of `line`, in the editor's box.
  const caretAt = async (line: number) => {
    editor.setSelections([{ anchor: { line, column: 0 }, head: { line, column: 0 } }]);
    return (await editor.caretBounds())?.bounds;
  };
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 300, height: 200 }}>
        <Editor
          ref={r => (editor = r)}
          defaultValue={"![photo](photo.png)\nnext\nlast"}
          lineHeight={20}
          lineNumbers={false}
          scrollBeyondLastLine={false}
          blocks={[
            { id: "photo", line: 0, height: 60 },
            { id: "note", line: 2, placement: "above", height: 30 },
          ]}
          renderBlock={block => (
            <View testID={`block-${block.id}`} style={{ flex: 1 }} onPress={() => pressed.set(pressed() + 1)}>
              <Text>{`Block ${block.id} ${block.height}`}</Text>
            </View>
          )}
          onScroll={({ contentSize }) => content.set(`${contentSize.width}x${contentSize.height}`)}
          onSelectionChange={({ selections }) => {
            const head = selections[selections.length - 1].head;
            caret.set(`${head.line}:${head.column}`);
          }}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Content: ${content()}`}</Text>
      <Text>{() => `Pressed: ${pressed()}`}</Text>
      <Text>{() => `Caret: ${caret()}`}</Text>
      <Text>{() => `Rows: ${rows()}`}</Text>
      <View
        testID="measure"
        style={{ height: 20 }}
        onPress={async () => {
          const first = await caretAt(0);
          const second = await caretAt(1);
          const third = await caretAt(2);
          if (!first || !second || !third) return rows.set("none");
          rows.set(`${second.origin.y - first.origin.y} ${third.origin.y - first.origin.y}`);
        }}
      />
    </View>
  );
}
