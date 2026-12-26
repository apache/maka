// UIKit regression: run this directory with `nsh test --target ios`. In a
// page sheet, the bar that comes back with a transition (the page that
// leaves hid the header) slides in where UIKit keeps it at rest, below the
// grabber: the page that arrives lays its content out below it once, not
// again after the transition, when UIKit used to move the bar down there.
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

/** The heights the page with the header gave its content, and the list
 * when its last transition ended, once both settled. */
async function settled(app: App): Promise<{ heights: string; atEnd: string }> {
  await app.waitFor("text:/at end:\\d/");
  await app.wait(700);
  const line = app.texts().find((t) => t.startsWith("heights:")) ?? "";
  const [, heights, atEnd] = line.match(/^heights:(\S*) at end:(\S*)$/) ?? [];
  return { heights, atEnd };
}

async function openSheet(): Promise<App> {
  const app = await open("./SheetPush.tsx");
  await app.press("text:Open sheet");
  await app.waitFor("text:Push from Root");
  await app.wait(700);
  return app;
}

test("a page pushed over a headerless page in a sheet keeps its content in place after the push", async () => {
  const app = await openSheet();
  await app.press("text:Push from Root");
  const { heights, atEnd } = await settled(app);
  expect(heights).toBe(atEnd);
});

test("a page popped back to from a headerless page in a sheet keeps its content in place after the pop", async () => {
  const app = await openSheet();
  await app.press("text:Push from Root");
  await settled(app);
  await app.press("text:Push from Header");
  await app.waitFor("text:Bare");
  await app.wait(700);
  await app.press("text:Pop Bare");
  await app.waitFor("text:Bare", { state: "gone" });
  const { heights, atEnd } = await settled(app);
  expect(heights).toBe(atEnd);
});

test("a back swipe the user cancels in a sheet leaves the headerless page without the bar", async () => {
  const app = await openSheet();
  await app.press("text:Push from Root");
  await settled(app);
  await app.press("text:Push from Header");
  await app.waitFor("text:Top taps:0 back:idle");
  await app.wait(700);
  // A moving finger flicks even a short swipe through: lift at rest.
  await app.dragAndHold("id:edge", { x: 60, y: 0 });
  try {
    await app.waitFor("text:/back:dragging/");
  } finally {
    await app.drop();
  }
  await app.waitFor("text:/back:cancelled/");
  await app.wait(800);
  // The bar came in with the swipe and left with it: the top row takes the press.
  await app.press("text:/^Top taps:/");
  await app.waitFor("text:Top taps:1 back:cancelled");
});
