import { open, test } from "nsh/test";

test("updater distinguishes abort, unavailable and missing download errors", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:aborted: AbortError ABORT_ERR");
  await app.waitFor("text:live: Error ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  await app.waitFor("text:restart: Error ERR_NSH_UPDATE_NOT_DOWNLOADED");
});
