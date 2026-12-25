// An animated `scrollTo` ends with one `onScrollEnd` where it arrives. UIKit
// also ends the animation another scroll replaces, on its way: no rest.
import { expect, open, test } from "nsh/test";

test("an animated scroll ends once, where it arrives", async () => {
  const app = await open("./App.tsx");
  await app.press("text:Go");
  await app.waitFor("text:ends:3000");
  await app.wait(600);
  expect(app.shows("text:ends:3000")).toBe(true);
});

test("a scroll replaced on its way ends only where the next one arrives", async () => {
  const app = await open("./App.tsx");
  await app.press("text:Turn");
  await app.waitFor("text:ends:1000");
  await app.wait(600);
  expect(app.shows("text:ends:1000")).toBe(true);
});

test("a scroll replaced by an instant one does not end on its way", async () => {
  const app = await open("./App.tsx");
  await app.press("text:Jump");
  await app.waitFor("text:ends:4000");
});
