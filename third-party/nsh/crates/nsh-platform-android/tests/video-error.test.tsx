// Run with --target android: a video that fails while it plays reports it once and stops there.
import { expect, open, test } from "nsh/test";

test("a video that fails while playing reports one error", async () => {
  const app = await open("./VideoError.tsx");
  await app.waitFor("1 errors, 0 progress events after", { timeout: 15_000 });
  await app.wait(600);
  expect(app.shows("1 errors, 0 progress events after")).toBe(true);
  // Neither does pausing it and playing it again.
  await app.press("id:toggle");
  await app.waitFor("paused");
  await app.press("id:toggle");
  await app.waitFor("playing");
  await app.wait(600);
  expect(app.shows("1 errors, 0 progress events after")).toBe(true);
});
