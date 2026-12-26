// Run with --target android (11 or later, with a docked software keyboard).
import { type App, expect, open, test } from "nsh/test";

/** How high the list is: it ends at the keyboard's top while that is up. */
const height = (app: App) => app.layout("id:list")!.height;

async function typing() {
  const app = await open("./KeyboardDrag.tsx");
  await app.type("id:field", "a");
  await app.waitFor("field focused");
  // The keyboard came up, and the page made room for it.
  await app.wait(1000);
  return app;
}

test("a drag that stays above the keyboard leaves it", async () => {
  const app = await typing();
  const up = height(app);
  await app.drag("id:list", { x: 0, y: -80 });
  await app.wait(500);
  expect(height(app)).toBe(up);
  expect(app.texts()).toContain("field focused");
});

test("a drag down into the keyboard takes it away, and the field loses the focus", async () => {
  const app = await typing();
  const up = height(app);
  await app.drag("id:list", { x: 0, y: 420 });
  await app.waitFor("field blurred");
  await app.wait(500);
  expect(height(app)).toBeGreaterThan(up + 100);
});
