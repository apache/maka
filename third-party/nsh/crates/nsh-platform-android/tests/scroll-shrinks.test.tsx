// Run with --target android: ScrollView clamps to the height it has while a layout animation moves it to another.
import { expect, open, test } from "nsh/test";

/** Past the layout animations (200 ms). */
const settle = () => new Promise((resolve) => setTimeout(resolve, 800));

test("a list at its end stays there as its content and its height shrink together", async () => {
  const app = await open("./ScrollShrinks.tsx");
  await app.waitFor("0 from the end of 3000");
  await app.press("id:shrink");
  await settle();
  expect(app.texts()).toContain("0 from the end of 2000");
});

test("a scroll cut short by the list's height is not made up as content comes later", async () => {
  const app = await open("./ScrollShrinks.tsx");
  await app.waitFor("0 from the end of 3000");
  await app.press("id:grow-and-shrink");
  await settle();
  expect(app.texts()).toContain("0 from the end of 3000");
  const row = app.layout("row 19").y;
  await app.press("id:append");
  await settle();
  expect(app.layout("row 19").y).toBe(row);
});
