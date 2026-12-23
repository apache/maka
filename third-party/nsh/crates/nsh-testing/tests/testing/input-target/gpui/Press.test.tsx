import { expect, open, test } from "nsh/test";

test("quick presses in a row count up as a double and a triple click", async () => {
  const app = await open("./Press.tsx", { platform: "macos", width: 300, height: 300 });
  await app.press("pad");
  await app.press("pad");
  await app.press("pad");
  await app.waitFor("text:clicks: 1 2 3");
});

test("drags that do not move count as clicks do", async () => {
  const app = await open("./Press.tsx", { platform: "macos", width: 300, height: 300 });
  await app.drag("pad", { x: 0, y: 0 });
  await app.drag("pad", { x: 0, y: 0 });
  await app.waitFor("text:clicks: 1 2");
});

test("a long press starts no run of clicks", async () => {
  const app = await open("./Press.tsx", { platform: "macos", width: 300, height: 300 });
  await app.longPress("pad");
  await app.press("pad");
  await app.waitFor("text:clicks: 1 1");
});
