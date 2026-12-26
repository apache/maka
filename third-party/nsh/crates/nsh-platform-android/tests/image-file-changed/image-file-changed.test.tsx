// Run with --target android. A file written again since its picture was
// decoded, or while it was: the view that shows it next has the picture kept
// at once, and the new one as soon as the change is found, with a single
// `onLoad`.
import { type App, expect, open, test } from "nsh/test";
import { middles } from "../pixels";

const red = [255, 0, 0], blue = [0, 0, 255];

/** Waits until the picture has `color`: it is replaced a moment after it shows, with no event. */
async function shows(app: App, color: number[]) {
  let now: number[] = [];
  for (let i = 0; i < 10; i++) {
    [now] = await middles(app, ["picture"]);
    if (String(now) === String(color)) return;
    await app.wait(200);
  }
  expect(now).toEqual(color);
}

test("an image view shows a file as it is now", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("loads=0 file=red");
  await app.press("id:show");
  await app.waitFor("loads=1 file=red");
  await shows(app, red);
  await app.press("id:show");
  await app.press("id:blue");
  await app.waitFor("loads=1 file=blue");
  await app.press("id:show");
  await app.waitFor("loads=2 file=blue");
  await shows(app, blue);
  expect(app.shows("loads=2 file=blue")).toBe(true);

  // Written back, then not written: each time what the file has now.
  await app.press("id:show");
  await app.press("id:red");
  await app.waitFor("loads=2 file=red");
  await app.press("id:show");
  await app.waitFor("loads=3 file=red");
  await shows(app, red);
  await app.press("id:show");
  await app.press("id:show");
  await app.waitFor("loads=4 file=red");
  await shows(app, red);
});

test("a file written while its picture loads shows as it is then", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("loads=0 file=red");
  await app.press("id:large");
  await app.waitFor("loads=0 file=large");
  await app.press("id:race");
  await app.waitFor("loads=1 file=blue");
  await shows(app, blue);
  expect(app.shows("loads=1 file=blue")).toBe(true);
});
