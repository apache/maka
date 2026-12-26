// Run with --target android: a tap on an `Editor`'s text is the editor's,
// with the software keyboard up: its caret sink is a 1 px input under no
// tap, and a scroll view took such a tap as one outside the focused input,
// which only dismisses the keyboard (`keyboardShouldPersistTaps`).
import { expect, open, test } from "nsh/test";

test("a tap on another line of the editor being edited keeps its focus and keyboard", async () => {
  const app = await open("./EditorTaps.tsx");
  await app.drag("text:const x = 1;", { x: 0, y: 0 });
  await app.waitFor("text:focus:1 blur:0");
  await app.waitFor("text:keyboard:up");
  await app.drag("text:const y = 2;", { x: 0, y: 0 });
  await app.wait(800);
  expect(app.shows("text:focus:1 blur:0")).toBe(true);
  expect(app.shows("text:keyboard:up")).toBe(true);
});

test("a tap on a read-only editor takes the focus from a typing field", async () => {
  const app = await open("./EditorTaps.tsx");
  await app.press("id:flip");
  await app.waitFor("text:mode:read-only");
  await app.type("id:field", "");
  await app.waitFor("text:keyboard:up");
  await app.drag("text:const x = 1;", { x: 0, y: 0 });
  await app.waitFor("text:focus:1 blur:0");
  await app.waitFor("text:keyboard:down");
});
