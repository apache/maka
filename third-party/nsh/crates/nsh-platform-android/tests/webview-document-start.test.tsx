// Run with --target android: `injectedJavaScriptBeforeContentLoaded` runs before the first script of a page loaded
// from a URL, once, and not in its frames (`WebStartScript`).
import { open, test } from "nsh/test";

test("a page from a URL runs the injected script before its own", async () => {
  const app = await open("./WebViewDocumentStart.tsx");
  await app.waitFor("text:1: one 1 frame none");
  await app.press("id:reload");
  await app.waitFor("text:2: one 1 frame none");
});

test("a changed script takes the place of the first", async () => {
  const app = await open("./WebViewDocumentStart.tsx");
  await app.waitFor("text:1: one 1 frame none");
  await app.press("id:change");
  await app.waitFor("text:2: two 1 frame none");
  await app.press("id:reload");
  await app.waitFor("text:3: two 1 frame none");
});
