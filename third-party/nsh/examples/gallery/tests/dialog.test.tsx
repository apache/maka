// The Dialog demo: a deletion confirmed in a card over a scrim, whose
// buttons answer it and whose Escape cancels it; a rename whose Save waits
// for a new name and whose Return saves it.
import { beforeEach, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

let app: App;
beforeEach(async () => {
  app = await open("../App.tsx", { platform: "linux", width: 1200, height: 800, storage: { lastDemo: "Dialog" } });
  await app.waitFor("role:button[Delete note…]");
});

test("the confirmation deletes the note, Escape keeps it", async () => {
  await app.press("role:button[Delete note…]");
  await app.waitFor("role:alertdialog");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("role:alertdialog"));
  await app.waitFor("confirm closed (cancel)");
  await app.press("role:button[Delete note…]");
  await app.waitFor("role:alertdialog");
  await app.press("role:button[Delete]");
  await app.waitFor("Launch notes was deleted");
});

test("the rename saves a new name only", async () => {
  await app.press("role:button[Rename…]");
  await app.waitFor("role:dialog[Rename the board]");
  await expect(() => app.press("role:button[Save]")).rejects.toThrow("is disabled");
  await app.type("label:Board name", " 2027");
  await app.keyboard.press("enter");
  await app.waitFor("renamed to “Q4 roadmap 2027”");
});
