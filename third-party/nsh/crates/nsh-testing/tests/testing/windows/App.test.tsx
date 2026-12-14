import { expect, open, test } from "nsh/test";

const DESKTOP = { platform: "macos", width: 800, height: 600 } as const;

test("the main window is focused, on one display", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.waitFor("Focused: main");
  const main = app.window("main");
  expect(main.id).toBe("main");
  expect(main.state()).toMatchObject({
    mode: "normal",
    minimized: false,
    visible: true,
    focused: true,
    contentBounds: { origin: { x: 0, y: 0 }, size: { width: 800, height: 600 } },
  });
  expect(app.window("notes").state()).toBe(null);
});

test("a window opens shown and focused, and a press goes to the window its view is in", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.press("Open notes");
  await app.waitFor("Focused: notes");
  expect(app.window("notes").state()).toMatchObject({
    visible: true,
    focused: true,
    bounds: { origin: { x: 40, y: 60 }, size: { width: 300, height: 200 } },
  });
  expect(app.window("main").state()?.focused).toBe(false);
  // Its button sits where the main window's does, in a window of its own.
  await app.press("In notes");
  await app.waitFor("Presses: notes in notes");
  await app.press("Main button");
  await app.waitFor("Presses: main");
  // The press activated the main window.
  await app.waitFor("Focused: main");
  expect(app.window("notes").state()?.focused).toBe(false);
});

test("opening an open window focuses it instead of a second one", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.press("Open notes");
  await app.waitFor("Focused: notes");
  await app.press("Main button");
  await app.waitFor("Focused: main");
  await app.press("Open notes again");
  await app.waitFor("Focused: notes");
  expect(app.windowIds()).toEqual(["main", "notes"]);
});

test("a shortcut fires in its window, an app shortcut in every window", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.waitFor("Focused: main");
  await app.keyboard.press("mod+shift+k");
  await app.waitFor("Log: key in main");
  await app.keyboard.press("mod+shift+a");
  await app.waitFor("Log: app key");

  // Notes has its own Mod+Shift+K; the app's key still reaches it.
  await app.press("Open notes");
  await app.waitFor("Focused: notes");
  await app.keyboard.press("mod+shift+k");
  await app.waitFor("Log: key in notes");
  await app.keyboard.press("mod+shift+a");
  await app.waitFor("Log: app key");
});

test("a popup closes when the focus leaves it", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.press("Open popup");
  await app.waitFor("Focused: popup");
  await app.press("Main button");
  await app.waitFor("Log: popup blur");
  // Hidden at once, closed once the app removes it.
  await app.waitFor("In popup", { state: "gone" });
  await app.waitUntil(() => app.window("popup").state() === null);
});

test("Escape closes the focused dialog", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.press("Open dialog");
  await app.waitFor("Focused: dialog");
  await app.keyboard.press("escape");
  await app.waitFor("Log: dialog escape");
  await app.waitFor("Focused: main");
});

test("the close button closes a window, unless it keeps itself open", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.press("Open notes");
  await app.waitFor("In notes");
  await app.window("notes").pressClose();
  await app.waitFor("Log: notes closePress");
  await app.waitFor("In notes", { state: "gone" });

  await app.press("Open guard");
  await app.waitFor("In guard");
  await app.window("guard").pressClose();
  await app.waitFor("Log: guard closePress closeButton");
  expect(app.window("guard").state()?.visible).toBe(true);
  expect(app.shows("In guard")).toBe(true);
  await app.press("Close guard");
  await app.waitFor("Log: guard close");
  await expect(() => app.window("guard").pressClose()).rejects.toThrow('no window "guard" is open');
});

test("a window's picture needs a real platform, as the main window's does", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await expect(() => app.window("notes").screenshot()).rejects.toThrow('no window "notes" is open');
  await app.press("Open notes");
  await app.waitFor("In notes");
  await expect(() => app.window("notes").screenshot()).rejects.toThrow("needs a real platform");
  await expect(() => app.window("main").screenshot()).rejects.toThrow("needs a real platform");
});

test("a window stays the same window while `open` runs again and stays true", async () => {
  const app = await open("./Reopen.tsx", DESKTOP);
  await app.waitFor("In kept");
  for (let i = 0; i < 5; i++) await app.press("id:bump");
  expect(app.texts()).toContain("refs: plain=1 memo=1 other=1 kept=1");
  expect(app.texts()).toContain("mounts: plain=1 memo=1 other=1 kept=1");
  expect(app.windowIds()).toEqual(["main", "plain", "memo", "other", "kept"]);
});

test("a window the user closed stays closed while `open` stays true", async () => {
  const app = await open("./Reopen.tsx", DESKTOP);
  await app.waitFor("In kept");
  await app.window("plain").pressClose();
  await app.waitFor("In plain", { state: "gone" });
  for (let i = 0; i < 2; i++) await app.press("id:bump");
  expect(app.window("plain").state()).toBe(null);
  expect(app.texts()).toContain("refs: plain=1 memo=1 other=1 kept=1");

  // The app follows the close, and its next `open` opens a new window.
  await app.window("kept").pressClose();
  await app.waitFor("In kept", { state: "gone" });
  await app.press("id:bump");
  expect(app.window("kept").state()).toBe(null);
  await app.press("id:reopen");
  await app.waitFor("In kept");
  expect(app.texts()).toContain("refs: plain=1 memo=1 other=1 kept=2");
  expect(app.texts()).toContain("mounts: plain=1 memo=1 other=1 kept=2");
});

test("off the desktops a window's content stays while `open` runs again and stays true", async () => {
  const app = await open("./Reopen.tsx", { platform: "ios" });
  await app.waitFor("In kept");
  for (let i = 0; i < 5; i++) await app.press("id:bump");
  expect(app.texts()).toContain("mounts: plain=1 memo=1 other=1 kept=1");
});

test("off the desktops an app has no windows of its own", async () => {
  const app = await open("./App.tsx", { platform: "ios" });
  expect(() => app.window("main").state()).toThrow("no windows of its own");
});

test("the app records that it quit", async () => {
  const app = await open("./App.tsx", DESKTOP);
  await app.waitFor("Focused: main");
  expect(app.quit()).toBe(false);
  await app.press("Quit");
  expect(app.quit()).toBe(true);
});
