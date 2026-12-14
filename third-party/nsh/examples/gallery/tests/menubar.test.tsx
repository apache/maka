// On Windows and Linux the gallery's menu button shows `MenuBar` in the
// title bar: the same menus macOS shows in its menu bar, with the Edit menu
// NSH adds, and a choice runs the gallery's handler.
import { expect, open, test } from "nsh/test";

test("the menu button shows the application menu as a bar", async () => {
  const app = await open("../App.tsx", { platform: "windows", width: 1200, height: 800 });
  await app.waitFor("role:button[System]");
  await app.press("role:button[Menu bar]");
  await app.waitFor("Edit");
  await app.press("Help");
  await app.waitFor("GitHub");
  await app.press("About");
  const [dialog] = app.dialogs();
  expect(dialog.title).toBe("Gallery");
});

test("macOS keeps its menus in the system menu bar", async () => {
  const app = await open("../App.tsx", { platform: "macos", width: 1200, height: 800 });
  await app.waitFor("role:button[System]");
  await expect(() => app.press("role:button[Menu bar]")).rejects.toThrow();
});
