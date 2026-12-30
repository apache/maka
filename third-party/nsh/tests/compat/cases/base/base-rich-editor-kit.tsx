// A case of the API's test suite (docs/dev/compatibility.md): the rich text
// editor's extensions of `nsh/base` without a view: the built-in
// extensions' classes (`StarterKit`, `Bold`, ...) with `configure` and
// `extend`, `RichExtension`, `defineExtension`, `richExtension` and
// `createRichEditor({ extensions, editable })`. Each line shows one result;
// its script checks each.
import { Text, View, signal } from "nsh";
import {
  Blockquote,
  Bold,
  BulletList,
  Code,
  CodeBlock,
  CodeBlockHighlight,
  Document,
  HardBreak,
  Heading,
  Highlight,
  History,
  HorizontalRule,
  Italic,
  ListItem,
  ListKeymap,
  OrderedList,
  Paragraph,
  RichExtension,
  RichImage,
  RichLink,
  StarterKit,
  Strike,
  Subscript,
  Superscript,
  TaskItem,
  TaskList,
  TextAlign,
  RichTextStyle,
  TrailingNode,
  Typography,
  Underline,
  command,
  createRichEditor,
  defineExtension,
  insertText,
  richExtension,
  setTextSelection,
  starterSchema,
  suggestion,
  textRule,
  toggleMark,
} from "nsh/base";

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
    step("Kit", () => {
      const editor = createRichEditor({ extensions: [StarterKit], content: "Hello" });
      const selected = editor.run(setTextSelection(1, 6));
      const bold = editor.run(command("toggleBold"));
      return `${selected} ${bold} ${editor.isActive("bold")}`;
    });
    step("Configure", () => {
      const editor = createRichEditor({
        extensions: [StarterKit.configure({ bold: false, heading: { levels: [1, 2] } })],
        content: "Title",
      });
      let bold = "ran";
      try {
        editor.can(command("toggleBold"));
      } catch (e) {
        bold = e instanceof TypeError ? "unknown" : "other";
      }
      return `${editor.can(command("toggleHeading", { level: 3 }))} ${editor.can(command("toggleHeading", { level: 2 }))} ${bold}`;
    });
    step("Block image", () => {
      const html = '<p>a</p><img src="a.png"><p>b</p>';
      const read = (extensions: RichExtension[]) => {
        const editor = createRichEditor({ extensions });
        editor.setContent(html, "html");
        return editor.getHTML() === html;
      };
      return `${read([StarterKit.configure()])} ${read([StarterKit.configure({ image: { inline: true } })])}`;
    });
    step("Inline image saved", () => {
      const html = '<p>a <img src="a.png"> b</p>';
      const inline = createRichEditor({ extensions: [StarterKit.configure({ image: { inline: true } })] });
      inline.setContent(html, "html");
      const json = inline.getJSON();
      const block = createRichEditor({ extensions: [StarterKit.configure()], content: json });
      const created = block.getHTML();
      block.setContent(json);
      const object = block.getHTML();
      block.setContent(JSON.stringify(json), "json");
      const text = block.getHTML();
      block.setContent(inline.getHTML(), "html");
      return `${created === object && object === text && text === block.getHTML()} ${created}`;
    });
    step("Extension", () => {
      const bold: RichExtension = Bold.configure({});
      return `${bold.name} ${bold.type} ${bold.priority} ${bold instanceof RichExtension}`;
    });
    step("Extend", () => {
      const underline = Underline.extend({
        priority: 200,
        addKeyboardShortcuts: () => ({ "Mod-Alt-u": toggleMark("underline") }),
      });
      const editor = createRichEditor({
        extensions: [StarterKit.configure({ underline: false }), underline],
      });
      return `${underline.priority} ${underline.name} ${editor.isEditable}`;
    });
    step("Define", () => {
      const shout = defineExtension({
        name: "shout",
        addOptions: () => ({ word: "HEY" }),
        addCommands: (options) => ({ shout: insertText(options.word) }),
        addInputRules: () => [textRule("!!$", "‼")],
        addKeyboardShortcuts: () => ({ "Mod-Alt-h": command("shout") }),
      });
      const editor = createRichEditor({
        extensions: [StarterKit, shout.configure({ word: "HI" })],
        content: "x",
      });
      editor.run(setTextSelection(2));
      editor.run(command("shout"));
      return `${(shout.options as { word: string }).word} ${shout.type} ${editor.getText().trim()}`;
    });
    step("Suggest", () => {
      // An extension returns its plugins as a list, a `suggestion(...)` among them.
      const slash = defineExtension({
        name: "slashCommand",
        priority: 1000,
        addProseMirrorPlugins: () => [suggestion({ key: "slash", char: "/" })],
      });
      const editor = createRichEditor({ extensions: [StarterKit, slash], content: "x" });
      editor.run(setTextSelection(2));
      // A trigger follows a space or starts the text.
      editor.run(insertText(" /"));
      const state = editor.suggestion("slash");
      return `${state?.active} ${state?.query === ""}`;
    });
    step("Named", () => {
      const text = richExtension("text").name;
      let missing = "found";
      try {
        richExtension("nope");
      } catch {
        missing = "threw";
      }
      return `${text} ${missing}`;
    });
    step("Editable", () => {
      const editor = createRichEditor({ extensions: [StarterKit], editable: false });
      return `${editor.isEditable}`;
    });
    step("Both", () => {
      createRichEditor({ extensions: [StarterKit], schema: starterSchema() });
      return "made";
    });
    step("Duplicate", () => {
      createRichEditor({ extensions: [StarterKit, Bold] });
      return "made";
    });
    step("Classes", () =>
      [
        StarterKit,
        Document,
        Paragraph,
        Heading,
        Blockquote,
        BulletList,
        OrderedList,
        ListItem,
        TaskList,
        TaskItem,
        CodeBlock,
        CodeBlockHighlight,
        HardBreak,
        HorizontalRule,
        RichImage,
        Bold,
        Italic,
        Strike,
        Code,
        Underline,
        RichLink,
        Highlight,
        Subscript,
        Superscript,
        RichTextStyle,
        TextAlign,
        History,
        TrailingNode,
        Typography,
        ListKeymap,
      ]
        .map((extension) => extension.configure().name)
        .join(","),
    );
    step("Language", () => {
      // The language of code blocks naming none (Tiptap's `defaultLanguage`).
      type Options = { defaultLanguage: string | null };
      const plain = CodeBlockHighlight.configure().options as Options;
      const rust = CodeBlockHighlight.configure({ defaultLanguage: "rust" }).options as Options;
      const editor = createRichEditor({
        extensions: [StarterKit.configure({ codeBlockHighlight: { defaultLanguage: "rust" } })],
        content: "x",
      });
      return `${plain.defaultLanguage} ${rust.defaultLanguage} ${editor.isEditable}`;
    });
    lines.set(out);
  };

  return (
    <View style={{ flex: 1, paddingTop: 60, paddingLeft: 20, gap: 4 }}>
      <View onPress={run}><Text>RunKit</Text></View>
      {() => lines().map((line) => <Text>{line}</Text>)}
    </View>
  );
}

export default App;
