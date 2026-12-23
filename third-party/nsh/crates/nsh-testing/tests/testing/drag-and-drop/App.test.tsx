import { expect, open, test } from "nsh/test";

test("a drag onto a row that takes the value drops there, with where", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 400, height: 600 });
  await app.drag("id:source", "id:row-2");
  await app.waitFor("Dropped: 7 on 2");
  expect(app.shows("Moving card")).toBe(false);
});

test("a row whose canDrop refuses the value takes nothing", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 400, height: 600 });
  await app.drag("id:source", "id:row-3");
  await app.waitUntil(() => !app.shows("Moving card"));
  expect(app.shows("Dropped: none")).toBe(true);
});

test("a drag held near the list's bottom edge scrolls it to rows it renders on the way", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 400, height: 600 });
  // The list is 40 to 440: hold the card 6 points above its bottom edge.
  const source = app.layout("id:source")!;
  await app.dragAndHold("id:source", { x: 0, y: 434 - (source.y + source.height / 2) });
  // Its last row, far out of view, comes under the pointer.
  await app.waitFor("Over: 80:bottom");
  await app.drop();
  await app.waitFor("Dropped: 7 on 80");
});

test("Escape cancels a drag in flight", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 400, height: 600 });
  await app.dragAndHold("id:source", "id:row-2");
  expect(app.shows("Moving card")).toBe(true);
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("Moving card"));
  await app.drop();
  expect(app.shows("Dropped: none")).toBe(true);
});
