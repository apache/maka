import { open, test } from "nsh/test";

test("downloadUpdate reads an AbortSignal", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:aborted: AbortError ABORT_ERR");
  await app.waitFor("text:live: Error ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
});
