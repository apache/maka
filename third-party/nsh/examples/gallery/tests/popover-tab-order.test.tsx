// A popover's content follows its trigger in the Tab order, wherever the
// platform puts the panel's view: Shift+Tab from its first stop goes back
// to the trigger, Tab past its last stop to what follows the popover, and
// Shift+Tab from there back into the panel; Tab from the last stop goes
// on past the panel. With `--target web` the browser's keys move the focus.
import { expect, open, test } from "nsh/test";

test("a popover's content follows its trigger in the Tab order", async () => {
  const app = await open("./fixtures/popover-tab-order.tsx", { platform: "macos", width: 400, height: 400 });
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.waitFor("text:focus before trigger");
  await app.keyboard.press("enter");
  await app.waitFor("text:focus before trigger one");
  await app.keyboard.press("shift+tab");
  await app.waitFor("text:focus before trigger one trigger");
  expect(app.shows("text:two")).toBe(true);
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.waitFor("text:focus before trigger one trigger one two after");
  await app.keyboard.press("shift+tab");
  await app.waitFor("text:focus before trigger one trigger one two after two");
  // The last stop: Tab leaves the app's stops (the browser's go on out of
  // the page), not back into the panel the DOM has after it.
  await app.keyboard.press("tab");
  await app.waitFor("text:focus before trigger one trigger one two after two after");
  await app.keyboard.press("tab");
  await app.wait(300);
  expect(app.shows("text:/after two after one/")).toBe(false);
});
