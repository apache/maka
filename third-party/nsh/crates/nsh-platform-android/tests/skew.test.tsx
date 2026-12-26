// Run with --target android: a skewed view shows skewed and takes the touches where it shows, not where it was laid
// out. View properties have no skew (`Skew.java`).
import { open, test } from "nsh/test";

/** Presses `stage`, which is not skewed, at each point, and expects what `heard` says. */
async function presses(stage: string, points: [x: number, y: number, heard: string][]) {
  const app = await open("./Skew.tsx");
  for (const [x, y, heard] of points) {
    await app.press(`id:${stage}`, { position: { x, y } });
    await app.waitFor(`text:Heard: ${heard}`);
  }
}

test("a view skewed along x takes the touches where it shows", async () => {
  // Its top edge shows from 0 to 100, its bottom edge from 100 to 200; unskewed, both from 50 to 150.
  await presses("x", [[20, 6, "skewX"], [140, 6, "behind x"], [180, 94, "skewX"], [60, 94, "behind x"]]);
});

test("a view skewed along y takes the touches where it shows", async () => {
  // Its left edge shows from 0 to 100, its right edge from 100 to 200; unskewed, both from 50 to 150.
  await presses("y", [[60, 20, "skewY"], [60, 140, "behind y"], [140, 180, "skewY"], [140, 60, "behind y"]]);
});

test("a view that skews in a transition takes the touches where it ends", async () => {
  const app = await open("./Skew.tsx");
  await app.press("id:lean");
  await app.waitFor("text:Leaning: yes");
  // Its top right corner, which left where it was.
  await app.press("id:lean", { position: { x: 70, y: 4 } });
  await app.waitFor("text:Leaning: no");
});
