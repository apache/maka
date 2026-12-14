import { expect, open, test } from "nsh/test";

for (const axis of ["horizontal", "vertical"] as const) {
  test(`the ${axis} divider follows the platform Tab order`, async () => {
    const app = await open("./App.tsx", { platform: "windows", width: 360, height: 330 });
    if (axis === "vertical") await app.press("id:vertical");
    const size = () => app.layout("id:first-panel")![axis === "horizontal" ? "width" : "height"];
    const increase = axis === "horizontal" ? "right" : "down";
    const decrease = axis === "horizontal" ? "left" : "up";
    const other = axis === "horizontal" ? "down" : "right";
    expect(size()).toBe(100);
    await app.keyboard.press("tab");
    expect(app.texts()).toContain("Last focused control: before, reports 0");
    await app.keyboard.press("tab");
    if (app.shows("id:host-macos")) {
      expect(app.texts()).toContain("Last focused control: after, reports 0");
      await app.keyboard.press(increase);
      expect(size()).toBe(100);
      await app.keyboard.press("shift+tab");
      expect(app.texts()).toContain("Last focused control: before, reports 0");
      return;
    }
    await app.keyboard.press(increase);
    expect(size()).toBe(110);
    await app.keyboard.press(other);
    expect(size()).toBe(110);
    expect(app.texts()).toContain("Last focused control: before, reports 1");
    await app.keyboard.press(increase);
    expect(size()).toBe(115);
    await app.keyboard.press(increase);
    expect(app.texts()).toContain("Last focused control: before, reports 2");
    await app.keyboard.press(decrease);
    expect(size()).toBe(105);
    await app.keyboard.press("tab");
    expect(app.texts()).toContain("Last focused control: after, reports 3");
    await app.keyboard.press(increase);
    expect(size()).toBe(105);
    await app.keyboard.press("shift+tab");
    await app.keyboard.press(decrease);
    expect(size()).toBe(95);
  });
}

test("Tab skips a locked group's divider", async () => {
  const app = await open("./App.tsx", { platform: "windows", width: 360, height: 330 });
  await app.press("id:lock");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  expect(app.texts()).toContain("Last focused control: after, reports 0");
  await app.keyboard.press("right");
  expect(app.layout("id:first-panel")!.width).toBe(100);
});
