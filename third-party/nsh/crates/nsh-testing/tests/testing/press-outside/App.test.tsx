import { expect, open, test } from "nsh/test";

test("a press tells an overlay's onPressOutside where the finger went down", async () => {
  const app = await open("./App.tsx");
  await app.press("id:button");
  expect(app.shows("Outside: 282 30")).toBe(true);
});

test("a press at a position tells it that point", async () => {
  const app = await open("./App.tsx");
  await app.press("id:button", { position: { x: 4, y: 6 } });
  expect(app.shows("Outside: 260 22")).toBe(true);
});

test("a secondary click outside an overlay only closes it: no menu opens", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.rightClick("id:row");
  expect(app.shows("Outside: 60 154")).toBe(true);
  expect(app.shows("Menus: 0")).toBe(true);
});

test("on a desktop it closes the overlay wherever it lands outside it", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.rightClick("id:button");
  expect(app.shows("Outside: 282 30")).toBe(true);
});

test("a desktop app with no window of its own closes the overlay too", async () => {
  const app = await open("./Root.tsx", { platform: "macos" });
  await app.rightClick("id:row");
  expect(app.shows("Outside: 60 154")).toBe(true);
  expect(app.shows("Menus: 0")).toBe(true);
});

test("on the web it closes the overlay through the view listening", async () => {
  const app = await open("./Root.tsx", { platform: "web" });
  // A secondary button's press is no press there: a view listening to
  // neither hears nothing.
  await app.rightClick("id:button");
  expect(app.shows("Outside: none")).toBe(true);
  await app.rightClick("id:row");
  expect(app.shows("Outside: 60 154")).toBe(true);
  expect(app.shows("Menus: 0")).toBe(true);
});

test("the keyboard asks the view listening for its menu while an overlay is shown", async () => {
  const app = await open("./Root.tsx", { platform: "linux" });
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("shift+f10");
  expect(app.shows("Menus: 1")).toBe(true);
  expect(app.shows("Outside: none")).toBe(true);
});

test("a menu a press outside leaves open lets the row's menu open in one secondary click", async () => {
  const app = await open("./FilterMenu.tsx", { platform: "macos" });
  await app.press("id:filter");
  await app.waitFor("Newest");
  await app.rightClick("id:row");
  await app.waitFor("Menus: 1");
  expect(app.shows("Cancels: 1")).toBe(true);
  await app.waitFor("Newest", { state: "gone" });
});

test("a primary press outside such a menu is only reported", async () => {
  const app = await open("./FilterMenu.tsx", { platform: "macos" });
  await app.press("id:filter");
  await app.waitFor("Newest");
  await app.press("id:row");
  await app.waitFor("Cancels: 1");
  expect(app.shows("Newest")).toBe(true);
});

test("on the web such a menu lets the row listening open its menu in one secondary click", async () => {
  const app = await open("./FilterMenu.tsx", { platform: "web" });
  await app.press("id:filter");
  await app.waitFor("Newest");
  await app.rightClick("id:row");
  await app.waitFor("Menus: 1");
  expect(app.shows("Cancels: 1")).toBe(true);
  await app.waitFor("Newest", { state: "gone" });
});

test("a popover a press outside leaves open lets the row's menu open in one secondary click", async () => {
  const app = await open("./FilterPopover.tsx", { platform: "macos" });
  await app.press("id:filter");
  await app.waitFor("Newest");
  await app.rightClick("id:row");
  await app.waitFor("Menus: 1");
  expect(app.shows("Cancels: 1")).toBe(true);
  await app.waitFor("Newest", { state: "gone" });
});

for (const platform of ["macos", "windows", "linux", "web"] as const) {
  test(`on ${platform} a secondary click on another context menu's row moves the menu there in one click`, async () => {
    const app = await open("./RowMenus.tsx", { platform });
    await app.rightClick("id:row-A");
    await app.waitFor("A menu");
    await app.rightClick("id:row-B");
    await app.waitFor("B menu");
    await app.waitFor("A menu", { state: "gone" });
    expect(app.shows("Changes: A+A-B+")).toBe(true);
  });
}
