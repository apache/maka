// Run with --target android (API 31+): a blur over a page shows what is behind it as it is now. What scrolls under one
// is drawn from pictures kept of it (`Backdrop.drawKept`), which any change in it has to drop.
import { type App, expect, open, test } from "nsh/test";
import { middles } from "./pixels";

const RED = [255, 0, 0], BLUE = [0, 0, 255], GREEN = [0, 255, 0], CYAN = [0, 255, 255];

/** The blur `id` comes to show `color` (a frame or two after the change), and keeps showing it. */
async function shows(app: App, color: number[], id = "bar") {
  let last: number[] = [];
  const near = () => last.every((c, i) => Math.abs(c - color[i]) <= 12);
  for (let i = 0; i < 10; i++) {
    [last] = await middles(app, [id]);
    if (near()) break;
    await app.wait(50);
  }
  if (!near()) throw new Error(`the blur shows ${last}, not ${color}`);
}

test("a change deep in a card shows in the blur over it", async () => {
  const app = await open("./BackdropContent.tsx");
  await shows(app, RED);
  await app.press("id:blue");
  await shows(app, BLUE);
  await app.press("id:move");
  await shows(app, GREEN);
  await app.press("id:move");
  await shows(app, BLUE);
  await app.press("id:fade");
  await shows(app, GREEN);
});

test("views that come and go in a card show in the blur over it", async () => {
  const app = await open("./BackdropContent.tsx");
  await shows(app, RED);
  await app.press("id:add");
  await shows(app, [128, 128, 128]);
  await app.press("id:add");
  await shows(app, RED);
  const [before] = await middles(app, ["bar"]);
  await app.press("id:image");
  await app.wait(300);
  const [after] = await middles(app, ["bar"]);
  expect(after.some((c, i) => Math.abs(c - before[i]) > 30)).toBe(true);
  await app.press("id:image");
  await shows(app, RED);
});

test("cards that changed out of the blur's reach show as they are once they scroll under it", async () => {
  const app = await open("./BackdropContent.tsx");
  await shows(app, RED);
  await app.scroll("id:page", 200);
  await shows(app, CYAN);
  await app.press("id:blue");
  await shows(app, CYAN);
  await app.scroll("id:page", -200);
  await shows(app, BLUE);
  // Gone, and made again.
  await app.press("id:list");
  await shows(app, [255, 255, 255]);
  await app.press("id:red");
  await app.press("id:list");
  await shows(app, RED);
});

test("what an empty box in a card holds shows in the blur as it changes", async () => {
  const GRAY = [128, 128, 128];
  const app = await open("./BackdropContent.tsx");
  await shows(app, RED);
  // An empty view does not report a child hidden in it, nor its own move.
  await app.press("id:hold");
  await shows(app, GRAY);
  await app.press("id:hold");
  await shows(app, RED);
  await app.press("id:hold");
  for (const id of ["id:hide", "id:aside"]) {
    await shows(app, GRAY);
    await app.press(id);
    await shows(app, RED);
    await app.press(id);
  }
  await shows(app, GRAY);
});

test("a box shown away from its layout, skewed or in a shared element's move, shows in a blur over it", async () => {
  const app = await open("./BackdropContent.tsx");
  await app.press("id:skew");
  await shows(app, BLUE, "tilt");
  await app.press("id:small");
  await shows(app, [255, 255, 255], "half");
  await app.press("id:grow");
  await shows(app, BLUE, "half");
});

test("a shadow past its card shows in a blur that the card is not under", async () => {
  const app = await open("./BackdropContent.tsx");
  await shows(app, [255, 0, 255], "edge");
  await app.press("id:shadow");
  await shows(app, [0, 128, 0], "edge");
});
