import { expect, open, test } from "nsh/test";

// A Dialog's passed-in child is built once, whatever a sibling beside it
// shows: a sibling's change doesn't build the children again.
test("a dialog's children are built once", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("Inner");
  await app.wait(500);
  expect(app.texts().filter((t) => t.startsWith("builds:"))).toEqual(["builds:1"]);
  expect(app.shows("Inner")).toBe(true);
});
