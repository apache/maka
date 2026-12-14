// `RichEditor`'s `details` blocks on a phone, where the text input at the
// caret holds the text before it (the input method reads it).
import { expect, open, test } from "nsh/test";

test("on a phone the input no longer holds the closed block's text", async () => {
  const app = await open("./fixtures/rich-editor-details.tsx", { platform: "android" });
  await app.waitFor("text:Last body text");
  await app.press("text:Last body text");
  await app.keyboard.press("end");
  await app.press("role:button[Last summary]");
  // The text input at the caret held the text before it: now the summary's.
  await app.waitFor("text:Last body text", { state: "gone" });
  expect(app.count("text:Last body text")).toBe(0);
});
