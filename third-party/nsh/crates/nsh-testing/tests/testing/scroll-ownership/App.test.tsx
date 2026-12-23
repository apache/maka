import { expect, open, test } from "nsh/test";

interface App {
  texts(): string[];
  layout(
    selector: string,
  ): { x: number; y: number; width: number; height: number } | null;
}

const rows = (app: App) =>
  Number(
    app
      .texts()
      .find((t) => /^Rows: /.test(t))!
      .slice(6),
  );

// The bottom edge of the deepest row layout currently rendered: rows
// scrolled below the list's render window report no layout, so scan
// down from the newest.
const deepestBottom = (app: App, count: number) => {
  for (let i = count - 1; i >= 0; i--) {
    const row = app.layout(`id:row${i}`);
    if (row) return row.y + row.height;
  }
  return NaN;
};

const feedBottom = (app: App) => {
  const feed = app.layout("id:feed")!;
  return feed.y + feed.height;
};

// While a drag holds a follow-end list's offset, rows that arrive do
// not pull it to the end; far from it after, it keeps its place.
test("a held drag owns the offset over the growing end", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("Row 19");
  await app.press("Stream");
  // Idle, the growth is followed: the newest row shows.
  await app.waitFor("text:/^Row 2[0-9]$/");
  // A finger drags the list back 40 points (still within the 80-point
  // threshold) and stays down: rows keep arriving while it is held.
  await app.dragAndHold("text:Row 18", { x: 0, y: 40 });
  await app.wait(1500);
  // The list did not chase them: rendered rows reach below the
  // viewport's bottom edge.
  expect(deepestBottom(app, rows(app))).toBeGreaterThan(feedBottom(app) + 20);
  await app.drop();
  // The end is far now: released, the list keeps its place, as a
  // scrolled-up list does.
  await app.wait(1000);
  expect(deepestBottom(app, rows(app))).toBeGreaterThan(feedBottom(app) + 20);
});

// Still near its end when the drag lets go, the list follows growth
// again — visibly: the newest row's bottom lands on the viewport's.
test("released within the threshold, the list follows its end", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("Row 19");
  await app.dragAndHold("text:Row 18", { x: 0, y: 40 });
  await app.drop();
  await app.press("Stream");
  await app.waitFor("text:/^Row 2[0-9]$/");
  let bottom = NaN;
  for (let i = 0; i < 25; i++) {
    bottom = deepestBottom(app, rows(app));
    if (Math.abs(bottom - feedBottom(app)) <= 2) break;
    await app.wait(200);
  }
  expect(Math.abs(bottom - feedBottom(app))).toBeLessThanOrEqual(2);
});
