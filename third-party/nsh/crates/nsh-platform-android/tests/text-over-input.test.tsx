// Run with --target android. A `Text` with `pointerEvents: "none"` (or
// `box-none`) in its style lets a tap through to the input under it, as a
// `View` with it does and as on iOS (#6144); one that takes touches keeps
// them.
import { expect, open, test } from "nsh/test";

test("a tap on a text that takes no touches focuses the input under it", async () => {
  const app = await open("./TextOverInput.tsx");
  await app.waitFor("text:log:");
  // Real touches where the finger lands, at each hint's center.
  await app.drag("id:none-hint", { x: 0, y: 0 });
  await app.waitFor("text:log:none");
  await app.drag("id:box-none-hint", { x: 0, y: 0 });
  await app.waitFor("text:log:none,box-none");
  await app.drag("id:wrapped-hint", { x: 0, y: 0 });
  await app.waitFor("text:log:none,box-none,wrapped");
  // A text that takes touches covers the input: no focus.
  await app.drag("id:auto-hint", { x: 0, y: 0 });
  await app.wait(500);
  expect(app.shows("text:log:none,box-none,wrapped")).toBe(true);
  expect(app.shows("text:log:none,box-none,wrapped,auto")).toBe(false);
});
