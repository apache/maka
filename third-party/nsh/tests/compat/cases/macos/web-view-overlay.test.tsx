// Run with --target macos. The overlay has its own panel and the web view
// fills the window behind it, including the point at the panel's local coordinates.
import { open, test } from "nsh/test";

test("a press on an overlay above a web view reaches the button", async () => {
  const app = await open("./WebViewOverlay.tsx", { platform: "macos", width: 400, height: 320 });
  await app.waitFor("id:add");
  await app.press("id:add");
  await app.waitFor("text:Added");
});
