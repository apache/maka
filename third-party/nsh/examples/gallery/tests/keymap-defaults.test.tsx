// The platform's default keymap at runtime (`fixtures/keymap-defaults.tsx`),
// on macOS, Windows and Linux: headless each runs as the platform it names;
// on a real platform (`nsh test --target macos|windows|linux`) only the
// platform's own case runs, with the platform's key input.
import { expect, open, test } from "nsh/test";

type App = Awaited<ReturnType<typeof open>>;

const platforms = {
  macos: { command: "cmd+shift+p", shown: "shift+cmd+p", other: "ctrl+shift+p", label: "⇧⌘P" },
  windows: { command: "ctrl+shift+p", shown: "ctrl+shift+p", other: "alt+shift+p", label: "Ctrl+Shift+P" },
  linux: { command: "ctrl+shift+p", shown: "ctrl+shift+p", other: "alt+shift+p", label: "Ctrl+Shift+P" },
} as const;

const log = (app: App) => app.texts().find((t) => t.startsWith("log "));

// Presses `keys`, then `mod+k` (`app::Step`): the log shows the step as the
// `count`th action run, so `keys` ran nothing when `count` is one more than
// before.
async function pressesNothing(app: App, keys: string, count: number) {
  await app.keyboard.press(keys);
  await app.keyboard.press("mod+k");
  await app.waitFor(`text:/log step 10 ${count}$/`);
}

for (const [os, keys] of Object.entries(platforms)) {
  // Opens the fixture as `os`; none on a real platform that is another.
  async function onPlatform(body: (app: App) => Promise<void>) {
    const app = await open("./fixtures/keymap-defaults.tsx", { platform: os as "macos", width: 600, height: 400 });
    await app.waitFor("text:/log none/");
    if (!app.shows(`Platform: ${os}`)) return;
    await body(app);
  }

  test(`${os}: the default keymap runs command::Toggle with ${keys.command}`, () =>
    onPlatform(async (app) => {
      expect(app.shows(`label ${keys.label}`)).toBe(true);
      await app.keyboard.press(keys.command);
      await app.waitFor(`text:/log toggle .* 1$/`);
      expect(log(app)).toBe(`log toggle ${keys.shown} 1`);
      // `mod` is the platform's command key.
      await app.keyboard.press("mod+shift+p");
      await app.waitFor(`text:/log toggle .* 2$/`);
      // The other platforms' key runs nothing here.
      await pressesNothing(app, keys.other, 3);
      // An app table's binding with arguments.
      expect(log(app)).toBe("log step 10 3");
    }));

  test(`${os}: an app table rebinds the default, null unbinds it, a binding restores it`, () =>
    onPlatform(async (app) => {
      await app.press("rebind");
      await app.keyboard.press(keys.command);
      await app.waitFor("text:/log other 1$/");
      await app.press("unbind");
      await pressesNothing(app, keys.command, 2);
      await app.press("restore");
      await app.keyboard.press(keys.command);
      await app.waitFor(`text:/log toggle .* 3$/`);
    }));
}
