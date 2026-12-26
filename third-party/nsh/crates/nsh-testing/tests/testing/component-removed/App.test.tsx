import { open, test } from "nsh/test";

test("closing the focused tab gives the focus to the one selected instead", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.press("id:start");
  await app.waitFor("Focused: b");
  await app.press("id:close");
  await app.waitFor("Focused: c");
  await app.press("id:close");
  await app.waitFor("Focused: a");
});

test("a tab taken away and put back is its group's stop again", async () => {
  const app = await open("./Cached.tsx", { platform: "macos" });
  await app.press("id:focus-kept");
  await app.waitFor("Focused: kept");
  // Away, it leaves the stop to the other tab.
  await app.press("id:toggle");
  await app.press("id:focus-other");
  await app.waitFor("Focused: other");
  // Back, it is the group's stop again, as the selected tab, once the focus
  // is on none of them.
  await app.press("id:toggle-other");
  await app.press("id:toggle-other");
  await app.press("id:toggle");
  await app.waitFor("tab kept");
  await app.press("id:focus-kept");
  await app.waitFor("Focused: kept");
});

test("a menu's keys pass over an item taken out while it is open", async () => {
  const app = await open("./Menu.tsx", { platform: "macos" });
  await app.press("id:menu");
  await app.waitFor("last");
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitUntil(() => !app.shows("removed"));
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitFor("Picked: last");
});

test("a toolbar whose first button went takes the focus on the next", async () => {
  const app = await open("./Toolbar.tsx", { platform: "macos" });
  await app.press("id:hide");
  await app.waitUntil(() => !app.shows("button first"));
  await app.press("id:focus");
  await app.waitFor("Focused: second");
});
