// Run with --target android: a page with a web view slides in while something above the web view changes. Each
// test starts the app anew, so the web view is the process's first one and its first frames come in during the
// slide. On an emulator (GL renderer) the first case crashed the RenderThread in about a third of the runs.
import { open, test } from "nsh/test";

for (const [button, what] of [
  ["push", "a page with a web view"],
  ["push-late", "a page that adds its web view while sliding"],
] as const) {
  for (let i = 0; i < 8; i++) {
    test(`${what} slides in while a counter above it ticks (${i + 1})`, async () => {
      const app = await open("./WebViewSlide.tsx");
      await app.waitFor(`id:${button}`);
      await app.press(`id:${button}`);
      await app.waitFor("text:web loaded", { timeout: 20_000 });
    });
  }
}
