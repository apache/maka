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
  await app.press("id:shared-tile-2");
  await app.waitFor("id:shared-large");
  expect(app.shows("Tap a photo")).toBe(false);
  expect(app.count("id:shared-tile-2")).toBe(0);
  await app.press("id:shared-large");
  await app.waitFor("id:shared-tile-2");
  expect(app.shows("Tap a photo")).toBe(true);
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
