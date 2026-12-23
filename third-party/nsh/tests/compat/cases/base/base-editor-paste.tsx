// A case of the API's test suite (docs/dev/compatibility.md): pasting
// into `Editor` of `nsh/base` (`onPaste`, `pasteBehavior`).
// The first editor inserts pasted text by default after reporting `onPaste`;
// the second uses `pasteBehavior="report"` so nothing is inserted while
// `onPaste` still reports the paste.
import { type PasteEvent, Text, View, signal } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

export default function BaseEditorPaste() {
  const insertLog = signal("none");
  const insertValue = signal("init");
  const reportLog = signal("none");
  const reportValue = signal("init");
  let reportEditor!: EditorRef;
  const format = (e: PasteEvent) =>
    `${e.text} html ${e.html.length} files ${e.files.length} tooLarge ${e.tooLarge.length} uris ${e.uris.length}`;
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 390, height: 40 }}>
        <Editor
          accessibilityLabel="PasteInsert"
          defaultValue="init"
          onPaste={e => insertLog.set(format(e))}
          onChange={({ value }) => insertValue.set(value)}
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 40 }}>
        <Editor
          ref={r => (reportEditor = r)}
          accessibilityLabel="PasteReport"
          defaultValue="init"
          pasteBehavior="report"
          onPaste={e => {
            if (e.text.startsWith("insert:")) reportEditor.insert(e.text.slice("insert:".length));
            reportLog.set(format(e));
          }}
          onChange={({ value }) => reportValue.set(value)}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `InsertPaste: ${insertLog()}`}</Text>
      <Text>{() => `InsertValue: ${insertValue()}`}</Text>
      <Text>{() => `ReportPaste: ${reportLog()}`}</Text>
      <Text>{() => `ReportValue: ${reportValue()}`}</Text>
    </View>
  );
}
