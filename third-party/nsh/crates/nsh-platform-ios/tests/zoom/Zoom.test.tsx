// A zoomable scroll view with `centerContent` on UIKit: its first
// `zoomScale` applies when it mounts, and a `zoomTo` keeps content smaller
// than the viewport centered (UIKit's `zoomToRect` alone offsets it by the
// centering margin a second time).
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

/** Where a tap at the photo's middle lands, against the viewer's middle. */
async function photoOffCenter(app: App) {
  const viewer = await app.layout("id:viewer");
  expect(viewer).not.toBe(null);
  await app.press("id:photo");
  const text = (await app.texts()).find((t) => t.startsWith("tapped:"))!;
  const [x, y] = text.slice("tapped:".length).split(",").map(Number);
  return {
    dx: Math.abs(x - (viewer!.x + viewer!.width / 2)),
    dy: Math.abs(y - (viewer!.y + viewer!.height / 2)),
  };
}

async function expectCentered(app: App) {
  const { dx, dy } = await photoOffCenter(app);
  expect(dx).toBeLessThan(2);
  expect(dy).toBeLessThan(2);
}

test("the first zoomScale applies at mount and centers the photo", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("id:photo");
  await expectCentered(app);
  await app.press("text:Same zoom");
  await app.waitFor("text:zoom:0.333");
});

test("zoomTo keeps a photo smaller than the viewport centered", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("id:photo");
  await app.press("text:Same zoom");
  await app.waitFor("text:zoom:0.333");
  await app.waitFor("text:offset:0,0");
  await expectCentered(app);
  await app.press("text:Twice");
  await app.waitFor("text:zoom:0.667");
  await app.press("text:Back");
  await app.waitFor("text:zoom:0.333");
  await app.waitFor("text:offset:0,0");
  await expectCentered(app);
});

test("an animated zoomTo ends with the photo centered", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("id:photo");
  await app.press("text:Ease");
  await app.waitFor("text:zoom:0.333");
  await app.waitFor("text:offset:0,0");
  await expectCentered(app);
  await app.press("text:Twice");
  await app.waitFor("text:zoom:0.667");
  await app.press("text:Ease");
  await app.waitFor("text:zoom:0.333");
  await app.waitFor("text:offset:0,0");
  await expectCentered(app);
});
