import { expect, open, test } from "nsh/test";

test("a table reads rows that are new objects and keeps the ones given again", async () => {
  const app = await open("./DataTableRows.tsx");
  const cells = () => app.texts().filter((t) => ["Apple", "Pear", "Fig", "1", "2", "3", "7"].includes(t));
  expect(cells()).toEqual(["Apple", "1", "Pear", "2"]);
  await app.press("Reprice");
  expect(cells()).toEqual(["Apple", "1", "Pear", "3"]);
  await app.press("Swap");
  expect(cells()).toEqual(["Pear", "3", "Apple", "1"]);
  await app.press("Swap");
  expect(cells()).toEqual(["Apple", "1", "Pear", "3"]);
  await app.press("Arrays");
  expect(cells()).toEqual(["Fig", "7"]);
  await app.press("Append");
  expect(cells()).toEqual(["Fig", "7", "Apple", "1"]);
  await app.press("Swap");
  expect(cells()).toEqual(["Apple", "1", "Fig", "7"]);
  await app.press("Arrays");
  expect(cells()).toEqual(["Fig", "7"]);
});
