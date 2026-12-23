import { expect, open, test } from "nsh/test";

test("a press on a button takes the keys from the field", async () => {
  const app = await open("./PressBlur.tsx", { platform: "macos", width: 300, height: 200 });
  await app.type("field", "a");
  await app.press("button");
  await app.waitFor("text:/presses: 1/");
  await app.keyboard.press("x");
  await app.keyboard.press("k");
  await app.waitFor("text:/shortcut: 1/");
  expect(app.value("field")).toBe("a");
});
