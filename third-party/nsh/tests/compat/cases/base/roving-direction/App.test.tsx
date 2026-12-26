import { expect, open, test } from "nsh/test";

test("horizontal tabs move left and right according to their local direction", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 400, height: 300 });
  const x = (id: string) => app.layout(`id:${id}`)!.x;
  expect(x("tab-B") < x("tab-C")).toBe(true);
  await app.keyboard.press("tab");
  await app.keyboard.press("right");
  expect(app.texts()).toContain("Selected C");
  await app.keyboard.press("left");
  expect(app.texts()).toContain("Selected B");
  await app.press("Flip");
  expect(x("tab-C") < x("tab-B")).toBe(true);
  await app.keyboard.press("tab");
  await app.keyboard.press("left");
  expect(app.texts()).toContain("Selected C");
  await app.keyboard.press("right");
  expect(app.texts()).toContain("Selected B");
  await app.keyboard.press("right");
  expect(app.texts()).toContain("Selected A");
});
