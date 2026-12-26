// Run with --target android. A table's hit layer takes the presses over the
// inputs in its cells and passes them on: the press focuses the input and
// puts the caret where it landed, as a tap on an uncovered input does
// (#7700).
import { expect, open, test } from "nsh/test";

test("a tap on an input in a table's cell places its caret", async () => {
  const app = await open("./PressCaret.tsx");
  // A real touch in the middle (`press` asks for a view nothing covers).
  await app.drag("id:plain", { x: 0, y: 0 });
  await app.waitFor("text:caret:plain 2-2");
});

test("a tap that focuses an input with selectTextOnFocus keeps all of it selected", async () => {
  const app = await open("./PressCaret.tsx");
  await app.drag("id:select", { x: 0, y: 0 });
  await app.waitFor("text:caret:select 0-4");
  await app.wait(300);
  expect(app.shows("text:caret:select 0-4")).toBe(true);
});
