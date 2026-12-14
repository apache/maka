import { expect, open, test } from "nsh/test";

test("work counts only grow, and reading them is no work", async () => {
  const app = await open("./App.tsx");
  const first = app.workCounts();
  expect(first.ops).toBeGreaterThan(0);
  expect(first.commits).toBeGreaterThan(0);
  expect(first.mountItems).toBeGreaterThan(0);
  expect(first.layouts).toBeGreaterThan(0);
  expect(first.textMeasures).toBeGreaterThan(0);
  expect(app.workCounts()).toEqual(first);
});

test("a step's work is the difference of two readings", async () => {
  const app = await open("./App.tsx");
  // A new color: one style op, one commit with one mount item, and nothing
  // laid out or measured.
  let before = app.workCounts();
  await app.press("id:recolor");
  let after = app.workCounts();
  expect(after.ops - before.ops).toBe(1);
  expect(after.commits - before.commits).toBe(1);
  expect(after.mountItems - before.mountItems).toBe(1);
  expect(after.layouts - before.layouts).toBe(0);
  expect(after.textMeasures - before.textMeasures).toBe(0);
  // A new text of the same size: it alone is measured, and nothing moves.
  before = after;
  await app.press("id:more");
  after = app.workCounts();
  expect(after.commits - before.commits).toBe(1);
  expect(after.mountItems - before.mountItems).toBe(1);
  expect(after.layouts - before.layouts).toBe(0);
  expect(after.textMeasures - before.textMeasures).toBe(1);
});
