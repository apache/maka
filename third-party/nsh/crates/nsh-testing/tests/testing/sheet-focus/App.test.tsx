import { expect, open, test } from "nsh/test";

for (const platform of ["macos", "windows", "linux", "web"] as const) {
  test(`a sheet opened by a press focuses its first control on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open");
    await app.waitFor("first");
    await app.waitFor("log first");
    expect(app.shows("log first")).toBe(true);
  });

  test(`a sheet opened from the keyboard focuses its first control on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.keyboard.press("tab");
    await app.waitFor("log open");
    await app.keyboard.press("enter");
    await app.waitFor("log open first");
    expect(app.shows("log open first")).toBe(true);
  });

  test(`a dialog opened by a press focuses its first control on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:openDialog");
    await app.waitFor("log dialog");
    expect(app.shows("log dialog")).toBe(true);
  });
}
