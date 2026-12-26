// Run by run.py, which serves the images.
import { open, test } from "nsh/test";

test("images that went away do not hold back the one that shows", async () => {
  const app = await open("./App.tsx");
  await app.press("step 0");
  // The six downloads, as many as run at once, are waiting for the server.
  await app.wait(1000);
  await app.press("step 1");
  await app.waitFor("step 2, loaded", { timeout: 3000 });
});
