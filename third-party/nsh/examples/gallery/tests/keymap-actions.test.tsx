// Named actions: a key runs an action through the keymap, an app binding
// rebinds the key, and null unbinds it (`fixtures/keymap-actions.tsx`).
import { expect, open, test } from "nsh/test";

const desktop = { platform: "macos", width: 600, height: 400 } as const;
const log = (app: Awaited<ReturnType<typeof open>>) => app.texts().find((t) => t.startsWith("log"));

test("a loaded binding runs its action, with its arguments", async () => {
  const app = await open("./fixtures/keymap-actions.tsx", desktop);
  await app.waitFor("text:/log none/");
  await app.keyboard.press("mod+k");
  await app.waitFor("text:/log search/");
  await app.keyboard.press("f3");
  await app.waitFor("text:/log step 10/");
});

test("an app binding rebinds a key and null unbinds it", async () => {
  const app = await open("./fixtures/keymap-actions.tsx", desktop);
  await app.waitFor("text:/log none/");
  await app.press("rebind");
  await app.keyboard.press("mod+k");
  await app.waitFor("text:/log other/");
  await app.press("unbind");
  await app.keyboard.press("f3");
  expect(log(app)).toBe("log other");
});
