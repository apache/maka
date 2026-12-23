// A key a plugin's `captureKeys` took goes back to the editor when the
// handler returns `false` (ProseMirror's `handleKeyDown` returning
// `false`), once JS answered; one the document changed under meanwhile is
// dropped, so a hand-back never acts on a place the user has left.
import { expect, open, test } from "nsh/test";

const openEditor = async () => {
  const app = await open("./fixtures/rich-editor-capture-keys.tsx");
  await app.type("id:editor", "abc");
  await app.waitFor("text:text: [abc]");
  await app.waitFor("text:sel: 4");
  return app;
};

test("a key the handler takes stays taken", async () => {
  const app = await openEditor();
  await app.keyboard.press("left");
  await app.waitFor("text:log: ArrowLeft");
  expect(app.shows("text:sel: 4")).toBe(true);
});

test("a key the handler returns false for goes to the editor", async () => {
  const app = await openEditor();
  await app.keyboard.press("backspace");
  await app.waitFor("text:log: Backspace");
  await app.waitFor("text:text: [ab]");
});

test("a hand-back the document changed under is dropped", async () => {
  const app = await openEditor();
  await app.press("id:type-first");
  await app.keyboard.press("backspace");
  await app.waitFor("text:text: [abcx]");
  await app.keyboard.press("backspace");
  await app.waitFor("text:text: [abc]");
  expect(app.shows("text:log: Backspace Backspace")).toBe(true);
});
