// With no software keyboard on screen (a hardware keyboard, Mac Catalyst), a
// tap in a scroll view outside the field that edits ends its editing, as a
// click does on the desktops, and still reaches what is under it.
// `keyboardShouldPersistTaps` keeps the focus as it keeps the software
// keyboard. With the software keyboard up a "never" tap only hides it. Run it
// on a simulator with "Connect Hardware Keyboard" on, and with it off.
import { expect, open, test, type App } from "nsh/test";

/** The page with its first field focused, and whether the software keyboard came up. */
async function editing(): Promise<{ app: App; up: boolean }> {
  const app = await open("./PressOutside.tsx");
  // Nothing typed: an input method's candidates would cover the views below.
  await tap(app, "id:name");
  await app.waitFor("text:focus:name");
  await app.wait(800);
  return { app, up: app.shows("text:keyboard:up") };
}

/** A finger that lands on `target` and lifts without moving. */
const tap = (app: App, target: string) => app.drag(target, { x: 0, y: 0 });

test("a tap on blank space ends the editing", async () => {
  const { app } = await editing();
  await tap(app, "id:never-blank");
  await app.waitFor("text:focus:none");
});

test("a tap on a button ends the editing and presses it", async () => {
  const { app, up } = await editing();
  await tap(app, "id:never-button");
  await app.waitFor("text:focus:none");
  await app.wait(300);
  expect(app.shows(up ? "text:presses:0" : "text:presses:1")).toBe(true);
});

test("a tap on a responder ends the editing and is released there", async () => {
  const { app, up } = await editing();
  await tap(app, "id:responder");
  await app.waitFor("text:focus:none");
  await app.wait(300);
  expect(app.shows(up ? "text:released:0" : "text:released:1")).toBe(true);
});

test("a tap on another field moves the focus there", async () => {
  const { app } = await editing();
  await tap(app, "id:other");
  await app.waitFor("text:focus:other");
  await app.wait(300);
  expect(app.shows("text:focus:other")).toBe(true);
});

test("a tap on a focusable view gives it the focus", async () => {
  const { app, up } = await editing();
  await tap(app, "id:stop");
  await app.waitFor(up ? "text:focus:none" : "text:focus:stop");
  await app.wait(300);
  expect(app.shows(up ? "text:focus:none" : "text:focus:stop")).toBe(true);
});

test("a drag keeps the editing", async () => {
  const { app } = await editing();
  await app.drag("id:never-blank", { x: 0, y: -60 });
  await app.wait(500);
  expect(app.shows("text:focus:name")).toBe(true);
});

test("a touch held on a button keeps the editing", async () => {
  const { app } = await editing();
  await app.longPress("id:never-button");
  await app.wait(500);
  expect(app.shows("text:focus:name")).toBe(true);
});

test("handled taps keep the editing, others end it", async () => {
  const { app } = await editing();
  await tap(app, "id:handled-button");
  await app.waitFor("text:presses:1");
  await app.wait(300);
  expect(app.shows("text:focus:name")).toBe(true);
  await tap(app, "id:handled-blank");
  await app.waitFor("text:focus:none");
});

test("always keeps the editing through every tap", async () => {
  const { app } = await editing();
  await tap(app, "id:always-button");
  await app.waitFor("text:presses:1");
  await tap(app, "id:always-blank");
  await app.wait(500);
  expect(app.shows("text:focus:name")).toBe(true);
});
