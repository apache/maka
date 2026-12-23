import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { createRichEditor, RichEditor } from "nsh/base";

// An editor without a height inside a scroll view: moving the caret to the
// end and typing there keeps it in view in the scroll view around it.
function App() {
  const lines = Array.from({ length: 20 }, (_, i) =>
    i === 0 ? "First row" : i === 19 ? "Last row" : `Row ${i}`,
  );
  const editor = createRichEditor({ content: lines.join("\n\n"), format: "markdown" });
  const offset = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 12, gap: 8 }}>
      <Text>{`Offset ${Math.round(offset())}`}</Text>
      <Scroll
        testID="outer"
        style={{ width: 300, height: 120 }}
        onScroll={(e) => offset.set(e.offset.y)}
      >
        <RichEditor testID="editor" editor={editor} />
      </Scroll>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
