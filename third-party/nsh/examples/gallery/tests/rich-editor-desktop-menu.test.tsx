// A right click in a RichEditor on a desktop opens its edit menu; an
// app's `onContextMenu` (a JS handler) around the editor takes the click
// instead. Also runs on a real window (`--target macos`).
import { expect, open, test } from "nsh/test";

test("the edit menu selects all and cuts", async () => {
  const app = await open("./fixtures/rich-editor-desktop-menu.tsx", { platform: "macos" });
  await app.waitFor("text:doc: [alpha beta gamma]");
  await app.press("text:alpha beta gamma");
  await app.rightClick("text:alpha beta gamma");
  await app.chooseMenuItem("Select All");
  await app.rightClick("text:alpha beta gamma");
  await app.chooseMenuItem("Cut");
  await app.waitFor("text:doc: []");
  expect(app.clipboard()).toBe("alpha beta gamma");
});

test("an app's JS onContextMenu around the editor takes the right click", async () => {
  const app = await open("./fixtures/rich-editor-desktop-menu.tsx", { platform: "macos" });
  await app.waitFor("text:app menu: 0");
  await app.rightClick("text:wrapped editor");
  await app.waitFor("text:app menu: 1");
  expect(app.menu()).toBe(null);
});
