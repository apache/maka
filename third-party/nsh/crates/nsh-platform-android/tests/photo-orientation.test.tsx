// Run with --target android: a photo is shown and measured upright, whichever way the camera stored it.
import { open, test } from "nsh/test";

test("a photo's size follows its EXIF orientation", async () => {
  const app = await open("./PhotoOrientation.tsx");
  await app.waitFor("getSize 300x400, onLoad 300x400");
});
