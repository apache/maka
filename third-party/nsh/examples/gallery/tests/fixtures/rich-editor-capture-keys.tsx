import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { RichEditor, RichEditorPlugin, StarterKit, createRichEditor, insertText } from "nsh/base";

// An editor whose plugin captures ArrowLeft and Backspace
// (`captureKeys`): the handler takes ArrowLeft (returns nothing) and hands
// Backspace back (returns `false`, ProseMirror's "not handled"), so the
// editor deletes. `TypeFirst` makes the next Backspace's handler type
// first: the document changed while the key waited, so the hand-back is
// dropped.
const log = signal<string[]>([]);
let typeFirst = false;

function App() {
  let editor: ReturnType<typeof createRichEditor> | undefined;
  const keys = new RichEditorPlugin("keys").captureKeys(["ArrowLeft", "Backspace"], (key) => {
    log.set([...log(), key]);
    if (key !== "Backspace") return;
    if (typeFirst && editor) {
      typeFirst = false;
      editor.run(insertText("x"));
    }
    return false;
  });
  keys.capturing = true;
  editor = createRichEditor({ extensions: [StarterKit], plugins: [keys] });
  const text = signal("");
  const sel = signal(0);
  editor.on("transaction", () => {
    text.set(editor?.getText() ?? "");
    sel.set(editor?.selection.anchor ?? 0);
  });
  return (
    <View class="flex-1 pt-16 px-4 gap-2">
      <Text>{`text: [${text()}]`}</Text>
      <Text>{`sel: ${sel()}`}</Text>
      <Text>{`log: ${log().join(" ")}`}</Text>
      <Text testID="type-first" onPress={() => (typeFirst = true)}>
        TypeFirst
      </Text>
      <RichEditor editor={editor} testID="editor" class="h-60 text-foreground" />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
