// Run with --target android: a `disabled` view takes its whole subtree out
// of Tab (#4612), as the headless runner, the core's Tab walk, the GTK host
// and a browser's disabled `fieldset` do: a control and an input inside it
// are passed over both ways, though neither is disabled itself.
import { open, test } from "nsh/test";

test("tab passes over the stops inside a disabled view", async () => {
  const app = await open("./DisabledRegion.tsx");
  await app.keyboard.press("tab");
  await app.waitFor("text:focus:before");
  await app.wait(200);
  await app.keyboard.press("tab");
  await app.waitFor("text:focus:after");
});

test("shift+tab passes over the stops inside a disabled view", async () => {
  const app = await open("./DisabledRegion.tsx");
  await app.keyboard.press("shift+tab");
  await app.waitFor("text:focus:after");
  await app.wait(200);
  await app.keyboard.press("shift+tab");
  await app.waitFor("text:focus:before");
});
