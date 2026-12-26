// Run with --target android: Tab stops at the links in a text, which have no view of their own, as in a browser and
// a terminal.
import { type App, expect, open, test } from "nsh/test";

const log = (app: App, name: "pressed" | "focused") => app.texts().find((t) => t.startsWith(`${name}:`));

async function tab(app: App, times: number, key = "tab") {
  for (let i = 0; i < times; i++) {
    await app.keyboard.press(key);
    await app.wait(100);
  }
}

test("Tab reaches the links of a text in order, and Return and Space press them", async () => {
  const app = await open("./LinkTab.tsx");
  for (let stop = 0; stop < 6; stop++) {
    await tab(app, 1);
    await app.keyboard.press(stop === 2 ? "space" : "enter");
    await app.wait(100);
  }
  // One inside another after it; none that is not focusable or cut away.
  expect(log(app, "pressed")).toBe("pressed: before outer inner notes help after");
  expect(log(app, "focused")).toBe(
    "focused: +before -before +outer -outer +inner -inner +notes -notes +after",
  );
});

test("Shift+Tab goes back through them", async () => {
  const app = await open("./LinkTab.tsx");
  await tab(app, 6);
  for (let stop = 0; stop < 4; stop++) {
    await tab(app, 1, "shift+tab");
    await app.keyboard.press("enter");
    await app.wait(100);
  }
  expect(log(app, "pressed")).toBe("pressed: help notes inner outer");
});

test("a link that goes while it has the focus gives it up", async () => {
  const app = await open("./LinkTab.tsx");
  await tab(app, 4);
  expect(log(app, "focused")).toMatch(/\+notes$/);
  await tab(app, 3, "enter");
  await app.wait(200);
  expect(log(app, "pressed")).toBe("pressed: notes notes");
  await tab(app, 1);
  await app.keyboard.press("enter");
  await app.waitFor("text:/pressed: notes notes before/");
});

test("a press elsewhere takes the focus off a link", async () => {
  const app = await open("./LinkTab.tsx");
  await tab(app, 2);
  await app.press("id:after");
  await app.waitFor("text:/pressed: after/");
  expect(log(app, "focused")).toMatch(/\+outer -outer/);
});

test("a link out of sight scrolls into view", async () => {
  const app = await open("./LinkTab.tsx");
  await tab(app, 12);
  expect(log(app, "focused")).toMatch(/\+far$/);
  await app.waitFor("text:far:scrolled");
});

test("Tab goes past an input in a text with links or in a pressable view, both ways", async () => {
  const app = await open("./LinkTab.tsx");
  await tab(app, 12);
  expect(log(app, "focused")).toMatch(/\+after -after \+one -one \+two -two \+input -input \+row -row \+field -field \+far$/);
  await tab(app, 6, "shift+tab");
  expect(log(app, "focused")).toMatch(/\+far -far \+field -field \+row -row \+input -input \+two -two \+one -one \+after$/);
});
