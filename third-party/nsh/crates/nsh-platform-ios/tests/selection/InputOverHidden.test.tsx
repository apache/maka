// Run with `nsh test crates/nsh-platform-ios/tests/selection --target ios`.
import { expect, open, test } from "nsh/test";

test("a long press on an input over a text a scroll view hides selects nothing in the area", async () => {
  const app = await open("./InputOverHidden.tsx");
  await app.longPress("id:field");
  // The area's long press would select a hidden line's word at once.
  await app.wait(800);
  expect(app.texts().includes("selected:")).toBe(true);
  // The area still selects its texts that show.
  await app.longPress("text:Shown above the scroll");
  await app.waitUntil(() => app.texts().some((t) => t.startsWith("selected:") && t.length > 9));
});
