import { open, test } from "nsh/test";

test("a sheet in a tab accepts taps and scrolls after reopening", async () => {
  const app = await open("./TabDialog.tsx");
  await app.press("Open sheet");
  await app.waitFor("Close sheet");
  await app.press("Row 1");
  await app.waitFor("selected:1");
  await app.wait(600);

  await app.press("Open sheet");
  await app.waitFor("Close sheet");
  await app.drag("id:sheet-list", { x: 0, y: -350 });
  await app.waitFor("Row 15");
  await app.press("Close sheet");
  await app.waitFor("selected:1");
});
