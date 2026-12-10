// A multiline input holding more text than it shows, scrolled to its caret
// at the end, keeps its caret in view when its width changes and its lines
// wrap anew: a TextKit 2 `UITextView` scrolls back to its first line
// whenever its text container takes a new width. At once; in a view
// animation, where the container waits for the animation's completion; in a
// property animator (a spring), whose completion scrolls to an offset of
// UIKit's own; and in a view animation of no duration. Typing on, the new
// line the text view scrolls to stays in view. Of 40 lines, and of 400,
// most of which TextKit 2 estimates after the change.
import { expect, open, test } from "nsh/test";

const apps: [string, number][] = [
  ["./App.tsx", 40],
  ["./Long.tsx", 400],
];

for (const [entry, lines] of apps) {
  for (const id of ["plain", "eased", "spring", "instant"]) {
    test(`a text area of ${lines} lines that narrows as the user types keeps its caret in view (${id})`, async () => {
      const app = await open(entry);
      const read = (what: string) => {
        const label = `${id} ${what} `;
        return app.texts().find((t) => t.startsWith(label))!.slice(label.length);
      };
      // The caret's line, in the input's 100 points (rounded).
      const caretInView = () => {
        const [y, h] = read("caret").split(" ").map(Number);
        return y >= -1 && y + h <= 101;
      };
      await app.waitUntil(() => read("width") === "320");
      await app.type(`id:${id}`, "");
      await app.keyboard.press("mod+down");
      await app.waitUntil(() => read("caret") !== "none" && caretInView());
      await app.type(`id:${id}`, "!");
      await app.waitUntil(() => read("width") === "240");
      // The animation ends, and the text is laid out at the new width.
      await app.wait(1000);
      expect(read("caret")).not.toBe("none");
      expect(caretInView()).toBe(true);
      // Typing on, a new line: the text view scrolls to it as without the
      // change of width. Its caret may show where the last one did (at the
      // bottom edge): the app renders after the edit, and the input reports
      // the caret anew.
      const renders = () => Number(app.texts().find((t) => t.startsWith("renders "))!.slice("renders ".length));
      const before = renders();
      await app.type(`id:${id}`, "\n");
      await app.waitUntil(() => renders() > before);
      await app.wait(300);
      expect(caretInView()).toBe(true);
    });
  }
}
