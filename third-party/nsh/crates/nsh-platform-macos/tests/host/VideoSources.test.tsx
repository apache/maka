// `blob:` and `data:` videos on a real AVPlayer
// (`nsh test crates/nsh-platform-macos/tests/host --target macos`). For the
// macOS host only, like `Video.test.tsx`: headless runs play no video.
import { expect, open, test } from "nsh/test";

test("a blob: URL revoked once set and a data: URI both load", async () => {
  const app = await open("./VideoSources.tsx");
  await app.press("Blob");
  await app.waitFor("Loads: 1", { timeout: 10_000 });
  expect(app.shows("Duration: 3.0")).toBe(true);
  await app.press("Data");
  await app.waitFor("Loads: 2", { timeout: 10_000 });
  expect(app.shows("Duration: 3.0")).toBe(true);
  expect(app.shows("Error: none")).toBe(true);
});

test("a seek in the turn that sets a blob: source takes effect", async () => {
  const app = await open("./VideoSources.tsx");
  await app.press("Blob from 2 s");
  await app.waitFor("text:/^Run: \\d+$/", { timeout: 10_000 });
  const run = app.texts().find((t) => t.startsWith("Run: "));
  // From 2 s, about 1 s of the 3 s clip is left.
  expect(Number(run?.slice("Run: ".length))).toBeLessThan(2000);
});
