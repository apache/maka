// The tools whose label is their tooltip (the gallery's `Tip`) show it once
// the pointer rests on them: the Toggle demo's tools, the Rich Editor
// toolbar's toggles and buttons, and the EmojiPicker's group tabs.
import { open, test } from "nsh/test";
import type { App } from "nsh/test";

async function demo(name: string, shown: string): Promise<App> {
  const app = await open("../App.tsx", { platform: "macos", width: 1200, height: 1000, clock: {} });
  await app.press(`role:button[${name}]`);
  await app.waitFor(shown);
  return app;
}

/** Rests the pointer on `selector`, then waits for one more `label` text: its tooltip. */
async function showsTip(app: App, selector: string, label: string) {
  const count = () => app.texts().filter((text) => text === label).length;
  const before = count();
  await app.hover(selector);
  await app.waitUntil(() => count() === before + 1);
}

test("the Toggle demo's tools show their labels", async () => {
  const app = await demo("Toggle", "Text formatting");
  await showsTip(app, "label:Italic", "Italic");
});

test("the Rich Editor toolbar's toggles and buttons show their labels", async () => {
  const app = await demo("RichEditor", "Tab indents an item, Shift-Tab outdents it");
  await showsTip(app, "label:Bold", "Bold");
  // The page's second editor (the node views') has an Undo too: the toolbar's comes first.
  await showsTip(app, "label:Undo >> nth=0", "Undo");
});

test("the EmojiPicker's group tabs show their names", async () => {
  const app = await demo("EmojiPicker", "Message composer");
  await app.press("role:button[Emoji]");
  await app.waitFor("role:listbox[Emoji]");
  await showsTip(app, "role:tab[Flags]", "Flags");
});
