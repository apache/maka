// Run with --target android: the `onScroll` of a zoom that moves the offset too, all at once, has the new scale.
import { open, test } from "nsh/test";

test("a zoom without animation reports the scale it zoomed to", async () => {
  const app = await open("./ZoomReport.tsx");
  await app.press("Closer");
  await app.waitFor("Zoom: 4.0 at 300,300");
  await app.press("Whole");
  await app.waitFor("Zoom: 1.0 at 0,0");
});
