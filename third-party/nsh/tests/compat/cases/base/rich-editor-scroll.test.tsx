import { expect, open, test } from "nsh/test";

test("RichEditor restores offsets and reveals unmounted positions", async () => {
  const app = await open("./App.tsx");
  await app.press("id:case-base-rich-editor-scroll");
  await app.waitFor("Viewport 280 × 120");
  await app.press("text:Read offset");
  await app.waitFor("Read offset 0,0, target unmounted true");
  await app.press("text:Resize editor");
  await app.waitFor("Viewport 280 × 156");
  await app.press("text:Restore offset");
  await app.waitFor("Offset 96");

  await app.press("text:Jump to heading");
  await app.waitFor("Jump target");
  await app.wait(1500);
  await app.press("text:Check heading");
  const centered = "Centered true, selection preserved true, offset matches true";
  await app.waitFor(centered);
  await app.press("text:Nearest heading");
  await app.press("text:Check heading");
  await app.waitFor(centered);

  await app.press("text:Back to top");
  await app.waitFor("Offset 0");
  await app.press("text:Move caret to heading");
  await app.waitFor("Jump target");
  expect(app.texts()).not.toContain("Offset 0");
});
