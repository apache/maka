// A web view's page stays visible, and in the pictures, however long the
// test's window is covered. Only a run whose window is covered or whose
// screen is locked tells: WebKit drops a hidden page's picture about two
// seconds after it loads
// (`nsh test crates/nsh-platform-macos/tests/host --target macos`).
import { expect, open, test } from "nsh/test";

test("a covered window's web view keeps its page in screenshots", async () => {
  const app = await open("./WebCovered.tsx");
  await app.waitFor("Page: visible", { timeout: 10_000 });
  await new Promise((resolve) => setTimeout(resolve, 3000));
  const png = await app.screenshot();
  expect(png.length).toBeGreaterThan(400_000);
});
