// Run with --target android: `injectedJavaScriptBeforeContentLoaded` runs before a page's first script, once.
import { open, test } from "nsh/test";

const names = ["upper", "based", "bare", "spaced", "commented"];

test("an html page runs the injected script before its own, once, in its own mode", async () => {
  const app = await open("./WebViewBeforeContent.tsx");
  for (const name of ["upper", "based", "spaced", "commented"]) await app.waitFor(`text:${name} early 1 CSS1Compat`);
  // Without a doctype a page is in quirks mode, as it was.
  await app.waitFor("text:bare early 1 BackCompat");
});

test("a reloaded html page runs it before its own again, once", async () => {
  const app = await open("./WebViewBeforeContent.tsx");
  for (const name of names) await app.waitFor(`text:/^${name} early 1 /`);
  await app.press("id:reload");
  for (const name of ["upper", "based", "spaced", "commented"]) await app.waitFor(`text:again ${name} early 1 CSS1Compat`);
  await app.waitFor("text:again bare early 1 BackCompat");
});
