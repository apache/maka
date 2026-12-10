// Run with --target android, on a device that draws with Vulkan (a Pixel 8a on Android 17 here): a web view
// in a box clipping to continuous corners killed the app as its first frame was drawn (SIGTRAP in
// `WebViewFunctor::drawVk`), so "web drawn" never showed.
import { open, test } from "nsh/test";

for (const [button, what] of [
  ["show", "a web view in a box that clips to continuous corners"],
  ["show-late", "a web view added to such a box after it drew"],
] as const) {
  test(`${what} draws`, async () => {
    const app = await open("./WebViewContinuousClip.tsx");
    await app.waitFor(`id:${button}`);
    await app.press(`id:${button}`);
    await app.waitFor("text:web drawn", { timeout: 20_000 });
  });
}
