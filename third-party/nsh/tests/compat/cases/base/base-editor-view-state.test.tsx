import { expect, open, test } from "nsh/test";

test("an Editor takes the folds and the line at the top with its text", async () => {
  const app = await open("./App.tsx");
  await app.press("id:case-base-editor-view-state");
  await app.press("id:measure");
  await app.waitFor("Top: 50 Folds: 52-60");
  await app.press("id:switch");
  await app.press("id:measure");
  await app.waitFor("Top: 22 Folds: 22-30");
  // Restoring only the folds keeps the current scroll.
  await app.press("id:reader");
  await app.wait(200);
  await app.press("id:switch-bare");
  await app.wait(300);
  await app.press("id:measure");
  await app.waitFor("Top: 30 Folds: 70-80");
  expect(app.texts()).toContain("Reports: 52-60 | none | 22-30 | none | 70-80");
  // A new text and its line at the top, in the app's own batch after an
  // await: the line is at the top.
  await app.press("id:reveal");
  await app.wait(300);
  await app.press("id:measure");
  await app.waitFor("Top: 90 Folds: 70-80");
  // An edit at the end preserves the current view.
  await app.press("id:stale");
  await app.wait(300);
  await app.press("id:measure");
  await app.waitFor("Top: 90 Folds: 70-80");
});
