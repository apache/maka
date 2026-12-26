// Run with --target android and a docked software keyboard, on Android 10 or older as well as on 11 or later: before
// 11 the system reports the navigation bar and the keyboard as one inset, which `SafeInsets` takes apart.
import { type App, expect, open, test } from "nsh/test";

/** The number the page shows after `name`. */
const shown = (app: App, name: string) =>
  Number(app.texts().find((text) => text.startsWith(`${name} `))!.slice(name.length + 1));

test("the keyboard leaves the bottom safe area and the tab bar as they were", async () => {
  const app = await open("./KeyboardInsets.tsx");
  // The navigation bar alone is no keyboard.
  await app.waitFor("text:keyboard 0");
  await app.wait(500);
  const safeArea = shown(app, "safe-area"), tabBar = app.layout("id:tab-bar")!.height;
  await app.type("id:field", "a");
  await app.wait(1000);
  expect(shown(app, "keyboard")).toBeGreaterThan(100);
  expect(shown(app, "safe-area")).toBe(safeArea);
  expect(app.layout("id:tab-bar")!.height).toBe(tabBar);
});
