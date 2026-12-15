import { expect, open, test } from "nsh/test";

test("performance.now() in the test reads the app's manual clock", async () => {
  const app = await open("./App.tsx", { clock: {} });
  // Paused, only the test's moves move it: performance.now() is where open() left it, then exactly what runFor adds.
  app.clock!.pause();
  const before = performance.now();
  await app.clock!.runFor(2000);
  const after = performance.now();
  expect(Math.abs(after - before - 2000)).toBeLessThan(0.001);
  app.clock!.setSystemTime(new Date("2030-01-01T00:00:00Z"));
  expect(performance.now()).toBe(after);
  app.clock!.resume();
});
