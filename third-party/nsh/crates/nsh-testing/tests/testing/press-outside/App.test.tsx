import { expect, open, test } from "nsh/test";

test("a press tells an overlay's onPressOutside where the finger went down", async () => {
  const app = await open("./App.tsx");
  await app.press("id:button");
  expect(app.shows("Outside: 282 30")).toBe(true);
});

test("a press at a position tells it that point", async () => {
  const app = await open("./App.tsx");
  await app.press("id:button", { position: { x: 4, y: 6 } });
  expect(app.shows("Outside: 260 22")).toBe(true);
});

test("a secondary click outside an overlay only closes it: no menu opens", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.rightClick("id:row");
  expect(app.shows("Outside: 60 154")).toBe(true);
  expect(app.shows("Menus: 0")).toBe(true);
});
