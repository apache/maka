import { expect, open, test } from "nsh/test";

const rows = (app: Awaited<ReturnType<typeof open>>) =>
  [0, 1, 2].map((i) => {
    const row = app.layout(`id:row${i}`);
    return row && { y: row.y, height: row.height };
  });

test("a list in a page of a hidden tab shows its rows where they were", async () => {
  const app = await open("./App.tsx");
  await app.press("text:Tab B");
  const shown = rows(app);
  expect(shown[1]!.y - shown[0]!.y).toBe(shown[0]!.height);
  await app.press("text:Tab A");
  await app.press("text:Tab B");
  expect(rows(app)).toEqual(shown);
});
