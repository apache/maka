import { expect, open, test } from "nsh/test";

test("press waits for a transition without splitting a double click", async () => {
  const app = await open("./ClickCount.tsx");
  const start = Date.now();
  await app.press("id:animated");
  expect(Date.now() - start).toBeGreaterThanOrEqual(850);
  await app.press("id:animated");
  expect(app.texts()).toContain("Clicks: 1,2");
  await app.wait(1600);
  await app.press("id:animated");
  expect(app.texts()).toContain("Clicks: 1,2,1");
});

test("settling another step preserves the time already spent between presses", async () => {
  const app = await open("./ClickCount.tsx");
  await app.press("id:plain");
  await app.keyboard.press("mod+k");
  await app.press("id:plain");
  expect(app.texts()).toContain("Clicks: 1,2");
  await app.wait(1600);
  await app.keyboard.press("mod+k");
  await app.press("id:plain");
  expect(app.texts()).toContain("Clicks: 1,2,1");
});

test("presses at the same position in different windows start new counts", async () => {
  const app = await open("./ClickCount.tsx");
  await app.press("id:plain");
  await app.press("id:other-window");
  await app.press("id:plain");
  expect(app.texts()).toContain("Clicks: 1,1,1");
});
