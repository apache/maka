// `RichEditor`'s `details` blocks: the caret in a summary, drawn beside the
// marker, and where it goes when the block holding it closes.
import { type App, expect, open, test } from "nsh/test";

const openEditor = () => open("./fixtures/rich-editor-details.tsx");

const selection = (app: App) => app.texts().find((t) => t.startsWith("sel "));

/** The caret's middle, where it stands between two characters. */
function caretX(app: App): number {
  const caret = app.layout("id:rich-editor-caret");
  expect(caret).not.toBeNull();
  return caret!.x + caret!.width / 2;
}

/** The caret at the end of `line`'s text, and the selection there. */
async function endOf(app: App, line: string) {
  await app.press(`text:${line}`);
  await app.keyboard.press("end");
  await app.wait(100);
  return { x: caretX(app), selection: selection(app) };
}

test("the caret in a summary is drawn on its text, after the marker", async () => {
  const app = await openEditor();
  await app.waitFor("text:Last summary");
  await app.press("text:Last summary");
  await app.keyboard.press("home");
  await app.wait(100);
  expect(Math.abs(caretX(app) - app.layout("text:Last summary")!.x)).toBeLessThanOrEqual(1);
});

test("closing the block around the caret draws it at the end of the summary", async () => {
  const app = await openEditor();
  await app.waitFor("text:Last body text");
  const summaryEnd = await endOf(app, "Last summary");
  await endOf(app, "Last body text");
  await app.press("role:button[Last summary]");
  await app.waitFor("text:Last body text", { state: "gone" });
  await app.wait(100);
  expect(selection(app)).toBe(summaryEnd.selection);
  expect(caretX(app)).toBe(summaryEnd.x);
});

test("closing an outer block from its content draws the caret at the end of its summary", async () => {
  const app = await openEditor();
  await app.waitFor("text:Outer body text");
  const summaryEnd = await endOf(app, "Outer summary");
  await endOf(app, "Outer body text");
  await app.press("role:button[Outer summary]");
  await app.waitFor("text:Outer body text", { state: "gone" });
  await app.wait(100);
  expect(selection(app)).toBe(summaryEnd.selection);
  expect(caretX(app)).toBe(summaryEnd.x);
});
