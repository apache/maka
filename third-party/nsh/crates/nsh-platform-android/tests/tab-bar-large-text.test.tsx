// Run with --target android at the default text size and again after
// `adb shell settings put system font_scale 2.0` (then put back 1.0): the bar
// grows with its labels, so a larger text size does not cut them off.
import { expect, open, test } from "nsh/test";

test("the tab bar is tall enough for its labels at the system's text size", async () => {
  const app = await open("./TabBarLargeText.tsx");
  await app.waitFor("Tab bar");
  // The tabs, above the navigation bar the bar reaches under.
  const tabs = app.layout("id:tab-bar")!.height - app.layout("id:inset")!.height;
  if (app.shows("Default text")) {
    // Material 3 Expressive's 64 dp.
    expect(Math.round(tabs)).toBe(64);
  } else if (app.shows("Larger text")) {
    // 12 sp labels at 1.5× and more need more than the 16 dp 64 dp leaves them.
    expect(tabs).toBeGreaterThan(64);
  }
});
