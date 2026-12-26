// A case of the API's test suite (docs/dev/compatibility.md): the rich text
// editor's session API of `nsh/base` without a view: schemas
// (`defineSchema`, `starterSchema` and `RichSchema`'s members), editors
// (`createRichEditor` with every plugin factory, `RichEditorSession`'s
// members), every command factory run and asked about, JSON transactions,
// `dispatchTransaction` taking over, and a `RichEditorPlugin`'s hooks.
// Each line shows one result; its script checks each.
import { Text, View, signal } from "nsh";
import {
  RichEditorPlugin,
  RichEditorSession,
  RichSchema,
  baseKeymap,
  chain,
  command,
  createRichEditor,
  defineSchema,
  first,
  history,
  inputRules,
  insertContent,
  insertText,
  keymap,
  lift,
  liftListItem,
  markRule,
  markdown,
  markdownRules,
  redo,
  selectAll,
  setBlockType,
  setMark,
  setNodeAttribute,
  setNodeSelection,
  setTextSelection,
  sinkListItem,
  splitListItem,
  starterKeymap,
  starterKit,
  starterSchema,
  textRule,
  textblockRule,
  toggleMark,
  typographyRules,
  undo,
  unsetMark,
  wrapIn,
  wrapInList,
  wrappingRule,
} from "nsh/base";

function App() {
  const lines = signal<string[]>([]);
  const keys = signal("Keys: none");
  const updates = signal(0);
  const revised = signal("");

  const run = () => {
    const out: string[] = [];
    const step = (name: string, f: () => string) => {
      try {
        out.push(`${name}: ${f()}`);
      } catch (e) {
        out.push(`${name}: threw ${(e as Error).message}`);
      }
    };

    const schema = starterSchema();
    const tiny = defineSchema({ nodes: { doc: { content: "paragraph+" }, paragraph: { content: "text*" }, text: {} } });
    step("Schema", () => `${tiny.nodes.join(",")} ${tiny.marks.length} ${tiny.topNode}`);
    step("Parse", () => `${tiny.parse("a\nb").content?.length} ${schema.parseMarkdown("# H").content?.[0].type}`);
    step("References", () => schema.serialize(schema.parseMarkdown("[Guide][doc]\n\n[doc]: /guide")).trim());
    step("Nested emphasis", () => {
      const md = schema.serialize(schema.parseMarkdown("**_Note_: save**"));
      const runs = schema.parseMarkdown(md).content?.[0].content;
      return runs?.map((run) => `${run.text}[${run.marks?.map((mark) => mark.type).sort().join(",")}]`).join("") ?? "";
    });
    step("Unicode spaces", () => {
      const md = schema.serialize(schema.parseMarkdown("**&#160;Plan&#12288;**"));
      const runs = schema.parseMarkdown(md).content?.[0].content;
      return `${md === "\u00a0**Plan**\u3000\n"} ${runs?.[1]?.text} ${runs?.[1]?.marks?.[0]?.type}`;
    });
    step("Link label", () => {
      const label = schema.parseMarkdown('[https://example.org](/guide "Guide")').content?.[0].content?.[0];
      const attrs = label?.marks?.[0].attrs;
      return `${label?.text} ${attrs?.href} ${attrs?.title}`;
    });
    step("URL labels", () => {
      const url = "https://example.org/file_name";
      const md = schema.serialize(schema.parseMarkdown(`[${url}](/doc)![${url}](/map.png)`));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.text === url} ${nodes[0]?.marks?.[0]?.attrs?.href} ${nodes[1]?.attrs?.alt === url} ${nodes[1]?.attrs?.src}`;
    });
    step("Destinations", () => {
      const md = schema.serialize(schema.parseMarkdown(String.raw`[guide](docs\\#intro)![plan](<My Docs\\#1.png>)`));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.marks?.[0].attrs?.href} ${nodes[1]?.attrs?.src}`;
    });
    step("Destination tabs", () => {
      const md = schema.serialize(schema.parseMarkdown("[doc](<a\tb>)![map](<c\td.png>)"));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.marks?.[0].attrs?.href === "a\tb"} ${nodes[1]?.attrs?.src === "c\td.png"}`;
    });
    step("Destination controls", () => {
      const md = schema.serialize(schema.parseMarkdown("[doc](<a\u000bb>)![map](c&#13;&#10;d.png)"));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.marks?.[0].attrs?.href === "a\u000bb"} ${nodes[1]?.attrs?.src === "c\r\nd.png"}`;
    });
    step("Title blank lines", () => {
      const md = schema.serialize(schema.parseMarkdown('[doc](/a "a&#10;&#10;b")![map](/b "c&#13;&#10;&#13;&#10;d")'));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.marks?.[0]?.attrs?.title === "a\n\nb"} ${nodes[1]?.attrs?.title === "c\r\n\r\nd"}`;
    });
    step("Label blank lines", () => {
      const md = schema.serialize(schema.parseMarkdown("[a&#10;&#10;b](/doc)![c&#13;&#10;&#13;&#10;d](/map.png)"));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.marks?.[0]?.attrs?.href} ${nodes[0]?.text === "a\n\nb"} ${nodes[1]?.attrs?.src} ${nodes[1]?.attrs?.alt === "c\r\n\r\nd"}`;
    });
    step("Literal entities", () => {
      const md = schema.serialize(schema.parseMarkdown('[doc](/&amp;copy;)![map](/&amp;#35;.png "&amp;amp;")'));
      const blocks = schema.parseMarkdown(md).content;
      const nodes = [blocks?.[0].content?.[0], blocks?.[1]];
      return `${nodes[0]?.marks?.[0].attrs?.href} ${nodes[1]?.attrs?.src} ${nodes[1]?.attrs?.title}`;
    });
    step("Paragraph indentation", () => {
      const text = [" # Title", "  - item", "    code", "\ttext"];
      const md = schema.serialize(schema.parse(text.join("\n")));
      const blocks = schema.parseMarkdown(md).content ?? [];
      return `${blocks.length} ${blocks.every((block, i) => block.type === "paragraph" && block.content?.[0]?.text === text[i])}`;
    });
    step("Paragraph trailing whitespace", () => {
      const text = "one  \ntwo\t";
      const doc = schema.check({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text }] }] });
      const runs = schema.parseMarkdown(schema.serialize(doc)).content?.[0]?.content;
      return `${runs?.length} ${runs?.[0]?.text === text}`;
    });
    step("Code span", () => {
      const md = schema.serialize(schema.parseMarkdown("`  a  `"));
      return `[${schema.parseMarkdown(md).content?.[0].content?.[0].text}]`;
    });
    step("Heading hashes", () => {
      const md = schema.serialize(schema.parseMarkdown("Issue ###\n---"));
      return schema.parseMarkdown(md).content?.[0].content?.[0].text ?? "";
    });
    step("Heading whitespace", () => {
      const md = schema.serialize(schema.parseMarkdown("## &#32;# Plan&#9;"));
      const title = schema.parseMarkdown(md).content?.[0];
      return `${title?.type} ${title?.attrs?.level} ${title?.content?.[0]?.text === " # Plan\t"}`;
    });
    step("Multiline heading", () => {
      const md = schema.serialize(schema.parseMarkdown("First\nsecond\n---"));
      const blocks = schema.parseMarkdown(md).content;
      const title = blocks?.[0];
      return `${blocks?.length} ${title?.type} ${title?.attrs?.level} ${title?.content?.[0]?.text === "First\nsecond"}`;
    });
    step("List item blocks", () => {
      const md = schema.serialize(schema.parseMarkdown("- # Title\n- > Quote\n- ~~~js\n  x\n  ~~~\n- - Nested"));
      const blocks = schema.parseMarkdown(md).content;
      const items = blocks?.[0]?.content;
      return `${blocks?.length} ${items?.map((item) => item.content?.[1]?.type).join(" ")}`;
    });
    step("Adjacent lists", () => {
      const md = schema.serialize(schema.parseMarkdown("1. First\n\n5) Next"));
      const lists = schema.parseMarkdown(md).content;
      return `${lists?.length} ${lists?.[0]?.attrs?.start} ${lists?.[1]?.attrs?.start}`;
    });
    step("Code language", () => {
      const md = schema.serialize(schema.parseMarkdown("~~~a`b\nhello\n~~~\n\n# After"));
      const blocks = schema.parseMarkdown(md).content;
      const code = blocks?.[0];
      return `${code?.type} ${code?.attrs?.language} ${code?.content?.[0]?.text} ${blocks?.[1]?.type}`;
    });
    step("Code language whitespace", () => {
      const md = schema.serialize(schema.parseMarkdown("~~~Objective&#32;C\none\n~~~\n\n~~~a&#10;b\ntwo\n~~~"));
      const blocks = schema.parseMarkdown(md).content;
      return `${blocks?.[0]?.attrs?.language} ${blocks?.[1]?.attrs?.language === "a\nb"} ${blocks?.[1]?.content?.[0]?.text}`;
    });
    step("Serialize", () => tiny.serialize(tiny.parse("a\nb"), "text").replace("\n", "|"));
    step("Check", () => schema.check({ type: "doc", content: [{ type: "heading", content: [{ type: "text", text: "x" }] }] }).content?.[0].attrs?.level as unknown as string);

    const watch = new RichEditorPlugin("watch")
      .filterTransaction((tr) => tr.meta?.block !== true)
      .appendTransaction(() => null)
      .captureKeys(["Mod-k"], (key) => keys.set(`Keys: ${key}`));
    watch.capturing = true;
    const editor = createRichEditor({
      schema,
      content: "# Title\n\nHello world",
      format: "markdown",
      plugins: [
        history({ depth: 50, newGroupDelay: 0 }),
        keymap({ "Mod-b": toggleMark("bold") }),
        baseKeymap(),
        starterKeymap(),
        inputRules([
          ...markdownRules(),
          ...typographyRules(),
          textRule("->$", "→"),
          markRule("==([^=]+)==$", "code"),
          wrappingRule("^\\s*>>\\s$", "blockquote"),
          textblockRule("^~~~$", "codeBlock"),
        ]),
        markdown({ paste: true }),
        watch,
      ],
    });
    const stopRevisions = editor.on("revision", ({ revision }) => {
      updates.set(updates() + 1);
      revised.set(`${revision === editor.revision} ${typeof stopRevisions}`);
    });

    step("Plugin", () => `${watch.key} ${watch.capturing}`);
    step("Classes", () => `${schema instanceof RichSchema} ${editor instanceof RichEditorSession}`);
    step("Blocks", () => `${editor.doc.content?.length} ${editor.isEmpty}`);
    step("Heading", () => `${editor.run(setTextSelection(2))} ${editor.isActive("heading", { level: 1 })}`);
    step("Bold", () => {
      editor.run(setTextSelection(8, 13));
      return `${editor.run(toggleMark("bold"))} ${editor.isActive("bold")} ${editor.can(toggleMark("bold"))}`;
    });
    step("Undo", () => `${editor.run(undo())} ${editor.isActive("bold")} ${editor.redoDepth}`);
    step("Redo", () => `${editor.run(redo())} ${editor.isActive("bold")}`);
    step("Marks", () => {
      editor.run(unsetMark("bold"));
      editor.run(setMark("italic"));
      return `${editor.isActive("bold")} ${editor.isActive("italic")}`;
    });
    step("Block", () => {
      const h2 = editor.run(setBlockType("heading", { level: 2 })) && editor.isActive("heading", { level: 2 });
      editor.run(setBlockType("paragraph"));
      return `${h2} ${editor.isActive("paragraph")}`;
    });
    step("Quote", () => {
      const wrapped = editor.run(wrapIn("blockquote")) && editor.isActive("blockquote");
      editor.run(lift());
      return `${wrapped} ${editor.isActive("blockquote")}`;
    });
    step("List", () => {
      const listed = editor.run(wrapInList("bulletList")) && editor.isActive("bulletList");
      const sink = editor.can(sinkListItem("listItem"));
      editor.run(liftListItem("listItem"));
      return `${listed} ${sink} ${editor.isActive("bulletList")}`;
    });
    step("Chain", () => `${editor.run(chain([selectAll(), insertText("Replaced")]))} ${editor.getText()}`);
    step("First", () => `${editor.run(first([wrapInList("orderedList"), selectAll()]))} ${editor.isActive("orderedList")}`);
    step("Filter", () => {
      const before = editor.revision;
      editor.dispatch({ steps: [{ stepType: "replace", from: 3, to: 3, slice: { content: [{ type: "text", text: "X" }] } }], meta: { block: true } });
      return `${editor.revision === before}`;
    });
    step("Decorations", () => {
      editor.setDecorations("watch", [{ from: 3, to: 5, kind: "inline", attrs: { class: "hl" } }]);
      return "set";
    });
    step("State", () => `${editor.state.selection.type} ${typeof editor.state.doc.type} ${editor.undoDepth > 0} ${editor.composing}`);

    const other = createRichEditor({ content: [{ type: "heading", attrs: { level: 1 }, content: [{ type: "text", text: "A" }] }], plugins: [starterKit()] });
    step("Attr", () => {
      other.run(setNodeAttribute(0, "level", 3));
      other.run(setTextSelection(1));
      return `${other.isActive("heading", { level: 3 })}`;
    });
    step("Split", () => `${other.run(command("splitBlock"))} ${other.doc.content?.length}`);
    step("Content", () => {
      other.setContent("Plain line");
      const plain = other.getText();
      other.setContent("**b**", "markdown");
      return `${plain} ${other.getMarkdown().trim()}`;
    });
    step("Html", () => {
      const html = createRichEditor({ content: "<h2>T</h2><p>a <em>b</em></p>", format: "html", plugins: [starterKit()] });
      return html.getHTML();
    });
    step("Insert", () => {
      other.run(setTextSelection(1));
      other.run(insertContent("x"));
      other.insertContent("y");
      const markdownInsert = createRichEditor({ content: "ab", plugins: [starterKit()] });
      markdownInsert.run(setTextSelection(2));
      markdownInsert.insertContent("X", "markdown");
      const jsonInsert = createRichEditor({ content: "ab", plugins: [starterKit()] });
      jsonInsert.run(setTextSelection(2));
      jsonInsert.insertContent({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "Z" }] }] });
      return `${other.getText()} ${markdownInsert.getText()} ${jsonInsert.getText()}`;
    });
    step("Dispatch", () => {
      other.dispatch({ steps: [], selection: { type: "all" } });
      return `${other.selection.type} ${other.textBetween(0, 3)}`;
    });

    const rules = createRichEditor({ content: [{ type: "paragraph" }, { type: "horizontalRule" }], plugins: [] });
    step("Node", () => `${rules.run(setNodeSelection(2))} ${rules.selection.type}`);

    const items = createRichEditor({ content: "- one", format: "markdown", plugins: [] });
    step("Items", () => {
      items.run(setTextSelection(6));
      return `${items.run(splitListItem("listItem"))} ${items.can(sinkListItem("listItem"))}`;
    });

    const taken = createRichEditor({ content: "a", plugins: [] });
    let seen = 0;
    taken.dispatchTransaction = (tr) => {
      seen += 1;
      taken.applyTransaction(tr);
    };
    step("Takeover", () => `${taken.run(insertText("b"))} ${seen} ${taken.getText()}`);
    taken.dispatchTransaction = null;

    // A plugin's transaction hooks read their editor: the state from before the transaction.
    step("Hooks", () => {
      const read: string[] = [];
      let asked: RichEditorSession | undefined;
      const reader = new RichEditorPlugin("reader")
        .filterTransaction(() => {
          if (asked) read.push(`filter:${asked.getText()}`);
          return true;
        })
        .appendTransaction(() => {
          if (asked) read.push(`append:${asked.getText()}`);
          return null;
        });
      asked = createRichEditor({ content: "a", plugins: [reader] });
      return `${asked.run(insertText("b"))} ${read.join(" ")} ${asked.getText()}`;
    });

    step("Empty", () => `${createRichEditor().isEmpty}`);
    // Page geometry and handle drags need a mounted view: without one they answer nothing and do nothing.
    step("Page", () => {
      const loose = createRichEditor({ content: "ab" });
      loose.dragBlock(0, { x: 0, y: 0 });
      loose.dragTo({ x: 0, y: 40 });
      loose.endDrag();
      return `${loose.pageCoordsAtPos(1)} ${loose.posAtPageCoords({ x: 0, y: 0 })} ${loose.getText()}`;
    });
    // A position outside the document is a RangeError (ProseMirror's), an unknown command a TypeError; `null` is an answer.
    step("Positions", () => {
      const doc = createRichEditor({ content: "ab", plugins: [] });
      // One paragraph of two characters: positions 0 to 4.
      const size = 4;
      const caught = (f: () => unknown) => {
        try {
          f();
          return "none";
        } catch (e) {
          return (e as Error).name;
        }
      };
      return [
        (doc.resolve(1) as { parent: string }).parent,
        doc.nodeAt(size) === null,
        caught(() => doc.resolve(size + 1)),
        caught(() => doc.nodeAt(99)),
        caught(() => doc.coordsAtPos(99)),
        caught(() => doc.findParentNode("paragraph", 99)),
        caught(() => doc.run(command("noSuchCommand"))),
        caught(() => doc.can(setBlockType("noSuchNode"))),
      ].join(" ");
    });
    step("Error", () => {
      try {
        createRichEditor({ schema: tiny, plugins: [keymap({ "Mod-b": toggleMark("bold") })] });
        return "none";
      } catch {
        return "thrown";
      }
    });
    lines.set(out);
  };

  return (
    <View style={{ flex: 1, paddingTop: 60, paddingLeft: 20, gap: 4 }}>
      <View onPress={run}><Text>RunSession</Text></View>
      <Text>{keys()}</Text>
      <Text>{`Updates: ${updates() > 0} ${revised()}`}</Text>
      {() => lines().map((line) => <Text>{line}</Text>)}
    </View>
  );
}

export default App;
