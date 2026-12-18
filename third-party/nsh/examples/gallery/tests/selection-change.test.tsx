// A selectable view's and a selectable TextView's `onSelectionChange`: a
// drag selects and reports the text (on the web with the box around it),
// select all reports every text, and clearing the selection reports nothing
// selected. A headless run selects nothing (it draws no text): the real
// platforms run it (`nsh test --target web`, `--target linux`).
import { expect, open, test } from "nsh/test";

const desktop = { width: 600, height: 500 } as const;

test("a selectable view reports its selected text", async () => {
  const app = await open("./fixtures/selection-change.tsx", desktop);
  const web = app.shows("Platform: web");
  if (!web && !app.shows("Platform: linux")) return;
  expect(app.shows("text:Area []")).toBe(true);
  // From the first text (its box is wider than its line: from the line's
  // end) into the second.
  await app.drag("text:Alpha beta gamma", { x: 0, y: 40 });
  await app.waitUntil(() => app.texts().some((t) => t.startsWith("Area [") && t.includes("Delta") && t !== "Area [Alpha beta gamma\n\nDelta epsilon]"));
  if (web) {
    // The box around it, in the view (320 wide, two texts of 18 points 8
    // apart) down to the second line, and in the root view, where the view
    // is 24 in from the left and below the lines above it.
    const box = app.texts().find((t) => t.startsWith("Box ["))!;
    const [x, y, width, height, pageX, pageY] = box.slice(5, -1).split(" ").map(Number);
    expect(width > 0 && height > 0).toBe(true);
    expect(x >= 0 && x + width <= 320 && y >= 0 && y + height > 30).toBe(true);
    expect(pageX).toBe(x + 24);
    expect(pageY - y > 24).toBe(true);
    // The test agent's Ctrl+A selects in focused fields only elsewhere.
    await app.keyboard.press("ctrl+a");
    await app.waitFor("text:Area [Alpha beta gamma\n\nDelta epsilon]");
    await app.keyboard.press("escape");
  } else {
    // A click puts the caret: nothing selected.
    await app.drag("text:Delta epsilon", { x: 1, y: 0 });
  }
  await app.waitFor("text:Area []");
  expect(app.shows("text:Doc []")).toBe(true);
});

test("a selectable TextView reports its selected text", async () => {
  const app = await open("./fixtures/selection-change.tsx", desktop);
  const web = app.shows("Platform: web");
  if (!web && !app.shows("Platform: linux")) return;
  // Back from the line's end: its last characters.
  await app.drag("text:Quote this part", { x: -150, y: 0 });
  await app.waitUntil(() => app.texts().some((t) => /^Doc \[.*part\]$/.test(t) && t !== "Doc [Quote this part]"));
  // The ref reads the part as Markdown and HTML, the marks it is in kept.
  await app.waitUntil(() => app.texts().some((t) => /^Markdown \[.*part\]$/.test(t)));
  const md = app.texts().find((t) => t.startsWith("Markdown ["))!;
  const html = app.texts().find((t) => t.startsWith("Html ["))!;
  expect(md.endsWith("part]") && (!md.includes("this") || md.includes("**"))).toBe(true);
  expect(html.startsWith("Html [<p>") && html.endsWith("part</p>]")).toBe(true);
  expect(!html.includes("this") || html.includes("<strong>")).toBe(true);
  // The web places it, for what opens at it (a bar of actions).
  if (web) expect(app.shows("text:Doc box [placed]")).toBe(true);
  if (web) {
    await app.keyboard.press("ctrl+a");
    await app.waitFor("text:Doc [Quote this part]");
    // All of it: the source as written, and the document as HTML.
    await app.waitFor("text:Markdown [Quote **this** part]");
    await app.waitFor("text:Html [<p>Quote <strong>this</strong> part</p>]");
    await app.keyboard.press("escape");
  } else {
    await app.drag("text:Quote this part", { x: 1, y: 0 });
  }
  await app.waitFor("text:Doc []");
  await app.waitFor("text:Markdown []");
  expect(app.shows("text:Area []")).toBe(true);
});

// A right click on a selection opens the platform's edit menu (Copy,
// Select All) and keeps the selection: the menu acts on it. Linux only (the
// web keeps the browser's own menu).
test("a right click on a selection keeps it", async () => {
  const app = await open("./fixtures/selection-change.tsx", desktop);
  if (!app.shows("Platform: linux")) return;
  await app.drag("text:Alpha beta gamma", { x: 0, y: 40 });
  await app.waitUntil(() => app.texts().some((t) => t.startsWith("Area [") && t.includes("Delta")));
  const selected = app.texts().find((t) => t.startsWith("Area ["))!;
  await app.rightClick("text:Delta epsilon");
  expect(app.shows(`text:${selected}`)).toBe(true);
});
