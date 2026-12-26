import { expect, open, test } from "nsh/test";

test("a dialog stays the same dialog while `open` runs again and stays true", async () => {
  const app = await open("./App.tsx");
  await app.press("id:open");
  await app.waitFor("Tab a");
  for (let i = 0; i < 4; i++) await app.press("id:next");
  await app.waitFor("Tab a");
  expect(app.texts()).toContain("mounts:1");
});

test("a dialog closed by the app opens again with new content", async () => {
  const app = await open("./App.tsx");
  await app.press("id:open");
  await app.waitFor("Tab a");
  await app.keyboard.press("escape");
  await app.waitFor("Tab a", { state: "gone" });
  await app.press("id:open");
  await app.waitFor("Tab a");
  expect(app.texts()).toContain("mounts:2");
});
