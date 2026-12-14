// One Escape in a dialog's focused field closes the dialog, as native dialogs
// do, instead of only leaving the field. Run with
// `nsh test crates/nsh-platform-web/tests/dialog-escape --target web`.
import { open, test } from "nsh/test";

test("one Escape in a dialog's focused field closes the dialog", async () => {
  const app = await open("./App.tsx");
  await app.press("Open form");
  await app.waitFor("Form: open=true focused=true");
  await app.keyboard.press("escape");
  await app.waitFor("text:/^Form: open=false/");
});
