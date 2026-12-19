// Run with --target android. A zoomable Scroll whose content has only a
// vertical range doesn't bounce sideways: a diagonal drag still scrolls it
// vertically, a horizontal drag leaves it still, and the horizontal offset
// stays 0 through the drag and its fling.
import { expect, open, test } from "nsh/test";

function shown(app: { texts(): string[] }): { max: number; y: number } {
  const text = app.texts().find((t) => t.startsWith("max=")) ?? "";
  const [max, y] = text.match(/-?\d+/g)!.map(Number);
  return { max, y };
}

test("a diagonal drag scrolls vertically without bouncing sideways", async () => {
  const app = await open("./ScrollBounce.tsx");
  await app.waitFor("id:note");
  await app.wait(400);
  // Horizontal-dominant diagonal: after the first move the vertical axis
  // pans, and the fling keeps x at 0 while y moves on.
  await app.drag("id:note", { x: -140, y: -90 });
  await app.wait(800);
  const { max, y } = shown(app);
  expect(max).toBe(0);
  expect(y).toBeGreaterThan(20);
});

test("a horizontal drag on a scroll view with no horizontal range does nothing", async () => {
  const app = await open("./ScrollBounce.tsx");
  await app.waitFor("id:note");
  await app.wait(400);
  await app.drag("id:note", { x: -140, y: 0 });
  await app.wait(800);
  const { max, y } = shown(app);
  expect(max).toBe(0);
  expect(y).toBe(0);
});
