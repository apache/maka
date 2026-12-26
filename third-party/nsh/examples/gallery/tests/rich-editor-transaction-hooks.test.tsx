// `filterTransaction` and `appendTransaction` of a `RichEditorPlugin` read
// the editor they belong to: its state from before the transaction, as
// `view.state` is in ProseMirror's hooks. They do not change it.
import {
  RichEditorPlugin,
  StarterKit,
  createRichEditor,
  insertContentAt,
  insertText,
  toggleMark,
  type RichEditorSession,
} from "nsh/base";
import { expect, test } from "nsh/test";

const editorOf = (plugin: RichEditorPlugin, content = "") =>
  createRichEditor({ extensions: [StarterKit], plugins: [plugin], content });

const textStep = (pos: number, text: string) => ({
  steps: [{ stepType: "replace", from: pos, to: pos, slice: { content: [{ type: "text", text }] } }],
});

test("filterTransaction reads the editor from before the transaction", () => {
  const seen: unknown[] = [];
  let editor: RichEditorSession | undefined;
  const plugin = new RichEditorPlugin("reader").filterTransaction(() => {
    if (editor) {
      seen.push([editor.getText(), editor.selection.anchor, editor.isActive("paragraph"), editor.can(toggleMark("bold"))]);
      editor.getJSON();
    }
    return true;
  });
  editor = editorOf(plugin);
  expect(editor.run(insertContentAt(1, "a"))).toBe(true);
  expect(editor.run(insertContentAt(2, "b"))).toBe(true);
  expect(editor.getText()).toBe("ab");
  expect(seen).toEqual([
    ["", 1, true, true],
    ["a", 2, true, true],
  ]);
});

test("appendTransaction reads the editor from before the transactions", () => {
  const seen: unknown[] = [];
  let editor: RichEditorSession | undefined;
  const plugin = new RichEditorPlugin("reader").appendTransaction((trs, state) => {
    if (!editor || !trs.some((tr) => tr.docChanged) || editor.getText() !== "") return null;
    seen.push([editor.getText(), state.doc.content?.[0]?.content?.[0]?.text]);
    return textStep(2, "!");
  });
  editor = editorOf(plugin);
  expect(editor.run(insertContentAt(1, "a"))).toBe(true);
  expect(editor.getText()).toBe("a!");
  expect(seen[0]).toEqual(["", "a"]);
});

test("every call that asks the hooks lets them read the editor", () => {
  const seen: string[] = [];
  let editor: RichEditorSession | undefined;
  const plugin = new RichEditorPlugin("reader").filterTransaction(() => {
    if (editor) seen.push(editor.getText());
    return true;
  });
  editor = editorOf(plugin);
  editor.setContent("one");
  editor.dispatch(textStep(1, "x"));
  editor.setDecorations("reader", [{ from: 1, to: 2, kind: "inline" }]);
  editor.pasteText("p");
  editor.pasteHTML("<p>h</p>");
  editor.applyTransaction(textStep(1, "y"));
  expect(seen.length).toBe(6);
  expect(seen.slice(0, 3)).toEqual(["", "one", "xone"]);
});

test("a hook does not change the editor it is asked about", () => {
  const answers: unknown[] = [];
  let editor: RichEditorSession | undefined;
  let other: RichEditorSession | undefined;
  const attempt = (change: () => unknown) => {
    try {
      answers.push(change());
    } catch {
      answers.push("threw");
    }
  };
  const plugin = new RichEditorPlugin("writer").filterTransaction(() => {
    if (!editor || !other) return true;
    attempt(() => editor!.run(insertText("no")));
    attempt(() => editor!.pasteText("no"));
    attempt(() => editor!.pasteHTML("<p>no</p>"));
    attempt(() => editor!.setDecorations("writer", []));
    attempt(() => editor!.setContent("no"));
    attempt(() => editor!.applyTransaction(textStep(1, "no")));
    // Another editor is the hook's to change.
    attempt(() => other!.run(insertText("yes")));
    return true;
  });
  editor = editorOf(plugin);
  other = createRichEditor({ extensions: [StarterKit] });
  expect(editor.run(insertContentAt(1, "a"))).toBe(true);
  expect(answers).toEqual([false, false, false, "threw", "threw", "threw", true]);
  expect(editor.getText()).toBe("a");
  expect(other.getText()).toBe("yes");
});
