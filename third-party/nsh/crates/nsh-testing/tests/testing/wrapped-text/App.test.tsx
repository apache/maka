import { expect, open, test } from "nsh/test";

test("only the unwrapped word scrolls past the column", async () => {
  const app = await open("./App.tsx");
  for (const [id, height, overflow] of [["nowrap", 20, 100], ["wrapped", 40, 0]] as const) {
    const text = `id:${id}-text`;
    const before = app.layout(text)!;
    expect(before.width).toBe(240);
    expect(before.height).toBe(height);
    await app.wheel(`id:${id}`, { x: 500 });
    expect(before.x - app.layout(text)!.x).toBe(overflow);
  }
  const fixed = "id:fixed-height-text";
  const beforeY = app.layout(fixed)!.y;
  await app.wheel("id:fixed-height", { y: 200 });
  expect(beforeY - app.layout(fixed)!.y).toBe(0);
});
