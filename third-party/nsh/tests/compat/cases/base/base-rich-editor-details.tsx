// A case of the API's test suite (docs/dev/compatibility.md): the rich text
// editor's `Details` extension of `nsh/base` without a view: the extension
// class, the three nodes it brings (`details`, `detailsSummary`,
// `detailsContent`), its `open` attribute, and the HTML it reads and
// writes. Each line shows one result; its script checks each.
import { Text, View, signal } from "nsh";
import { Details, StarterKit, createRichEditor, insertContentAt } from "nsh/base";

const content = {
  type: "doc",
  content: [
    {
      type: "details",
      attrs: { open: false },
      content: [
        { type: "detailsSummary", content: [{ type: "text", text: "More" }] },
        {
          type: "detailsContent",
          content: [{ type: "paragraph", content: [{ type: "text", text: "Inside" }] }],
        },
      ],
    },
  ],
};

function App() {
  const lines = signal<string[]>([]);

  const run = () => {
    const out: string[] = [];
    const step = (name: string, f: () => string) => {
      try {
        out.push(`${name}: ${f()}`);
      } catch {
        out.push(`${name}: threw`);
      }
    };
    step("Extension", () => {
      const details = Details.configure();
      return `${details.name} ${details.type}`;
    });
    step("HTML", () => {
      const editor = createRichEditor({ extensions: [StarterKit, Details], content });
      return editor.getHTML();
    });
    step("Open", () => {
      const editor = createRichEditor({
        extensions: [StarterKit, Details],
        content: {
          type: "doc",
          content: [{ ...content.content[0], attrs: { open: true } }],
        },
      });
      const doc = editor.getJSON() as { content: { attrs?: { open?: boolean } }[] };
      return `${doc.content[0].attrs?.open}`;
    });
    step("Text", () => {
      const editor = createRichEditor({ extensions: [StarterKit, Details], content });
      return editor.getText().trim().replace(/\s+/g, " ");
    });
    step("Closed", () => {
      // A closed block keeps its summary and its content in the document:
      // the fold is the view's, so the text is all there.
      const editor = createRichEditor({ extensions: [StarterKit, Details], content });
      const doc = editor.getJSON() as {
        content: { content: { type: string }[] }[];
      };
      return doc.content[0].content.map((node) => node.type).join(",");
    });
    step("Insert", () => {
      // A block does not fit in a title line, and splitting the fold to
      // make room leaves a half short of its content: the block goes after
      // the fold, which stays one fold with what it held.
      const editor = createRichEditor({ extensions: [StarterKit, Details], content });
      const rule = { type: "horizontalRule" };
      editor.run(insertContentAt(3, rule));
      const doc = editor.getJSON() as { content: { type: string }[] };
      const folds = doc.content.filter((node) => node.type === "details").length;
      return `${doc.content.map((node) => node.type).join(",")} folds=${folds}`;
    });
    step("Without", () => {
      // `StarterKit` alone has no such node: the document does not fit.
      createRichEditor({ extensions: [StarterKit], content });
      return "made";
    });
    lines.set(out);
  };

  return (
    <View style={{ flex: 1, paddingTop: 60, paddingLeft: 20, gap: 4 }}>
      <View onPress={run}>
        <Text>RunDetails</Text>
      </View>
      {() => lines().map((line) => <Text>{line}</Text>)}
    </View>
  );
}

export default App;
