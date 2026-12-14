// Opens `App.tsx` on a desktop and presses Count eight times: commits
// beside 2,000 link hints that change none of them.
// `nsh test examples/bench/link-hints --trace`
import { expect, open, test } from "nsh/test";

test("commits beside a document's link hints", async () => {
  // Any desktop: there a link's anchor listens to the pointer for its hint.
  const app = await open("./App.tsx", { platform: "linux", width: 1280, height: 800 });
  await app.wait(100);
  for (let i = 0; i < 8; i++) {
    await app.press("id:count");
  }
  expect(app.shows("Count 8")).toBe(true);
});
