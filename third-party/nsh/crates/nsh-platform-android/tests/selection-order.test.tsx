// Run with --target android: a selection over texts that are not mounted in the order they are read (a list's
// recycled rows, a reversed column) goes in reading order, also when more text follows them.
import { expect, open, test } from "nsh/test";

test("a reversed column with text after it is selected top to bottom", async () => {
  const app = await open("./SelectionOrder.tsx");
  await app.press("id:reversed");
  await app.waitFor("text:Selected: First / Second / Third");
});

test("a list's recycled rows with text after them are selected top to bottom", async () => {
  const app = await open("./SelectionOrder.tsx");
  await app.press("id:scroll");
  await app.waitFor("text:Row 55");
  await app.wait(600);
  await app.press("id:recycled");
  const selected = () => app.texts().find((t) => t.startsWith("Selected: Row")) ?? "";
  await app.waitUntil(() => selected().includes("After the list"));
  // The space between two rows is an empty line of the copy.
  const parts = selected().replace("Selected: ", "").split(" / ").filter((part) => part !== "");
  expect(parts.pop()).toBe("After the list");
  const numbers = parts.map((part) => Number(part.replace("Row ", "")));
  expect(numbers.length).toBeGreaterThan(3);
  expect(numbers).toEqual([...numbers].sort((a, b) => a - b));
});
