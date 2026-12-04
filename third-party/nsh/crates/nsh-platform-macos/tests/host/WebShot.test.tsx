// The macOS test agent waits for a window's hosted web content before a
// picture of that window (`nsh test crates/nsh-platform-macos/tests/host --target macos`).
import { expect, open, test } from "nsh/test";

test("a second-window screenshot includes a web view's first paint", async () => {
  const app = await open("./WebShot.tsx");
  await app.press("Open sheet");
  const png = await app.window("sheet").screenshot();
  // The deterministic noise page compresses poorly; the same window with
  // the web view still blank is far smaller than the noise page.
  expect(png.length).toBeGreaterThan(100_000);
});
