// A case of the API's test suite (docs/dev/compatibility.md): an `Editor`
// whose hit layer lets the pointer through (`styles`'s `hit`, its
// `pointerEvents` none) inside an ancestor `Scroll` that scrolls it. The
// ref resolves a point in the root view to the nearest offset
// (`offsetAt`): before the scroll it is the text at that point, and after
// the scroll it is the text now at that point, not the origin measured
// before the scroll.
import { Scroll, Text, View, signal } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

const source = Array.from({ length: 20 }, (_, i) => `line${i}`).join("\n");

export default function BaseEditorOffset() {
  const read = signal("none");
  let editor!: EditorRef;
  return (
    <View>
      <Scroll testID="scroll" style={{ height: 200 }}>
        <View style={{ height: 600, flexDirection: "column" }}>
          <View style={{ height: 100 }} />
          <View style={{ height: 200 }}>
            <Editor
              ref={r => (editor = r)}
              defaultValue={source}
              lineNumbers={false}
              folding={false}
              styles={{ hit: { pointerEvents: "none" } }}
              style={{ flex: 1 }}
            />
          </View>
          <View style={{ height: 300 }} />
        </View>
      </Scroll>
      <Text>{() => `Offset: ${read()}`}</Text>
      <View
        testID="query"
        style={{ height: 20 }}
        onPress={async () => read.set(`${await editor.offsetAt({ x: 0, y: 145 })}`)}
      />
    </View>
  );
}
