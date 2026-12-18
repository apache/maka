// Run with --target android. A press on a view that takes no presses goes
// to the views around it, never to a sibling under it (#3866), as on iOS
// and the web: a view or a text over a button keeps the press from it, and
// a sheet's text, a plain view in it and the panel keep it open (the
// backdrop is under the panel). A text in a button still presses the
// button, and the backdrop around the panel still closes the sheet.
import { expect, open, test } from "nsh/test";

test("a press on what takes none never reaches a sibling under it", async () => {
  const app = await open("./CoveredPress.tsx");
  // Real touches where the finger lands (`press` needs a pressable view).
  await app.drag("id:cover", { x: 0, y: 0 });
  await app.drag("id:coverText", { x: 0, y: 0 });
  await app.wait(500);
  expect(app.shows("Under: 0")).toBe(true);

  await app.press("id:show");
  await app.waitFor("Open: yes");
  await app.wait(800);
  await app.drag("id:label", { x: 0, y: 0 });
  await app.drag("id:plain", { x: 0, y: 0 });
  await app.wait(500);
  expect(app.shows("Open: yes")).toBe(true);
  expect(app.shows("Closed by: none")).toBe(true);
  await app.press("id:buttonLabel");
  await app.waitFor("Button: 1");
  expect(app.shows("Open: yes")).toBe(true);

  // Above the panel, the finger lands on the backdrop.
  await app.drag("text:Under: 0", { x: 0, y: 0 });
  await app.waitFor("Closed by: backdropPress");
});
