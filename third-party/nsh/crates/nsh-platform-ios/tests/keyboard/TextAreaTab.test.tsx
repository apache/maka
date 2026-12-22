// Tab and Shift+Tab in a multiline input move the focus on, as from a
// single-line input and as in a text area on the other backends, instead of
// `UITextView` typing a tab character into it.
import { expect, open, test } from "nsh/test";

test("Tab and Shift+Tab leave a text area without typing a tab", async () => {
  const app = await open("./TextAreaTab.tsx");
  await app.type("id:area", "hi");
  await app.waitFor("text:focus:area");
  await app.waitFor('text:area:"hi"');
  await app.waitFor("text:marked:false");
  await app.keyboard.press("tab");
  await app.waitFor("text:focus:after");
  expect(app.shows('text:area:"hi"')).toBe(true);

  await app.type("id:area", "");
  await app.waitFor("text:focus:area");
  await app.keyboard.press("shift+tab");
  await app.waitFor("text:focus:before");
  expect(app.shows('text:area:"hi"')).toBe(true);
});
