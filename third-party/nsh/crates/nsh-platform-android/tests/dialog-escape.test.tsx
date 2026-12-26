// Run with --target android: each dialog is an Android window, which gets the key first.
import { expect, open, test } from "nsh/test";

test("Escape closes the top dialog, then the one under it", async () => {
  const app = await open("./DialogEscape.tsx");
  await app.press("Open inner");
  await app.waitFor("Inner");
  await app.keyboard.press("shift+escape");
  await app.waitFor("Log: shortcut");
  expect(app.shows("Inner")).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("Log: shortcut, inner cancel");
  expect(app.shows("Inner")).toBe(false);
  expect(app.shows("Outer")).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("Log: shortcut, inner cancel, outer cancel");
  expect(app.shows("Outer")).toBe(false);
});

test("Escape is reported to a dialog that closeOnEscape keeps open", async () => {
  const app = await open("./DialogEscape.tsx");
  await app.press("Keep open");
  await app.press("Open inner");
  await app.waitFor("Inner");
  await app.keyboard.press("escape");
  await app.waitFor("Log: inner cancel");
  expect(app.shows("Inner")).toBe(true);
});
