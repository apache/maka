import { expect, open, test } from "nsh/test";

const SIZED = { platform: "linux", width: 1440, height: 1200 } as const;

test("the window takes the size open gives over its defaultSize", async () => {
  const app = await open("./App.tsx", SIZED);
  expect(app.layout("id:root")?.width).toBe(1440);
  expect(app.layout("id:root")?.height).toBe(1200);
  expect(app.window("main").state()?.contentBounds.size).toEqual({ width: 1440, height: 1200 });
  // The dialog's foot, at the window's bottom, is on screen.
  const foot = app.layout("id:foot");
  expect(foot).not.toBeNull();
  expect(foot!.y).toBeGreaterThan(820);
});

test("without a size the window keeps its defaultSize", async () => {
  const app = await open("./App.tsx", { platform: "linux" });
  expect(app.layout("id:root")?.width).toBe(1280);
  expect(app.layout("id:root")?.height).toBe(820);
});

test("setViewport after open resizes the window it opened at", async () => {
  const app = await open("./App.tsx", SIZED);
  await app.setViewport(1440, 700);
  expect(app.layout("id:root")?.height).toBe(700);
  expect(app.layout("id:foot")!.y).toBeLessThan(700);
});
