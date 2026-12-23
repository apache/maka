import { expect, open, test } from "nsh/test";

const rows = (app: Awaited<ReturnType<typeof open>>) =>
  [0, 1, 2].map((i) => {
    const row = app.layout(`id:row${i}`);
    return row && { y: row.y, width: row.width, height: row.height };
  });

test("a list of a fixed width in a page of a hidden tab shows its rows where they were", async () => {
  const app = await open("./App.tsx");
  await app.press("text:Tab B");
  const shown = rows(app);
  expect(shown[0]).toEqual({ y: shown[0]!.y, width: 300, height: 40 });
  await app.press("text:Tab A");
  await app.press("text:Tab B");
  expect(rows(app)).toEqual(shown);
});
