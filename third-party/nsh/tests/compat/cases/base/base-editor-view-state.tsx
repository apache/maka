// Restore the folds and first visible line through the editor ref.
import { Text, View, batch, signal } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

const lines = (word: string) => Array.from({ length: 100 }, (_, i) => `${word} ${i}`).join("\n");
const show = (folds: { startLine: number; endLine: number }[]) =>
  folds.length === 0 ? "none" : folds.map(f => `${f.startLine}-${f.endLine}`).join(" ");

export default function BaseEditorViewState() {
  const value = signal(lines("one"));
  const read = signal("none");
  const reports = signal<string[]>([]);
  let editor!: EditorRef;
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 300, height: 200 }}>
        <Editor
          ref={r => {
            editor = r;
            r.setFolds([{ startLine: 52, endLine: 60 }]);
            r.revealLineAtTop(50);
          }}
          value={value()}
          onFoldChange={e => reports.set([...reports(), show(e.folds)])}
          lineHeight={20}
          lineNumbers={false}
          readOnly
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => read()}</Text>
      <Text>{() => `Reports: ${reports().join(" | ")}`}</Text>
      <View
        testID="measure"
        style={{ height: 20 }}
        onPress={async () => {
          const top = (await editor.visibleRange()).start.line;
          read.set(`Top: ${top} Folds: ${show(await editor.folds())}`);
        }}
      />
      <View
        testID="switch"
        style={{ height: 20 }}
        onPress={() => {
          value.set(lines("two"));
          editor.setFolds([{ startLine: 22, endLine: 30 }]);
          editor.revealLineAtTop(23);
        }}
      />
      <View
        testID="reader"
        style={{ height: 20 }}
        onPress={() => {
          editor.setScrollOffset({ x: 0, y: 600 });
          editor.unfold(22);
        }}
      />
      <View
        testID="reveal"
        style={{ height: 20 }}
        onPress={async () => {
          await editor.visibleRange();
          batch(() => value.set(lines("four")));
          editor.setFolds([{ startLine: 70, endLine: 80 }]);
          editor.revealLineAtTop(90);
        }}
      />
      <View
        testID="stale"
        style={{ height: 20 }}
        onPress={async () => {
          await editor.visibleRange();
          value.set(`${lines("four")}\nfive`);
        }}
      />
      <View
        testID="switch-bare"
        style={{ height: 20 }}
        onPress={() => {
          value.set(lines("three"));
          editor.setFolds([{ startLine: 70, endLine: 80 }]);
        }}
      />
    </View>
  );
}
