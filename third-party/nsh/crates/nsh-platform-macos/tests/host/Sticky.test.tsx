// A sticky header pinned by a scroll, moved by its layer while the scroll
// moved, takes the press where it shows once the scroll ends.
import { open, test } from "nsh/test";

test("a pinned sticky header takes the press where it shows", async () => {
  const app = await open("./Sticky.tsx", { width: 360, height: 320 });
  await app.waitFor("Section 0");
  // Sections are 432 pt: 1,000 pt down is inside section 2, its header pinned.
  await app.scroll("text:Row 0.2", 1_000);
  await app.waitFor("Section 2");
  await app.press("text:Section 2");
  await app.waitFor("pressed 2");
  // And back up, inside section 0.
  await app.scroll("text:Section 2", -800);
  await app.press("text:Section 0");
  await app.waitFor("pressed 0");
});
