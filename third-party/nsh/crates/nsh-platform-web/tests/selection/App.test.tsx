// A copy of a selection across blocks puts a blank line between them, as
// on the native platforms (#3307, #3348): two texts a gap apart, and two
// paragraphs; a list's items stay a line apart. Run with
// `nsh test crates/nsh-platform-web/tests/selection --target web`.
import { expect, open, test } from "nsh/test";

test("a selection across blocks keeps a blank line between them", async () => {
  const app = await open("./App.tsx", { width: 600, height: 500 });
  // From the end of the second text back into the first.
  const first = app.layout("id:first")!;
  const second = app.layout("id:second")!;
  await app.drag("id:second", { x: -300, y: first.y - second.y });
  await app.waitUntil(() => app.texts().some((t) => t.startsWith("view ") && t.includes("Second")));
  const view = app.texts().find((t) => t.startsWith("view "))!;
  expect(view.endsWith('text.\\n\\nSecond text."')).toBe(true);
  // Up the TextView from its last item into the paragraphs:
  // paragraphs a blank line apart, the list's items one line apart,
  // each with its marker (#3348).
  const doc = app.layout("id:doc")!;
  await app.drag("text:Item two", { x: 200, y: -doc.height + 4 });
  await app.waitUntil(() => app.texts().some((t) => t.startsWith("doc ") && t.includes("Item two")));
  const copy = app.texts().find((t) => t.startsWith("doc "))!;
  expect(copy).toMatch(/Paragraph two\.\\n\\n• Item one\\n• Item two"$/);
});
