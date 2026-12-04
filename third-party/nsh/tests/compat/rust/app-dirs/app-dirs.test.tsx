import { open, test } from "nsh/test";

test("Android native calls see the loaded app's data and cache directories", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:Sync Android test directories");
  await app.waitFor("text:Async Android test directories match prelude");
  await app.press("id:check");
  await app.waitFor("text:Checked Android test directories");
});
