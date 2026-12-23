import { expect, open, test } from "nsh/test";

test("typing replaces the range setSelection selected", async () => {
  const app = await open("./App.tsx");
  await app.wait(50);
  await app.keyboard.press("x");
  expect(app.value("id:name")).toBe("x.pdf");
  // The caret stays after what was typed.
  await app.keyboard.press("y");
  expect(app.value("id:name")).toBe("xy.pdf");
});

test("Backspace deletes the range setSelection selected, then the character before the caret", async () => {
  const app = await open("./App.tsx");
  await app.wait(50);
  await app.keyboard.press("backspace");
  expect(app.value("id:name")).toBe(".pdf");
  await app.keyboard.press("backspace");
  expect(app.value("id:name")).toBe(".pdf");
  // The caret is still at the start, so typing goes there.
  await app.keyboard.press("x");
  expect(app.value("id:name")).toBe("x.pdf");
});
