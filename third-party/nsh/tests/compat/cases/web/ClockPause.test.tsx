import { expect, open, test } from "nsh/test";

test("a paused clock moves only when the test moves it", async () => {
  const app = await open("./App.tsx", { clock: {} });
  app.clock!.pause();
  await app.press("id:case-web-timers");
  // Its checks wait on timers: with the clock paused, none ran.
  expect(app.texts().some((text) => text.startsWith("order.tasks="))).toBe(false);
  // Unpaused, the wait would move the clock past all its checks.
  await app.wait(2000);
  expect(app.texts().some((text) => text.startsWith("order.tasks="))).toBe(false);
  await app.clock!.runFor(2000);
  expect(app.texts()).toContain("order.tasks=[sync,microtask,promise,microtask2,timeout]");
  app.clock!.resume();
});
