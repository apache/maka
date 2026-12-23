// A horizontal scroll view in a page of a horizontal pager takes the drags it
// can move for; a drag past its edge goes on to page, whether it starts there
// or reaches it on the way. Touch platforms only: desktops keep a gesture on
// the view it started on, as their systems do.
import { expect, open, test } from "nsh/test";

const FIXTURE = "./fixtures/scroll-in-pager.tsx";

// Opens the fixture on a phone (`--target ios` or `android`), else nothing:
// headless runs (which report iOS) take `host.handlers`, which a real
// platform rejects (`ERR_NSH_TEST_UNSUPPORTED`); the fixture calls none.
async function openPager() {
  try {
    await open(FIXTURE, { host: { handlers: { unused: null } } });
    return null;
  } catch (err) {
    if ((err as { code?: string }).code !== "ERR_NSH_TEST_UNSUPPORTED") throw err;
  }
  const app = await open(FIXTURE);
  await app.waitFor("text:page: 0");
  return app.shows("Platform: ios") || app.shows("Platform: android") ? app : null;
}

/** The current page's columns' offset and the most it can be. */
function columns(app: { texts(): string[] }): { x: number; max: number } {
  const [x, max] = (app.texts().find((t) => t.startsWith("columns: ")) ?? "").match(/-?\d+/g)!.map(Number);
  return { x, max };
}

test("a horizontal drag on the columns scrolls them, not the pager", async () => {
  const app = await openPager();
  if (!app) return;
  await app.drag("id:columns-0", { x: -150, y: 0 });
  await app.wait(600);
  expect(columns(app).x).toBeGreaterThan(80);
  expect(app.texts()).toContain("page: 0");
});

test("a drag that reaches the columns' edge goes on to the next page", async () => {
  const app = await openPager();
  if (!app) return;
  // 400 points of columns to go, then most of a page.
  await app.drag("id:columns-0", { x: -650, y: 0 });
  await app.waitFor("text:page: 1");
  const { x, max } = columns(app);
  expect(max).toBeGreaterThan(0);
  expect(x).toBe(max);
});

test("a drag that starts at the columns' edge pages", async () => {
  const app = await openPager();
  if (!app) return;
  await app.press("Columns to the end");
  await app.wait(300);
  const { x, max } = columns(app);
  expect(max).toBeGreaterThan(0);
  expect(x).toBe(max);
  await app.drag("id:columns-0", { x: -250, y: 0 });
  await app.waitFor("text:page: 1");
});

test("a drag back from the columns' edge scrolls them back", async () => {
  const app = await openPager();
  if (!app) return;
  await app.press("Columns to the end");
  await app.wait(300);
  await app.drag("id:columns-0", { x: 150, y: 0 });
  await app.wait(800);
  expect(columns(app).x).toBeLessThan(columns(app).max - 80);
  expect(app.texts()).toContain("page: 0");
});

test("a drag past the first page's start does not page", async () => {
  const app = await openPager();
  if (!app) return;
  await app.drag("id:columns-0", { x: 250, y: 0 });
  await app.wait(800);
  expect(columns(app).x).toBe(0);
  expect(app.texts()).toContain("page: 0");
});

test("a horizontal drag outside the columns pages", async () => {
  const app = await openPager();
  if (!app) return;
  await app.drag("Name 0", { x: -250, y: 0 });
  await app.waitFor("text:page: 1");
});
