// A held clock (`clock.pause()`): what takes time stands until the test moves
// the clock, and goes on from where it stood once the test lets go. Headless,
// and on Windows, Linux and macOS, whose animations are timed by the held clock.
import { expect, open, test } from "nsh/test";

type App = Awaited<ReturnType<typeof open>>;

// What the page shows after `label`, as a number (`-1` while it shows none).
function number(app: App, label: string): number {
  const shown = app.texts().find((t) => t.startsWith(label))?.slice(label.length) ?? "";
  return Number(/-?\d+/.exec(shown)?.[0] ?? -1);
}

// The page, its clock held, after the press that starts the animation and
// the frames: what they do waits for the test from here on.
async function started(): Promise<App> {
  const app = await open("./fixtures/clock-pause.tsx", { clock: {} });
  app.clock!.pause();
  await app.press("text:Start");
  return app;
}

test("a paused clock holds the frames and the animation until runFor moves it", async () => {
  const app = await started();
  // Real time passes (the wait, and the step's own): nothing moved.
  await app.wait(400);
  expect(number(app, "Frames ")).toBe(0);
  expect(number(app, "Ended ")).toBe(-1);
  await app.clock!.runFor(120);
  // The frames came a display frame apart: 120 ms of them.
  const frames = number(app, "Frames ");
  expect(frames).toBeGreaterThanOrEqual(6);
  expect(frames).toBeLessThanOrEqual(8);
  expect(number(app, "Frame at ")).toBeGreaterThanOrEqual(100);
  expect(number(app, "Frame at ")).toBeLessThanOrEqual(120);
  expect(number(app, "Ended ")).toBe(-1);
  // And stand there: a wait does not move a held clock.
  await app.wait(200);
  expect(number(app, "Frames ")).toBe(frames);
  // The rest of the animation (300 ms in all) ran on the way: it ended no
  // sooner than its time, and by the end of the move (a real platform sees
  // its end at its next frame).
  await app.clock!.runFor(300);
  expect(number(app, "Ended ")).toBeGreaterThanOrEqual(285);
  expect(number(app, "Ended ")).toBeLessThanOrEqual(435);
});

test("after resume the animation goes on from where it stood, and the frames come again", async () => {
  const app = await started();
  await app.clock!.runFor(120);
  // Longer than the animation has left: a hold whose real time counted would
  // end it at once.
  await app.wait(400);
  app.clock!.resume();
  await app.waitUntil(() => number(app, "Ended ") >= 0, { timeout: 5000 });
  // Not at once, which would be where it stood, 120, a frame or two later at
  // most: the time it had left (180 ms) ran. A real platform runs that in real
  // time, while the app's clock moves a frame's time per display frame, so each
  // frame the display drops takes 17 ms off this: a busy Windows runner showed
  // 217. The bound tells the two apart, it does not measure the frame rate.
  expect(number(app, "Ended ")).toBeGreaterThanOrEqual(170);
  // By itself again, with the display's frames.
  const frames = number(app, "Frames ");
  await app.wait(120);
  expect(number(app, "Frames ")).toBeGreaterThan(frames);
});
