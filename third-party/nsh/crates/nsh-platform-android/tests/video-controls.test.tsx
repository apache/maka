// Run with --target android: the controls are part of the video, so they scroll with it. MediaController's stayed where
// they were first shown, over what the list scrolled there.
import { open, test } from "nsh/test";

test("a video's controls scroll with it", async () => {
  const app = await open("./VideoControls.tsx");
  await app.waitFor("waiting");
  await app.wait(1000);
  // A drag that goes nowhere is a tap on the native view under it: this one shows the controls.
  await app.drag("id:picture", { y: 0 });
  await app.drag("id:list", { y: -120 });
  await app.drag("id:play", { y: 0 });
  await app.waitFor("played", { timeout: 5_000 });
});
