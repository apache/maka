// A case of the API's test suite (docs/dev/compatibility.md): `onChange`
// of an `Editor` reports the edits that turn the text before into the new
// one (`edits`), last in the text first: one for every caret, for every
// match `replaceAll` replaced, and for what undo takes back.
import { Text, View, signal } from "nsh";
import { Editor, type EditorEdit, type EditorRef } from "nsh/base";

const show = ({ range: { start, end }, text }: EditorEdit) =>
  `${start.line}:${start.column}-${end.line}:${end.column}=${text || "-"}`;

export default function BaseEditorEdits() {
  const edits = signal("none");
  let editor!: EditorRef;
  const caret = (line: number, column: number) => ({ anchor: { line, column }, head: { line, column } });
  return (
    <View>
      <View style={{ height: 100 }}>
        <Editor
          ref={r => (editor = r)}
          defaultValue={"foo\nbar\nfoo"}
          search={{ query: "foo" }}
          onChange={e => edits.set(e.edits.map(show).join(" "))}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Edits: ${edits()}`}</Text>
      <View
        testID="carets"
        style={{ height: 20 }}
        onPress={() => {
          editor.setSelections([caret(0, 3), caret(2, 3)]);
          editor.insert("!");
        }}
      />
      <View testID="undo" style={{ height: 20 }} onPress={() => editor.run("undo")} />
      <View testID="replace-all" style={{ height: 20 }} onPress={() => editor.replaceAll("quux")} />
    </View>
  );
}
