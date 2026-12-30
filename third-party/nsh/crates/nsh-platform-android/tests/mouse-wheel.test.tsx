// Run with --target android: a real mouse wheel's `ACTION_SCROLL` through the window.
import { expect, open, test } from "nsh/test";

test("a wheel over a listener, or a view in it, goes to it and scrolls nothing", async () => {
  const app = await open("./MouseWheel.tsx");
  await app.wheel("id:canvas", { y: 64 });
  await app.waitFor("heard canvas 0 1 lines 100,50");
  await app.wheel("id:inside", { y: -64 });
  await app.waitFor("heard canvas 0 -1 lines 20,20");
  await app.waitFor("turns 2");
  await app.waitFor("page 0");
});

test("where nothing listens the page scrolls by the wheel", async () => {
  const app = await open("./MouseWheel.tsx");
  await app.wheel("id:plain", { y: 50 });
  await app.waitFor("page 50");
  await app.waitFor("turns 0");
});

test("a listener with a pan along one axis leaves the wheels across it to the page", async () => {
  const app = await open("./MouseWheel.tsx");
  await app.wheel("id:timeline", { x: 64 });
  await app.waitFor("text:/^heard timeline 1 0 lines/");
  await app.waitFor("page 0");
  // Past the latch of the wheel before.
  await app.wait(300);
  await app.wheel("id:timeline", { y: 50 });
  await app.waitFor("page 50");
});

test("a listener around a scroll view only observes the wheel it scrolls by", async () => {
  const app = await open("./MouseWheel.tsx");
  await app.wheel("id:strip", { x: 40 });
  await app.waitFor("text:/^heard around 1 0 lines/");
  await app.waitFor("across 40");
  expect(app.texts()).toContain("turns 1");
});
