// Run with --target android. With `keyboardShouldPersistTaps="handled"`, a
// tap that a button handles leaves the field editing and the keyboard up,
// also when a view that takes no touches (`pointerEvents: none`, as an
// icon drawn over its button) is on top where the finger lands. A tap on
// empty space still ends the editing.
import { expect, open, test } from "nsh/test";

test("a handled tap keeps the keyboard, through a view that takes no touches", async () => {
  const app = await open("./HandledTaps.tsx");
  await app.type("id:field", "note");
  await app.waitFor("Focused: yes");
  await app.press("id:button");
  await app.waitFor("Presses: 1");
  await app.wait(500);
  expect(app.shows("Focused: yes")).toBe(true);
  await app.press("id:covered");
  await app.waitFor("Presses: 2");
  await app.wait(500);
  expect(app.shows("Focused: yes")).toBe(true);
  // A real touch on empty space (`press` needs a pressable view).
  await app.drag("id:blank", { x: 0, y: 0 });
  await app.waitFor("Focused: no");
});
