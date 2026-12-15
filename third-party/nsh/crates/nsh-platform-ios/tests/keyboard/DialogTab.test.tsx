// With a dialog open, Tab walks the dialog's stops, not the controls it
// covers: from no focus (the surface root holds the keys) and from a control
// behind it, as on the other backends.
import { expect, open, test } from "nsh/test";

test("Tab with nothing focused goes into the open dialog", async () => {
  const app = await open("./DialogTab.tsx");
  await app.waitFor("id:behind-a");
  await app.keyboard.press("mod+,");
  await app.waitFor("id:inside-a");
  await app.wait(600);
  await app.keyboard.press("tab");
  await app.waitFor("text:focus:inside-a");
  await app.keyboard.press("enter");
  await app.waitFor("text:pressed:inside-a");
  expect(app.shows("text:pressed:behind-a")).toBe(false);
});

test("Tab from a control behind the open dialog goes into it", async () => {
  const app = await open("./DialogTab.tsx");
  await app.waitFor("id:behind-a");
  await app.keyboard.press("tab");
  await app.waitFor("text:focus:behind-a");
  await app.keyboard.press("mod+,");
  await app.waitFor("id:inside-a");
  await app.wait(600);
  await app.keyboard.press("tab");
  await app.waitFor("text:focus:inside-a");
});
