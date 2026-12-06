// A sideways row of cards inside a page that refreshes: a downward drag that
// starts on a card pulls the page to refresh, and a sideways one scrolls the
// row. Android's: on the other backends the platform's scroll views decide.
import { expect, open, test } from "nsh/test";

test("a downward drag on a sideways row pulls the page around it to refresh", async () => {
  const app = await open("./fixtures/refresh-around-row.tsx");
  if (!app.shows("Platform: android")) return;
  await app.drag("Card 1", { x: 0, y: 300 });
  await app.waitFor("text:refreshes: 1");
  expect(app.texts()).toContain("row: at start");
});

test("a sideways drag on the row scrolls it without refreshing the page", async () => {
  const app = await open("./fixtures/refresh-around-row.tsx");
  if (!app.shows("Platform: android")) return;
  await app.drag("Card 1", { x: -200, y: 0 });
  await app.waitFor("text:row: scrolled");
  await app.wait(600);
  expect(app.texts()).toContain("refreshes: 0");
});
