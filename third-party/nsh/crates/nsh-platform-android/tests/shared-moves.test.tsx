// Run with --target android. A shared element and a shared bounds card
// restack themselves and the layout-only views they are in mid-move, which
// on Android inserts the moving views again: their moves must go on, so
// each ends where the layout put it. A press lands where the core laid a
// view out; it reaches the view only if the native view is there too.
import { expect, open, test } from "nsh/test";

test("a shared element ends its move at its own frame", async () => {
  const app = await open("./SharedMoves.tsx");
  await app.waitFor("tile=false card=false probes=0");
  await app.press("id:tile");
  await app.waitFor("tile=true card=false probes=0");
  // The spring settles in well under a second.
  await app.wait(1000);
  // The large view covers the probe. Stopped where it started, it would
  // be the tile's size at the tile's place, and the probe would take this
  // press.
  await app.press("id:tile-probe");
  await app.waitFor("tile=false card=false probes=0");
  expect(app.shows("probes=1")).toBe(false);
});

test("a shared bounds card closes back to its own size", async () => {
  const app = await open("./SharedMoves.tsx");
  await app.waitFor("tile=false card=false probes=0");
  await app.press("id:card");
  await app.waitFor("tile=false card=true probes=0");
  await app.wait(1000);
  await app.press("id:detail");
  await app.waitFor("tile=false card=false probes=0");
  await app.wait(1000);
  // Stopped at the detail's size, the card would cover the probe and take
  // this press, opening again.
  await app.press("id:probe");
  await app.waitFor("tile=false card=false probes=1");
  expect(app.shows("tile=false card=true")).toBe(false);
});
