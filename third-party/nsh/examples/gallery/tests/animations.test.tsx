// Motions: presets grouped by what they are for, played on a tap.
import { expect, open, test } from "nsh/test";

test("the motion presets switch groups and play on a tap", async () => {
  const app = await open("../App.tsx");
  await app.press("label:Animations");
  await app.waitFor("Motion presets");
  for (const title of ["Staggered entrance", "Keyframes", "Aurora"]) expect(app.shows(title)).toBe(true);
  // Attention seekers first.
  expect(app.shows("shake")).toBe(true);
  expect(app.shows("fadeOut")).toBe(false);
  await app.press("role:button[shake]");
  await app.press("role:tab[Exit]");
  await app.waitFor("fadeOut");
  expect(app.shows("shake")).toBe(false);
  // An exit comes back after it plays.
  await app.press("role:button[fadeOut]");
  await app.wait(1200);
  expect(app.shows("fadeOut")).toBe(true);
});

test("the bounded drag switches its range", async () => {
  const app = await open("../App.tsx");
  await app.press("label:Animations");
  await app.waitFor("Bounded drag");
  await app.drag("id:bounded-knob", { x: 200, y: 0 });
  await app.press("role:tab[Narrow]");
  await app.drag("id:bounded-knob", { x: -40, y: 0 });
  expect(app.shows("drag.diffClamp(0, max)")).toBe(true);
});

test("a shared element tile opens into the large view and goes back", async () => {
  const app = await open("../App.tsx");
  await app.press("label:Animations");
  await app.waitFor("Shared element");
  expect(app.shows("Tap a photo")).toBe(true);
  expect(app.shows('sharedResize="layout"')).toBe(true);
  // The tiles have the stage's 2:1 shape, as the large view they open into.
  const tile = app.layout("id:shared-tile-1")!;
  expect(Math.abs(tile.width / tile.height - 2)).toBeLessThan(0.1);
  await app.press("id:shared-tile-2");
  await app.waitFor("id:shared-large");
  const large = app.layout("id:shared-large")!;
  expect(Math.abs(large.width / large.height - 2)).toBeLessThan(0.1);
  expect(app.count("id:shared-tile-2")).toBe(0);
  // The large view lands where the stage is.
  const stage = app.layout("id:shared-stage")!;
  expect(large.x).toBe(stage.x);
  expect(large.width).toBe(stage.width);
  await app.press("id:shared-large");
  await app.waitFor("id:shared-tile-2");
  expect(app.count("id:shared-large")).toBe(0);
  // Clipped, then scaled, it opens and goes back the same way.
  for (const mode of ["Clip", "Scale"]) {
    await app.press(`role:tab[${mode}]`);
    expect(app.shows(`sharedResize="${mode.toLowerCase()}"`)).toBe(true);
    await app.press("id:shared-tile-0");
    await app.waitFor("id:shared-large");
    await app.press("id:shared-large");
    await app.waitFor("id:shared-tile-0");
  }
});

test("a shared bounds card opens into its detail and goes back", async () => {
  const app = await open("../App.tsx");
  await app.press("label:Animations");
  await app.waitFor("Shared bounds");
  await app.press("id:bounds-card-3");
  await app.waitFor("id:bounds-detail");
  expect(app.count("id:bounds-card-1")).toBe(0);
  await app.press("id:bounds-detail");
  await app.waitFor("id:bounds-card-3");
  expect(app.count("id:bounds-detail")).toBe(0);
});

test("a photo in two scoped rows opens out of the row it was tapped in", async () => {
  const app = await open("../App.tsx");
  await app.press("label:Animations");
  await app.waitFor("Shared scope");
  expect(app.shows("Tap a photo in either row")).toBe(true);
  await app.press("id:scope-favorites-moon");
  await app.waitFor("id:scope-large");
  expect(app.shows("From Favorites")).toBe(true);
  // The label is part of the large photo, so it moves with it.
  const large = app.layout("id:scope-large")!;
  const label = app.layout("From Favorites")!;
  expect(label.x >= large.x && label.y >= large.y).toBe(true);
  expect(label.x + label.width <= large.x + large.width).toBe(true);
  // Only the tapped row's photo goes; the other row keeps its own.
  expect(app.count("id:scope-favorites-moon")).toBe(0);
  expect(app.count("id:scope-recent-moon")).toBe(1);
  // Another row's photo, with this one open: this one goes back as the
  // other opens.
  await app.press("id:scope-recent-booster");
  await app.waitFor("From Recent");
  expect(app.count("id:scope-favorites-moon")).toBe(1);
  expect(app.count("id:scope-recent-booster")).toBe(0);
  await app.press("id:scope-large");
  await app.waitFor("id:scope-recent-booster");
  expect(app.count("id:scope-large")).toBe(0);
});
