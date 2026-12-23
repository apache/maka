import { expect, open, test } from "nsh/test";

// A press of a row gives the table the focus, and a press that selects the
// text under it takes the focus back: the table's keys (the arrows, the
// copy shortcut) stop acting (#6664).
test("a selection outside a table takes its keys", async () => {
  const app = await open("./DataTableFocus.tsx", { width: 500, height: 400 });
  await app.press("text:Row 1");
  await app.waitFor("Row: 0");
  await app.keyboard.press("mod+c");
  expect(app.clipboard()).toBe("Row 1\tCell A");
  await app.keyboard.press("down");
  await app.waitFor("Row: 1");
  await app.drag("text:Selectable text outside table", { x: -150, y: 0 });
  await app.waitFor("text:/^Selected: .+/");
  await app.keyboard.press("up");
  await app.wait(300);
  expect(app.shows("Row: 1")).toBe(true);
});
