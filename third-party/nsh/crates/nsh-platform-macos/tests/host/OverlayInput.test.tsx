// A native field in an anchored overlay on the macOS host (`nsh test
// crates/nsh-platform-macos/tests/host --target macos`). The overlay is a
// panel of its own, and a press on a field there is its root view's, as one
// in the window is: a click on a combobox's input opens its list and the next
// closes it, wherever in the input it lands.
import { expect, open, test } from "nsh/test";

for (const spot of ["start", "end"] as const) {
  test(`a click on a combobox in an overlay opens and closes its list (${spot})`, async () => {
    const app = await open("./OverlayInput.tsx", { width: 400, height: 320 });
    await app.waitFor("id:combo");
    const box = app.layout("id:combo");
    const at = { x: spot === "start" ? 12 : (box?.width ?? 0) - 12, y: (box?.height ?? 0) / 2 };
    await app.press("id:combo", { position: at });
    await app.waitFor("List: open");
    expect(app.shows("text:Apple")).toBe(true);
    await app.press("id:combo", { position: at });
    await app.waitFor("List: closed");
  });
}
