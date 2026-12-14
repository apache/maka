import { open, test } from "nsh/test";

test("viewport sheet detents use the presented viewport height", async () => {
  const app = await open("./App.tsx", { width: 800, height: 1000, reducedMotion: true });
  await app.press("Embed");
  await app.wait(150);
  await app.press("Open");
  await app.press("Sample");
  await app.waitFor("Geometry 200 1000 496", { timeout: 1000 });
  await app.press("Large");
  await app.press("Sample");
  await app.waitFor("Geometry 200 1000 1000", { timeout: 1000 });
  await app.setViewport(800, 900);
  await app.press("Sample");
  await app.waitFor("Geometry 200 900 900", { timeout: 1000 });
});
