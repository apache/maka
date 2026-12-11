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
  await app.drag("id:edge", { x: 60, y: 0 });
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

// Detaching a sibling stack whose active page hid the TabBar must restore the
// bar on the surviving page rather than leaving it hidden.
test("detaching a stack that hid the TabBar restores it on the surviving page", async () => {
  const app = await open("./BottomBar.tsx");
  await app.waitFor("depth=1 selected=0 hits=0");
  await app.press("id:mount-hiding-stack");
  await app.waitFor("overlay=1");
  await app.wait(600);
  await app.press("id:unmount-hiding-stack");
  await app.waitFor("depth=1 selected=0 hits=0");
  await app.wait(600);
  await app.press("id:tap-tab-stats");
  await app.waitFor("depth=1 selected=1 hits=0");
});
