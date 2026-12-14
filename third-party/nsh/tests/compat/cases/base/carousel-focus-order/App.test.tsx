import { expect, open, test } from "nsh/test";

test("leaving a carousel reports blur before entering the next carousel", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.keyboard.press("tab");
  expect(app.texts()).toContain("focus first");
  await app.keyboard.press("tab");
  expect(app.texts()).toContain("focus first, blur first, focus second");
  await app.keyboard.press("shift+tab");
  expect(app.texts()).toContain("focus first, blur first, focus second, blur second, focus first");
});
