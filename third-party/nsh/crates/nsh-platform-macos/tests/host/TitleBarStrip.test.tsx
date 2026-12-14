// A press in the strip of a hidden title bar on the macOS host (`nsh test
// crates/nsh-platform-macos/tests/host --target macos`): the window is not
// key, and from macOS 27 AppKit gives such a press to a control there only
// if it is a stop of the keyboard, so the press of one that is not was lost.
import { expect, open, test } from "nsh/test";

for (const name of ["Stop", "Plain", "Below"]) {
  test(`a press on ${name} reaches it`, async () => {
    const app = await open("./TitleBarStrip.tsx", { width: 600, height: 300 });
    await app.waitFor(name);
    await app.press(name);
    expect(app.texts()).toContain(`Pressed: ${name}`);
  });
}
