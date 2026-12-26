// Run with --target android: Android's scroll views take keys only while the
// focus is inside them, so a page with nothing to focus did not scroll with
// a hardware keyboard, as it does on the desktops and the web.
import { expect, open, test } from "nsh/test";

/** The number after `name:` on the page. */
const read = (app, name) => Number(app.texts().find(t => t.startsWith(`${name}:`)).slice(name.length + 1));

/** Presses `keys`, each once the scroll of the one before has ended. */
async function press(app, ...keys) {
  for (const key of keys) {
    await app.keyboard.press(key);
    let before;
    do {
      before = app.texts().join();
      await app.wait(400);
    } while (app.texts().join() !== before);
  }
}

test("keys scroll a page that has nothing to focus", async () => {
  const app = await open("./ScrollKeys.tsx");
  await press(app, "pagedown");
  const page = read(app, "y");
  expect(page > 100).toBe(true);
  await press(app, "pageup");
  expect(read(app, "y")).toBe(0);
  await press(app, "space");
  expect(read(app, "y")).toBe(page);
  await press(app, "shift+space");
  expect(read(app, "y")).toBe(0);
  await press(app, "end");
  expect(read(app, "y") > page).toBe(true);
  await press(app, "home");
  expect(read(app, "y")).toBe(0);
});

test("a focused control keeps Space, a focused field all its keys", async () => {
  const app = await open("./ScrollKeys.tsx");
  await app.keyboard.press("f1");
  await app.waitFor("text:button");
  // An arrow goes into the app: the button is its first stop.
  await press(app, "down");
  await press(app, "space");
  expect(read(app, "pressed")).toBe(1);
  expect(read(app, "y")).toBe(0);
  await press(app, "pagedown");
  const page = read(app, "y");
  expect(page > 100).toBe(true);
  await app.type("id:field", "");
  await press(app, "pagedown", "home");
  expect(read(app, "y")).toBe(page);
});

test("Left and Right follow a right-to-left list", async () => {
  const app = await open("./ScrollKeys.tsx");
  await app.keyboard.press("f2");
  await app.wait(500);
  await press(app, "left", "left");
  expect(read(app, "x")).toBe(80);
  await press(app, "right");
  expect(read(app, "x")).toBe(40);
});

test("keys scroll what an open dialog shows, not the page behind it", async () => {
  const app = await open("./ScrollKeys.tsx");
  await app.keyboard.press("f3");
  await app.wait(800);
  await press(app, "pagedown");
  expect(read(app, "dialog") > 100).toBe(true);
  expect(read(app, "y")).toBe(0);
});
