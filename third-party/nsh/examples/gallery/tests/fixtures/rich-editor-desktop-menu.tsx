import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { RichEditor, StarterKit, createRichEditor } from "nsh/base";

// An editor with the built-in edit menu, and one inside a view with the
// app's own `onContextMenu`, which takes the editor's right clicks.
function App() {
  const editor = createRichEditor({ extensions: [StarterKit], content: "alpha beta gamma" });
  const wrapped = createRichEditor({ extensions: [StarterKit], content: "wrapped editor" });
  const doc = signal(editor.getText());
  editor.on("transaction", () => doc.set(editor.getText()));
  const heard = signal(0);
  return (
    <View class="flex-1 pt-16 px-4 gap-2">
      <Text>{`doc: [${doc()}]`}</Text>
      <Text>{`app menu: ${heard()}`}</Text>
      <RichEditor editor={editor} class="h-40 text-foreground" />
      <View onContextMenu={() => heard.set(heard() + 1)}>
        <RichEditor editor={wrapped} class="h-40 text-foreground" />
      </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
