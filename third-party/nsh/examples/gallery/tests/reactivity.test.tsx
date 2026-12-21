// The Reactivity demo: `computed(async fn)` loads the moons of the planet
// picked, `<Loading>` shows its placeholder until the first load ends, and
// a `linkedSignal` pick resets when the moons change. The test's clock
// runs the pretend server's delay.
import { beforeEach, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

let app: App;
beforeEach(async () => {
  app = await open("../App.tsx", { clock: {} });
  // The pretend server answers only when the test runs the clock.
  app.clock!.pause();
  await app.press("role:button[Reactivity]");
});

test("shows the placeholder until the first load, then keeps the list while loading again", async () => {
  await app.waitFor("Loading moons…");
  // The content is built, hidden: its load runs.
  expect(app.texts()).not.toContain("state: pending");
  await app.clock!.runFor(1000);
  await app.waitFor("text:state: ready");
  expect(app.texts()).not.toContain("Loading moons…");
  await app.waitFor("text:moon: Moon");

  await app.press("role:button[Mars]");
  await app.waitFor("text:state: refreshing");
  // Loading again keeps the content: no placeholder.
  expect(app.texts()).not.toContain("Loading moons…");
  await app.clock!.runFor(1000);
  await app.waitFor("text:state: ready");
  expect(app.texts()).toContain("Deimos");
  await app.waitFor("2 loads");
});

test("a pick holds until the planet changes", async () => {
  await app.clock!.runFor(1000);
  await app.press("role:button[Mars]");
  await app.clock!.runFor(1000);
  await app.waitFor("text:moon: Phobos");
  await app.press("role:button[Deimos]");
  await app.waitFor("text:moon: Deimos");
  await app.press("role:button[Jupiter]");
  await app.clock!.runFor(1000);
  await app.waitFor("text:moon: Io");
});
