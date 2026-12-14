import { expect, open, test } from "nsh/test";

test("a list's sticky row stays at its top as it scrolls, and a press there reaches it", async () => {
  const app = await open("./App.tsx");
  const top = app.layout("id:l")!.y;
  expect(app.layout("id:row0")!.y).toBe(top);
  await app.scroll("id:l", 200);
  expect(app.layout("id:row0")!.y).toBe(top);
  // Row 5 scrolled under it: the sticky row draws over it and takes the press.
  expect(app.layout("id:row5")!.y).toBe(top);
  await app.press("id:row0");
  await app.waitFor("text:Pressed: row 0");
  // A row below it is where it scrolled to.
  expect(app.layout("id:row6")!.y).toBe(top + 40);
  await app.press("id:row6");
  await app.waitFor("text:Pressed: row 6");
  // Row 5 is all under the sticky row: no press reaches it.
  let covered = false;
  await app.press("id:row5").catch(() => (covered = true));
  expect(covered).toBe(true);
});
