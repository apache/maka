// A secondary click outside an open context menu, on its trigger or on
// another view listening to `onContextMenu`, only closes it: it opens no
// other menu. The next one opens it again, also when the app owns `open`.
import { expect, open, test } from "nsh/test";

test("a secondary click outside an open context menu only closes it", async () => {
  const app = await open("./fixtures/context-menu-controlled.tsx", { platform: "macos" });
  await app.rightClick("text:row");
  await app.waitFor("text:menu-row");
  await app.rightClick("text:row");
  await app.waitFor("text:changes: oc");
  await app.waitFor("text:menu-row", { state: "gone" });
  await app.rightClick("text:row");
  await app.waitFor("text:changes: oco");
  expect(app.count("text:menu-row")).toBe(1);
  await app.rightClick("text:other");
  await app.waitFor("text:changes: ococ");
  await app.waitFor("text:menu-row", { state: "gone" });
});
