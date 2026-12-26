import { expect, open, test } from "nsh/test";

test("texts reads the texts on screen, or what each match shows", async () => {
  const app = await open("./App.tsx");
  await app.press("id:case-web-control-flow");
  // Without a selector: every text on screen, in order.
  expect(app.texts()).toContain("Alpha at 0 pressed 0");
  // With one: what each match shows, one string per match in count's order.
  expect(app.texts("id:items >> text:/pressed/")).toEqual([
    "Alpha at 0 pressed 0",
    "Beta at 1 pressed 0",
    "Gamma at 2 pressed 0",
  ]);
  // The texts inside a match, joined with nothing between.
  expect(app.texts("id:items")).toEqual(["Alpha at 0 pressed 0Beta at 1 pressed 0Gamma at 2 pressed 0"]);
  // A case's button shows no text; a selector matching none reads none.
  expect(app.texts("id:case-web-url")).toEqual([""]);
  expect(app.texts("id:no-such-view")).toEqual([]);
});
