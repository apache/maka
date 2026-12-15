// A shortcut (a key held with Command, Control or Alt) is no keyboard
// input for `focus-visible:`, as a browser's `:focus-visible` (#5639):
// after a pointer selection moved the focus to a button, Cmd+C keeps the
// modality `pointer` and the button ringless, whether or not the app binds
// shortcuts, and a bound shortcut moving the focus there shows no ring
// either. Tab, an arrow, a letter or Shift with a key still show it.
import { beforeEach, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

let app: App;
beforeEach(async () => {
  app = await open("./fixtures/focus-visible-shortcut.tsx", { platform: "macos", width: 600, height: 400 });
  await app.waitFor("Quote");
});

// Selects the words with the mouse: the fixture focuses Quote then. A
// headless run selects no text by dragging: a press focuses Quote there.
async function selectWithPointer() {
  await app.drag("text:Drag across these words to select them", { x: -120, y: 0 });
  await app.wait(300);
  if (!app.shows("quote focused")) await app.press("Focus the quote");
  await app.waitFor("quote focused");
  await app.waitFor("Modality [pointer]");
  expect(app.shows("quote ring")).toBe(false);
}

async function copyKeepsPointer() {
  await app.keyboard.press("mod+c");
  await app.wait(200);
  expect(app.shows("Modality [pointer]")).toBe(true);
  expect(app.shows("quote focused")).toBe(true);
  expect(app.shows("quote ring")).toBe(false);
}

test("Cmd+C after a pointer selection shows no ring", async () => {
  await selectWithPointer();
  await copyKeepsPointer();
  // Tab still moves the focus the keyboard's way: its ring shows.
  await app.keyboard.press("tab");
  await app.waitFor("other ring");
  expect(app.shows("Modality [keyboard]")).toBe(true);
});

test("Cmd+C shows no ring when the app binds shortcuts", async () => {
  await app.press("Bind shortcuts");
  await app.waitFor("Shortcuts bound");
  // A bound shortcut moving the focus after a press: no ring.
  await app.keyboard.press("mod+k");
  await app.waitFor("quote focused");
  await app.wait(200);
  expect(app.shows("quote ring")).toBe(false);
  expect(app.shows("Modality [pointer]")).toBe(true);
  await selectWithPointer();
  await copyKeepsPointer();
});

for (const key of ["right", "a", "shift+right"]) {
  test(`${key} after a pointer selection shows the ring`, async () => {
    await selectWithPointer();
    await app.keyboard.press(key);
    await app.waitFor("quote ring");
    expect(app.shows("Modality [keyboard]")).toBe(true);
  });
}
