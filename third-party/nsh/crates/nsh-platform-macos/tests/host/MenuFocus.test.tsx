import { expect, open, test } from "nsh/test";

test("a menu opened with Up gives focus back to its trigger", async () => {
  for (const close of ["escape", "enter"]) {
    const app = await open("./MenuFocus.tsx", { width: 500, height: 400 });
    await app.keyboard.press("tab");
    await app.keyboard.press("up");
    expect(app.texts()).toContain("Last");
    await app.keyboard.press(close);
    expect(app.texts()).not.toContain("Last");
    await app.keyboard.press("down");
    expect(app.texts()).toContain("First");
  }
});
