// A button in a title bar goes on taking presses when the title bar's
// height changes (`nsh test crates/nsh-platform-macos/tests/host --target
// macos`). For the macOS host only, like `App.test.tsx`.
import { open, test } from "nsh/test";

test("a button in a title bar made again still takes presses", async () => {
  const app = await open("./TitleBarContent.tsx");
  await app.waitFor("Height: 44");
  await app.press("label:Header button");
  await app.waitFor("Presses: 1");
  await app.press("label:Grow");
  await app.waitFor("Height: 60");
  await app.press("label:Header button");
  await app.waitFor("Presses: 2");
});
