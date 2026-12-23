import { expect, open, test } from "nsh/test";

test("Return during a composition commits it and does not submit", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.type("id:raw", "hel");
  await app.compose("id:raw", "ni");
  await app.keyboard.press("enter");
  await app.wait(300);
  expect(app.texts()).toContain("raw=0");
  expect(app.value("id:raw")).toBe("helni");
});

test("Return after the composition ends submits", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.type("id:raw", "hel");
  await app.keyboard.press("enter");
  await app.wait(300);
  expect(app.texts()).toContain("raw=1");
});
