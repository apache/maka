// Run with --target android: a press reports the taps in a row as its
// `clickCount`, as UIKit's tap count does: taps on one view within
// Android's double-tap timeout and slop count up, a pause or another view
// starts again.
import { expect, open, test } from "nsh/test";

test("quick taps on a view count up, and a pause starts again", async () => {
  const app = await open("./TapCount.tsx");
  await app.press("id:a");
  await app.press("id:a");
  await app.waitFor("text:a: 1,2");
  await app.wait(600);
  await app.press("id:a");
  await app.waitFor("text:a: 1,2,1");
});

test("a tap on another view starts again", async () => {
  const app = await open("./TapCount.tsx");
  await app.press("id:a");
  await app.press("id:b");
  await app.waitFor("text:b: 1");
  expect(app.texts()).toContain("a: 1");
});
