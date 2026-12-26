// `data:` and `blob:` audio on a real AVPlayer (`AudioSources.tsx`):
// (`nsh test crates/nsh-platform-macos/tests/host --target macos`). For the
// macOS host only: headless runs play no sound.
import { expect, open, test } from "nsh/test";

test("a data: URI and a revoked blob: URL play to their end", async () => {
  const app = await open("./AudioSources.tsx");
  await app.press("Data");
  await app.waitFor("Ends: 1", { timeout: 10_000 });
  await app.press("Blob");
  await app.waitFor("Ends: 2", { timeout: 10_000 });
  expect(app.shows("Loads: 2")).toBe(true);
  expect(app.shows("Error: none")).toBe(true);
});

test("a sound loads from a revoked blob: URL", async () => {
  const app = await open("./AudioSources.tsx");
  await app.press("Sound");
  await app.waitFor("Sound: 0.3", { timeout: 10_000 });
});
