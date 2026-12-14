// A tap on a read-only `Editor` focuses it without the software keyboard
// (nsh#5492), and flipping `readOnly` while it has the focus keeps the
// focus, with no blur or focus reported for it (nsh#5499): UIKit resigns a
// focused text view whose `editable` changes, and the editor's caret sink
// takes the focus back. A simulator with a hardware keyboard attached shows
// no software keyboard: then only the focus is checked.
import { expect, open, test } from "nsh/test";

test("a focused read-only editor keeps the focus when readOnly flips", async () => {
  const app = await open("./EditorReadOnly.tsx");
  // A software keyboard comes up for a plain input first: else the
  // simulator has a hardware one.
  await app.type("id:probe", "");
  await app.wait(500);
  const softKeyboard = app.shows("text:keyboard:up");
  await app.drag("text:const x = 1;", { x: 0, y: 0 });
  await app.waitFor("text:focus:1 blur:0");
  await app.wait(800);
  expect(app.shows("text:keyboard:down")).toBe(true);

  await app.press("id:flip");
  await app.waitFor("text:mode:editable");
  await app.wait(500);
  expect(app.shows("text:focus:1 blur:0")).toBe(true);

  await app.press("id:flip");
  await app.waitFor("text:mode:read-only");
  await app.wait(500);
  expect(app.shows("text:focus:1 blur:0")).toBe(true);
  expect(app.shows("text:keyboard:down")).toBe(true);

  // And once more, to editable: the keyboard comes up for it.
  await app.press("id:flip");
  await app.waitFor("text:mode:editable");
  await app.wait(500);
  expect(app.shows("text:focus:1 blur:0")).toBe(true);
  if (softKeyboard) expect(app.shows("text:keyboard:up")).toBe(true);
});
