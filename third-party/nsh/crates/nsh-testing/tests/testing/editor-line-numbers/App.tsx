import { mount, signal, Text, View } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

let asked = 0;

mount(() => {
  const mark = signal(0);
  const count = signal(0);
  let editor!: EditorRef;
  const numbers = (mark: number) => (line: number) => {
    asked += 1;
    return `${line}/${mark}`;
  };
  return (
    <View style={{ flex: 1 }}>
      <Editor
        ref={(r) => (editor = r)}
        defaultValue={Array.from({ length: 9999 }, (_, line) => `line ${line}`).join("\n")}
        lineNumbers={numbers(mark())}
        style={{ height: 300 }}
      />
      <View testID="to-3500" style={{ height: 10 }} onPress={() => editor.scrollToLine(3500)} />
      <View testID="to-6500" style={{ height: 10 }} onPress={() => editor.scrollToLine(6500)} />
      <View testID="mark" style={{ height: 10 }} onPress={() => mark.update((n) => n + 1)} />
      <View testID="count" style={{ height: 10 }} onPress={() => count.set(asked)} />
      <Text>{`Asked: ${count()}`}</Text>
    </View>
  );
});
