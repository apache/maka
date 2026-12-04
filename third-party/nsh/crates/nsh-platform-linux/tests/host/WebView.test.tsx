// `WebViewRef.evaluate` on a real WebKitGTK page
// (`nsh test crates/nsh-platform-linux/tests/host --target linux`). Headless
// runs evaluate nothing.
import { open, test } from "nsh/test";

test("evaluate answers with a script's value", async () => {
  const app = await open("./App.tsx");
  await app.press("Sum");
  await app.waitFor("Result: 2", { timeout: 10_000 });
});

test("evaluate awaits a returned Promise", async () => {
  const app = await open("./App.tsx");
  await app.press("Title");
  await app.waitFor('Result: "Page"', { timeout: 10_000 });
});

test("a throwing script rejects with its code", async () => {
  const app = await open("./App.tsx");
  await app.press("Throw");
  await app.waitFor("Result: ERR_NSH_WEBVIEW_SCRIPT", { timeout: 10_000 });
});
