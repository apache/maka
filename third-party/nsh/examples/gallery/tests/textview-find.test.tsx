// The TextView demo's Find tab: the matches of the field's text in a
// long reply show a background, the current one a stronger one; Next
// moves the current match and scrolls it into view; a query with no
// match, or an empty field, leaves the reply as it was.
import { beforeEach, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

let app: App;
beforeEach(async () => {
  app = await open("../App.tsx", { platform: "macos", width: 390, height: 844, storage: { lastDemo: "TextView" } });
  await app.press("text:Find");
  await app.waitFor("id:reply");
});

/** The background behind the `n`th place the reply reads `text`. */
const behind = (text: string, n: number) => app.spanStyle(`id:reply >> text:${text} >> nth=${n}`).backgroundColor ?? null;

test("every match shows, the current one stronger", async () => {
  await app.waitFor("1 of 8");
  const current = behind("café", 0);
  const other = behind("café", 1);
  expect(current).not.toBe(null);
  expect(other).not.toBe(null);
  expect(current).not.toBe(other);
  // Text outside the matches, the emoji and the bold title, keeps its own.
  expect(behind("Lisbon", 0)).toBe(null);
  expect(behind("Trip notes", 0)).toBe(null);
});

test("Next moves the current match and scrolls it into view", async () => {
  const top = app.layout("id:reply")!.y;
  const current = behind("café", 0);
  for (let i = 0; i < 6; i++) await app.press("label:Next");
  await app.waitFor("7 of 8");
  await app.waitUntil(() => app.layout("id:reply")!.y < top - 40);
  expect(behind("café", 0)).not.toBe(current);
  await app.press("label:Previous");
  await app.waitFor("6 of 8");
});

test("no match, or an empty field, leaves the reply as it was", async () => {
  await app.type("id:find", "zebra");
  await app.waitFor("No matches");
  expect(behind("café", 0)).toBe(null);
  await app.type("id:find", "");
  await app.waitFor("No matches");
  expect(behind("café", 1)).toBe(null);
});
