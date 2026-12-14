import { expect, open, test } from "nsh/test";

test("slider geometry and arrows use the track's local direction", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 400, height: 300 });
  const x = (id: string) => app.layout(`id:${id}`)!.x;
  expect(x("start-thumb") < x("end-thumb")).toBe(true);
  await app.press("Flip");
  expect(x("start-thumb") > x("end-thumb")).toBe(true);
  await app.keyboard.press("tab");
  await app.keyboard.press("left");
  expect(app.texts()).toContain("Value 55");
  await app.keyboard.press("right");
  expect(app.texts()).toContain("Value 50");
  await app.keyboard.press("home");
  expect(app.texts()).toContain("Value 0");
  expect(x("single-thumb") - x("single") > 180).toBe(true);
  await app.keyboard.press("end");
  expect(app.texts()).toContain("Value 100");
  expect(x("single-thumb") - x("single") < 20).toBe(true);
});
