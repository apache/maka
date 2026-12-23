import { expect, open, test } from "nsh/test";

test("a cover moved off screen leaves the button under it free", async () => {
  const app = await open("./App.tsx");
  await app.press("Behind");
  expect(app.shows("Pressed: behind")).toBe(true);
});

test("a cover moved over a button covers it", async () => {
  const app = await open("./App.tsx");
  await expect(() => app.press("Moved under")).rejects.toMatchObject({ code: "ERR_NSH_TEST_COVERED" });
  expect(app.shows("Pressed: none")).toBe(true);
});

test("a cover covers what it is scaled over", async () => {
  const app = await open("./App.tsx");
  await app.press("Shrunk under");
  expect(app.shows("Pressed: shrunk under")).toBe(true);
  await expect(() => app.press("Grown under")).rejects.toMatchObject({ code: "ERR_NSH_TEST_COVERED" });
  expect(app.shows("Pressed: shrunk under")).toBe(true);
});

test("a press lands on a moved target where it is drawn", async () => {
  const app = await open("./App.tsx");
  // On its text, as a finger taps what it reads.
  await app.press("Shifted");
  expect(app.shows("Pressed: shifted at 50 8.5 on the page at 60 508.5")).toBe(true);
  await app.press("Shifted", { position: { x: 10, y: 10 } });
  expect(app.shows("Pressed: shifted at 10 10 on the page at 20 510")).toBe(true);
});

test("the mouse hovers a moved view where it is drawn", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.hover("Shifted");
  expect(app.shows("Pressed: mouse at 50 8.5")).toBe(true);
});

test("a cover an animation moves covers what it is over now", async () => {
  const app = await open("./App.tsx", { clock: {} });
  app.clock!.pause();
  await expect(() => app.press("Near row")).rejects.toMatchObject({ code: "ERR_NSH_TEST_COVERED" });
  await app.press("Open drawer");
  // Halfway: the scrim is pushed 100 points aside, past the near row only.
  await app.clock!.runFor(500);
  await app.press("Near row");
  expect(app.shows("Pressed: near row")).toBe(true);
  await expect(() => app.press("Far row")).rejects.toMatchObject({ code: "ERR_NSH_TEST_COVERED" });
  // Open: both rows are free.
  await app.clock!.runFor(600);
  await app.press("Far row");
  expect(app.shows("Pressed: far row")).toBe(true);
});
