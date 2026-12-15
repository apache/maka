// Run with --target android to exercise Material 3 tab selection in both appearances, each tab's
// selected icon (an SVG, an SVG with a fallback, a drawable) swapping in as the selection moves.
import { open, test } from "nsh/test";

test("SVG tabs are selectable in light and dark mode", async () => {
  const app = await open("./TabBarIcons.tsx");
  const target = "id:tab-tap-target";
  const pressTab = (index: number) =>
    app.press(target, { position: { x: app.layout(target)!.width * (index + 0.5) / 3, y: 32 } });

  await app.setColorScheme("light");
  await app.waitFor("Appearance: light, selected: 0, badge: 0");
  await pressTab(1);
  await app.waitFor("Appearance: light, selected: 1, badge: 0");
  await app.press("id:badge");
  await app.waitFor("Appearance: light, selected: 1, badge: 1");

  await app.setColorScheme("dark");
  await app.waitFor("Appearance: dark, selected: 1, badge: 1");
  await pressTab(0);
  await app.waitFor("Appearance: dark, selected: 0, badge: 1");
  await pressTab(2);
  await app.waitFor("Appearance: dark, selected: 2, badge: 1");
});
