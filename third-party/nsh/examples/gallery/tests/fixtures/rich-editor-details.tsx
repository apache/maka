import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Details, RichEditor, StarterKit, createRichEditor, type RichNodeJSON } from "nsh/base";

// An editor with `details` blocks: the last one open, one closed in an open
// one. The app shows the selection, to check where folding moves it.
const p = (text: string): RichNodeJSON => ({ type: "paragraph", content: [{ type: "text", text }] });
const details = (summary: string, open: boolean, ...content: RichNodeJSON[]): RichNodeJSON => ({
  type: "details",
  attrs: { open },
  content: [
    { type: "detailsSummary", content: [{ type: "text", text: summary }] },
    { type: "detailsContent", content },
  ],
});

const doc = {
  type: "doc",
  content: [
    p("Before the blocks"),
    details("Outer summary", true, p("Outer body text"), details("Inner summary", false, p("Inner body text"))),
    details("Last summary", true, p("Last body text"), p("Last body more")),
  ],
};

function App() {
  const editor = createRichEditor({ extensions: [StarterKit, Details], doc });
  const read = () => {
    const s = editor.selection as { anchor?: number; head?: number };
    return `sel ${s.anchor}-${s.head}`;
  };
  const state = signal(read());
  editor.on("selectionUpdate", () => state.set(read()));
  editor.on("transaction", () => state.set(read()));
  return (
    <View class="flex-1 pt-10 px-4 gap-2 bg-background">
      <Text testID="state">{state()}</Text>
      <RichEditor editor={editor} testID="editor" class="h-80 text-foreground" />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
