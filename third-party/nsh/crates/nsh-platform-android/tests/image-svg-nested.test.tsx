// Run with --target android. A deeply nested SVG needs more stack than a thread
// has by default: decoding it took the app down.
import { expect, open, test } from "nsh/test";
import { middles } from "./pixels";

test("a deeply nested SVG is drawn", async () => {
  const app = await open("./ImageSvgNested.tsx");
  await app.waitFor("state=loaded");
  await app.wait(300);
  expect(await middles(app, ["picture"])).toEqual([[0, 0, 255]]);
});
