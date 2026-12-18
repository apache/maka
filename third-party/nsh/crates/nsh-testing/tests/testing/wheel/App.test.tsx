import { expect, open, test } from "nsh/test";

// A desktop, for a mouse wheel.
const OPTIONS = { platform: "macos", width: 400, height: 300 } as const;

test("a wheel reaches the view's onWheel", async () => {
  const app = await open("./App.tsx", OPTIONS);
  await app.wheel("id:pad", { y: 40 });
  await app.waitFor("turned 40");
  await app.waitFor("zoom 100");
});

test("a wheel with Ctrl held carries the key", async () => {
  const app = await open("./App.tsx", OPTIONS);
  await app.keyboard.down("ctrl");
  await app.wheel("id:pad", { y: -120 });
  await app.keyboard.up("ctrl");
  await app.waitFor("zoom 110");
  await app.waitFor("turned 0");
});
