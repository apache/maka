// Run with --target android: a page's `prefers-color-scheme` is the appearance the app shows.
import { open, test } from "nsh/test";

test("a web page follows the app's appearance", async () => {
  const app = await open("./WebViewAppearance.tsx");
  await app.press("id:light");
  await app.waitFor("app light, page light");
  await app.press("id:dark");
  await app.waitFor("app dark, page dark");
  await app.press("id:light");
  await app.waitFor("app light, page light");
  // A page made while the app is dark.
  await app.press("id:again");
  await app.press("id:dark");
  await app.press("id:again");
  await app.waitFor("app dark, page dark");
});
