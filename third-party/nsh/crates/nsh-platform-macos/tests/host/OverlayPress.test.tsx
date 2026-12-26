// A press in an overlay's panel keeps its window focused
// (`OverlayPress.tsx`): the test host runs in the background, where NSH
// decides which window has the keyboard
// (`nsh test crates/nsh-platform-macos/tests/host --target macos`).
import { expect, open, test } from "nsh/test";

test("a press in a popover leaves its window focused", async () => {
  const app = await open("./OverlayPress.tsx");
  await app.waitFor("Focused: true");
  await app.press("Options");
  await app.waitFor("Keep");
  await app.press("Keep");
  await app.waitFor("Kept: 1");
  await app.wait(200);
  expect(app.shows("Focused: true")).toBe(true);
  await app.press("Done");
  await app.waitFor("Open: false");
  await app.wait(200);
  expect(app.shows("Focused: true")).toBe(true);
});
