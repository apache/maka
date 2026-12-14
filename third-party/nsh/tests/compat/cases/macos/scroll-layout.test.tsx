import { expect, open, test } from "nsh/test";

test("layout reads the frame and a press follows the translated view", async () => {
  const app = await open("./ScrollLayout.tsx", { platform: "macos" });
  const first = app.layout("id:first")!;
  const second = app.layout("id:second")!;
  expect(second.x - first.x - first.width).toBe(8);
  await app.press("id:first");
  await app.waitFor("On");
  expect(app.layout("id:first")).toEqual(first);
  await app.press("id:first");
  await app.waitFor("Off");
  await app.scroll("id:scroller", 30);
  expect(app.layout("id:first")!.y).toBeLessThan(first.y);
  expect(app.layout("id:first")!.clipped).toBe(true);
});
