// Run with --target android. A shared element whose new view is made in an
// update that also runs a layout animation (#8046): the core places the view
// at its pair's frame at once and then moves it, so it must move, while the
// other views made in that update appear in their place. A probe under where
// a view ends takes a press until the view gets there.
import { expect, open, test } from "nsh/test";

test("a shared element moves in an update without a layout animation", async () => {
  const app = await open("./SharedLayoutAnimation.tsx");
  await app.press("id:plain");
  await app.press("id:large-probe");
  await app.waitFor("large=1 bar=0 new=0");
  await app.wait(2200);
  await app.press("id:large-probe");
  expect(app.shows("large=1 bar=0 new=0")).toBe(true);
});

test("a shared element moves in an update with a layout animation", async () => {
  const app = await open("./SharedLayoutAnimation.tsx");
  await app.press("id:animated");
  await app.press("id:large-probe");
  await app.press("id:bar-probe");
  await app.press("id:new");
  await app.waitFor("large=1 bar=1 new=1");
  await app.wait(2200);
  await app.press("id:large-probe");
  await app.press("id:bar-probe");
  expect(app.shows("large=1 bar=1 new=1")).toBe(true);
});
