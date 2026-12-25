// Run with --target android: a video fades with the view it is in, also with one that has an outer shadow or an
// outline. Their opacity reaches the video's own layer, which showed over black instead of over what is behind it.
import { expect, open, test } from "nsh/test";
import { middles } from "./pixels";

test("a video fades with a card that has a shadow or an outline", async () => {
  const app = await open("./VideoOpacity.tsx");
  await app.waitFor("text:playing 4", { timeout: 10_000 });
  const shown = await middles(app, ["full", "shadow", "outline", "plain"]);
  // Over white: half of the red alone where the card fades as one picture, and over the card's own half of its yellow
  // where each thing in it fades by itself.
  const expected = [[255, 0, 0], [255, 115, 64], [255, 115, 64], [255, 128, 128]];
  const right = shown.every((color, i) => color.every((c, k) => Math.abs(c - expected[i][k]) <= 12));
  expect(right ? "" : JSON.stringify(shown)).toBe("");
});
