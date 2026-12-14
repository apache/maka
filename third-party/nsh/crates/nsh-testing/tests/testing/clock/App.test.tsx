import { expect, open, test } from "nsh/test";

const START = new Date("2026-01-01T09:00:00.000Z");
/** A display frame on the manual clock, in ms. */
const FRAME = 1000 / 60;

test("time stands still until the test moves it", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  expect(app.shows("Today: 2026-01-01T09:00:00.000Z")).toBe(true);
  await app.clock!.runFor(2500);
  expect(app.shows("Ticks: 2")).toBe(true);
  expect(app.shows("Saved: not yet")).toBe(true);
  await app.clock!.runFor(7500);
  expect(app.shows("Saved: at 2026-01-01T09:00:10.000Z")).toBe(true);
  expect(app.shows("Ticks: 10")).toBe(true);
});

test("wait moves a manual clock", async () => {
  const app = await open("./App.tsx", { clock: {} });
  await app.wait(3000);
  expect(app.shows("Ticks: 3")).toBe(true);
});

test("fastForward runs each due timer once", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  await app.clock!.fastForward(60_000);
  expect(app.shows("Saved: at 2026-01-01T09:01:00.000Z")).toBe(true);
  expect(app.shows("Ticks: 1")).toBe(true);
});

test("a step finishes native animations without waiting for them", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  const started = Date.now();
  await app.press("Move");
  expect(app.shows("Moved: done")).toBe(true);
  // A 1.5 s animation, in much less real time.
  expect(Date.now() - started).toBeLessThan(1000);
  // Its frames moved the clock: the timer due meanwhile ran.
  expect(app.shows("Ticks: 1")).toBe(true);
});

test("a delayed response comes when the clock passes it", async () => {
  const app = await open("./App.tsx", {
    clock: {},
    network: { "https://api.test/slow": { body: "at last", delay: 5000 } },
  });
  await app.press("Load");
  expect(app.shows("Loaded: nothing")).toBe(true);
  await app.clock!.runFor(4900);
  expect(app.shows("Loaded: nothing")).toBe(true);
  await app.clock!.runFor(100);
  expect(app.shows("Loaded: at last")).toBe(true);
});

test("setSystemTime moves the wall time only", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  app.clock!.setSystemTime(new Date("2030-06-01T12:00:00.000Z"));
  await app.press("Now");
  expect(app.shows("Today: 2030-06-01T12:00:00.000Z")).toBe(true);
  expect(app.shows("Ticks: 0")).toBe(true);
});

test("an app on the system's clock has no clock to move", async () => {
  const app = await open("./App.tsx");
  expect(app.clock).toBe(null);
});

test("waitFor moves a manual clock until what it waits for shows", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  const started = Date.now();
  await app.waitFor("Saved: at 2026-01-01T09:00:10.000Z", { timeout: 15_000 });
  // Ten seconds of the app's time, in much less real time, stopping there.
  expect(Date.now() - started).toBeLessThan(5000);
  expect(app.shows("Ticks: 10")).toBe(true);
});

test("a wait moves a manual clock by its timeout at most", async () => {
  const app = await open("./App.tsx", { clock: {} });
  await expect(() => app.waitFor("Ticks: 100", { timeout: 2000 })).rejects.toMatchObject({ code: "ETIMEDOUT" });
  expect(app.shows("Ticks: 2")).toBe(true);
});

test("waitUntil moves a manual clock between its looks", async () => {
  const app = await open("./App.tsx", { clock: {} });
  await app.waitUntil(() => app.shows("Ticks: 3"));
  await expect(() => app.waitUntil(() => app.shows("Ticks: 100"), { timeout: 1000 })).rejects.toMatchObject({
    code: "ETIMEDOUT",
  });
  expect(app.shows("Ticks: 4")).toBe(true);
});

test("pause leaves the clock still under steps", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  app.clock!.pause();
  await app.press("Move");
  // The 1.5 s animation holds still: no frame moved the clock.
  expect(app.shows("Moved: still")).toBe(true);
  await app.press("Now");
  expect(app.shows("Today: 2026-01-01T09:00:00.000Z")).toBe(true);
  expect(app.shows("Ticks: 0")).toBe(true);
  // An explicit step moves it, frame by frame, and it stays paused after.
  await app.clock!.runFor(1600);
  expect(app.shows("Moved: done")).toBe(true);
  expect(app.shows("Ticks: 1")).toBe(true);
  await app.press("Now");
  expect(app.shows("Today: 2026-01-01T09:00:01.600Z")).toBe(true);
});

test("a frame asked for while paused waits for the next move", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  app.clock!.pause();
  await app.press("Frame");
  expect(app.shows("Frames: 0")).toBe(true);
  // One display frame of the move runs one frame; the clock stays paused
  // after it, so the frame the first one asked for waits again.
  await app.clock!.runFor(16);
  expect(app.shows("Frames: 1")).toBe(true);
  await app.press("Now");
  expect(app.shows("Frames: 1")).toBe(true);
  await app.clock!.fastForward(1);
  expect(app.shows("Frames: 2")).toBe(true);
});

test("a paused waitUntil looks again while it waits", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  app.clock!.pause();
  const started = Date.now();
  await app.waitUntil(() => Date.now() - started >= 200, { timeout: 2000 });
  expect(Date.now() - started).toBeLessThan(1000);
});

test("waits on a paused clock wait in real time only", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  app.clock!.pause();
  // Unpaused, each would move the clock past the first tick.
  let started = Date.now();
  await app.wait(1100);
  expect(Date.now() - started).toBeGreaterThanOrEqual(1000);
  expect(app.shows("Ticks: 0")).toBe(true);
  started = Date.now();
  await expect(() => app.waitFor("Ticks: 1", { timeout: 1100 })).rejects.toThrow("Ticks: 1");
  expect(Date.now() - started).toBeGreaterThanOrEqual(1000);
  started = Date.now();
  await expect(() => app.waitUntil(() => app.shows("Ticks: 1"), { timeout: 1100 })).rejects.toThrow("never held");
  expect(Date.now() - started).toBeGreaterThanOrEqual(1000);
  expect(app.shows("Ticks: 0")).toBe(true);
  await app.press("Now");
  expect(app.shows("Today: 2026-01-01T09:00:00.000Z")).toBe(true);
});

test("resume lets steps move the clock again", async () => {
  const app = await open("./App.tsx", { clock: { time: START } });
  app.clock!.pause();
  await app.press("Move");
  expect(app.shows("Moved: still")).toBe(true);
  app.clock!.resume();
  await app.press("Now");
  expect(app.shows("Moved: done")).toBe(true);
});

test("performance.now() in the test reads the app's clock, as the app does", async () => {
  const app = await open("./Frames.tsx", { clock: { time: START } });
  expect(app.shows("Frames: 12")).toBe(true);
  // Each frame the app asked for while it opened moved the clock a display frame.
  const now = performance.now();
  expect(Math.abs(now - 12 * FRAME)).toBeLessThan(0.01);
  // The app read the same time at its last frame.
  expect(app.shows(`Now: ${now}`)).toBe(true);
});

test("runFor from performance.now() lands on a timer's moment", async () => {
  const app = await open("./Frames.tsx", { clock: { time: START } });
  app.clock!.pause();
  await app.clock!.runFor(499 - performance.now());
  expect(app.shows("Due: not yet")).toBe(true);
  await app.clock!.runFor(500 - performance.now());
  expect(app.shows("Due: fired")).toBe(true);
  expect(Math.abs(performance.now() - 500)).toBeLessThan(0.01);
});

test("performance.now() in the test is unrounded, and setSystemTime leaves it as it is", async () => {
  const app = await open("./Frames.tsx", { clock: { time: START } });
  await app.clock!.runFor(FRAME);
  const moved = performance.now();
  expect(Math.abs(moved - 13 * FRAME)).toBeLessThan(0.01);
  expect(moved % 1).toBeGreaterThan(0.1);
  app.clock!.setSystemTime(new Date(START.getTime() + 60_000));
  expect(performance.now()).toBe(moved);
});

test("performance.now() in the test reads the newest app's clock", async () => {
  const first = await open("./Frames.tsx", { clock: { time: START } });
  first.clock!.pause();
  await first.clock!.runFor(1000);
  expect(Math.abs(performance.now() - (12 * FRAME + 1000))).toBeLessThan(0.01);
  const second = await open("./Frames.tsx", { clock: { time: START } });
  expect(second.shows("Frames: 12")).toBe(true);
  expect(Math.abs(performance.now() - 12 * FRAME)).toBeLessThan(0.01);
});
