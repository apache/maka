// Run with --target android. A tap on a scroll view itself calls its
// `onPress`, or, when it takes none, the `onPress` of the box around it, as
// on iOS, macOS and headless (#6107): the platform scroll view takes every
// touch that no view inside takes. A drag that scrolls presses nothing, and
// a pressable view inside keeps its press.
import { expect, open, test } from "nsh/test";

test("a tap on a scroll view presses it or the box around it", async () => {
  const app = await open("./ScrollPress.tsx");
  await app.waitFor("id:zoom");
  await app.wait(500);

  // The margin beside a zoomable Scroll's centered content.
  await app.press("id:zoom", { position: { x: 4, y: 80 } });
  await app.waitFor("Zoom: 1 List: 0 Row: 0 Card: 0");

  // A list's rows: on text that takes no presses, the list's.
  await app.press("id:list", { position: { x: 200, y: 120 } });
  await app.waitFor("Zoom: 1 List: 1 Row: 0 Card: 0");
  // A pressable row keeps its press.
  await app.press("id:row");
  await app.waitFor("Zoom: 1 List: 1 Row: 1 Card: 0");
  // A drag that scrolls presses nothing.
  await app.drag("id:list", { y: -150 });
  await app.wait(800);
  expect(app.shows("Zoom: 1 List: 1 Row: 1 Card: 0")).toBe(true);

  // A Scroll with no onPress: the box around it.
  await app.drag("id:cardScroll", { x: 0, y: 0 });
  await app.waitFor("Zoom: 1 List: 1 Row: 1 Card: 1");
});
