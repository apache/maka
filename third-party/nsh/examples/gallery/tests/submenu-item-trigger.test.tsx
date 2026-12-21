import { beforeEach, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

let app: App;
beforeEach(async () => {
  app = await open("./fixtures/submenu-item-trigger.tsx", { platform: "macos", width: 480, height: 360 });
  // Down on the focused trigger opens the menu at `Available`; Down to `Break`.
  await app.keyboard.press("tab");
  await app.keyboard.press("down");
  await app.waitFor("Break");
  await app.keyboard.press("down");
});

for (const key of ["right", "enter", "space"]) {
  test(`${key} on a MenuItem trigger opens its submenu at the first item`, async () => {
    await app.keyboard.press(key);
    await app.waitFor("Away");
    await app.keyboard.press("down");
    await app.keyboard.press("enter");
    await app.waitFor("text:chose: Meeting");
  });
}

test("Escape gives the focus back to the trigger, which opens it at the first item again", async () => {
  await app.keyboard.press("right");
  await app.waitFor("Away");
  await app.keyboard.press("escape");
  expect(app.shows("Away")).toBe(false);
  expect(app.shows("Available")).toBe(true);
  await app.keyboard.press("right");
  await app.waitFor("Away");
  // Up wraps past the disabled `Off` to `Lunch`.
  await app.keyboard.press("up");
  await app.keyboard.press("enter");
  await app.waitFor("text:chose: Lunch");
});

test("pressing a MenuItem trigger opens its submenu and is not a choice", async () => {
  await app.press("Break");
  await app.waitFor("Away");
  expect(app.shows("text:chose: none")).toBe(true);
  await app.press("Meeting");
  await app.waitFor("text:chose: Meeting");
});
