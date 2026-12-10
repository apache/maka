// A DockArea panel's render moved to another group by a layout change
// (split, unsplit) keeps its Rust components working: their presses and
// edits still arrive, and the editor keeps its text and undo history
// (#4655).
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

/** The editor's text, as its `onChange` reported it. */
const edited = (app: App) => app.texts().find((t) => t.startsWith("Text: "))?.slice(6) ?? "";

test("Rust components in a panel's render keep their events as the layout splits and joins", async () => {
  const app = await open("./fixtures/dock-reparent.tsx", { platform: "macos", width: 1000, height: 700 });
  await app.waitFor("text:Button presses: 0");
  await app.press("id:count");
  await app.waitFor("text:Button presses: 1");
  await app.type("id:editor", "!");
  await app.waitUntil(() => edited(app).length === 6);
  for (let round = 1; round <= 3; round++) {
    const isSplit = round % 2 === 1;
    await app.press("id:toggle");
    await app.waitUntil(() => app.shows("Panel b") === isSplit);
    await app.press("id:plain-view");
    await app.waitFor(`text:View presses: ${round}`);
    await app.press("id:count");
    await app.waitFor(`text:Button presses: ${round + 1}`);
    await app.type("id:editor", `${round}`);
    await app.waitUntil(() => edited(app).length === 6 + round && edited(app).includes(`${round}`));
  }
  // The editor is the one made first: its history goes back past the
  // layout changes (one made again would have none to undo).
  await app.keyboard.press("mod+z");
  await app.waitUntil(() => edited(app).length < 9);
  expect(edited(app).length).toBeLessThan(9);
});
