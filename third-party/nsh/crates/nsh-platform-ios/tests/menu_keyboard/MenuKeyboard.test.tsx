// UIKit regression: run this directory with `nsh test --target ios`, on a
// simulator with no hardware keyboard connected (I/O > Keyboard). A system
// menu opens while nothing is edited, and the software keyboard stays away,
// whether the surface's root or a focused view holds the hardware keys
// (#7850).
//
// Once the simulator has seen a hardware keyboard, it remembers it across
// launches and shows no keyboard under a menu, with the fault or without:
// these tests then pass either way. Tests that type hardware keys bring that
// about (on iOS 27.2 after a field was edited; on 27.0 one key was reported
// to be enough, which the last case here types). Make the simulator forget
// it before a run that has to catch the fault:
//
//   xcrun simctl spawn <udid> defaults delete com.apple.keyboard.preferences HardwareKeyboardLastSeen
//   xcrun simctl spawn <udid> defaults delete com.apple.keyboard.preferences AutomaticMinimizationEnabled
import { expect, open, test } from "nsh/test";

test("a menu button's menu brings no keyboard", async () => {
  const app = await open("./App.tsx");
  await app.press("Arrange");
  await app.wait(1000);
  expect(app.texts()).toContain("keyboard: down");
  await app.chooseMenuItem("By name");
  await app.waitFor("text:/^last: name/");
});

test("a focused view leaves the keyboard away under a menu", async () => {
  const app = await open("./App.tsx");
  await app.press("id:stop");
  await app.waitFor("text:/focused: true/");
  await app.press("Arrange");
  await app.wait(1000);
  expect(app.texts()).toContain("keyboard: down");
  await app.chooseMenuItem("By date");
  await app.waitFor("text:/^last: date/");
});

test("a held finger's context menu brings no keyboard", async () => {
  const app = await open("./App.tsx");
  await app.longPress("id:held");
  await app.wait(1000);
  expect(app.texts()).toContain("keyboard: down");
  await app.chooseMenuItem("By name");
  await app.waitFor("text:/^last: name/");
});

// Last, as it types hardware keys (see above).
test("shortcuts work with a menu closed again", async () => {
  const app = await open("./App.tsx");
  await app.keyboard.press("k");
  await app.waitFor("text:/shortcuts: 1/");
  await app.press("Arrange");
  await app.closeMenu();
  await app.keyboard.press("k");
  await app.waitFor("text:/shortcuts: 2/");
  await app.press("id:stop");
  await app.waitFor("text:/focused: true/");
  await app.press("Arrange");
  await app.chooseMenuItem("By name");
  await app.waitFor("text:/^last: name/");
  await app.keyboard.press("k");
  await app.waitFor("text:/shortcuts: 3/");
});
