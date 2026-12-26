// A list aligned to its bottom, at its end or a few points above it, as the
// software keyboard leaves: UIKit clamps the offset to the grown viewport's
// end, then the list's end padding grows. The core scrolled on from the
// offset before the clamp, hundreds of points above the end. A simulator
// with a hardware keyboard attached shows no software keyboard, and these
// tests wait for one.
import { expect, open, test } from "nsh/test";

for (const up of [false, true])
  test(`a chat ${up ? "a few points above" : "at"} its end is at its end once the keyboard left`, async () => {
    const app = await open("./ListEnd.tsx");
    await app.type("id:message", "a");
    await app.waitFor("text:keyboard:up");
    await app.wait(500);
    if (up) {
      await app.press("id:up");
      await app.waitFor("text:from end:10");
    }
    await app.press("id:dismiss");
    await app.waitFor("text:keyboard:down");
    await app.wait(500);
    expect(app.texts()).toContain("from end:0");
  });
