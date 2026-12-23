// UIKit TabBar + NavStack regression: run with `nsh test --target ios`.
import { expect, open, test } from "nsh/test";

test("hidesBottomBarWhenPushed survives cancelled edge swipe and restores on settled pop", async () => {
  const app = await open("./BottomBar.tsx");
  await app.waitFor("depth=1 selected=0 hits=0");

  // Root page shows the system TabBar: tapping bottom-right hits Stats, not the view behind it.
  await app.press("id:tap-tab-stats");
  await app.waitFor("depth=1 selected=1 hits=0");

  // Push a page with hidesBottomBarWhenPushed: TabBar hides and bottom area is reachable.
  await app.press("id:push-hiding");
  await app.waitFor("depth=2 selected=1 hits=0");
  await app.wait(600);
  await app.press("id:bottom-right");
  await app.waitFor("depth=2 selected=1 hits=1");

  // Partial edge swipe cancelled: page stays pushed and TabBar stays hidden.
  // A moving finger flicks even a short swipe through. Lift at rest.
  await app.dragAndHold("id:edge", { x: 60, y: 0 });
  try {
    await app.waitFor("text:back dragging");
  } finally {
    await app.drop();
  }
  await app.waitFor("text:back cancelled");
  await app.wait(800);
  expect(app.shows("depth=2 selected=1 hits=1")).toBe(true);
  await app.press("id:bottom-right");
  await app.waitFor("depth=2 selected=1 hits=2");

  // Completed edge swipe: settles back on root and restores the TabBar.
  await app.drag("id:edge", { x: 300, y: 0 });
  await app.waitFor("depth=1 selected=1 hits=2");
  await app.wait(600);
  await app.press("id:tap-tab-home");
  await app.waitFor("depth=1 selected=0 hits=2");

  // Non-interactive pop also reconciles the TabBar at didShow.
  await app.press("id:push-hiding");
  await app.waitFor("depth=2 selected=0 hits=2");
  await app.wait(600);
  await app.press("id:pop-page");
  await app.waitFor("depth=1 selected=0 hits=2");
  await app.wait(600);
  await app.press("id:tap-tab-stats");
  await app.waitFor("depth=1 selected=1 hits=2");
});

// A bar the stack moved out of sight is also hidden once the slide ends; a pop
// has to find it and bring it back, or the root page is left with no tab bar.
test("a pop brings back the TabBar that a push hid", async () => {
  const app = await open("./BottomBar.tsx");
  await app.waitFor("depth=1 selected=0 hits=0");
  await app.press("id:push-hiding");
  await app.waitFor("depth=2 selected=0 hits=0");
  await app.wait(600);
  await app.press("id:pop-page");
  await app.waitFor("depth=1 selected=0 hits=0");
  await app.wait(600);
  await app.press("id:tap-tab-stats");
  await app.waitFor("depth=1 selected=1 hits=0");
});
