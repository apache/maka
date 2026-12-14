// Run with --target android. A touch in a view's hit slop reaches the view
// when the views over that point take no touches (`pointerEvents: "none"`),
// as on iOS: the gallery's Hit slop demo draws a backdrop over its stage and
// a ring around the dot, and a touch beside the dot went to neither.
import { expect, open, test } from "nsh/test";

test("a touch in a hit slop goes through views that take none", async () => {
  const app = await open("./CoveredSlop.tsx");
  await app.waitFor("taps=0");
  // Real touches where the finger lands (`press` needs a pressable view).
  await app.drag("id:right", { x: 0, y: 0 });
  await app.waitFor("taps=1");
  await app.drag("id:below", { x: 0, y: 0 });
  await app.waitFor("taps=2");
  // Past the slop, the touch reaches nothing.
  await app.drag("id:far", { x: 0, y: 0 });
  await app.wait(500);
  expect(app.shows("taps=2")).toBe(true);
});
