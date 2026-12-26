// Run with --target android: `onSelectionChange` says where the selected text is, and again as it scrolls.
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import type { Bounds } from "nsh";

type Selection = { text: string; start: number; bounds?: Bounds; pageBounds?: Bounds };

function shown<T>(app: App, label: string): T | undefined {
  const line = app.texts().find((t) => t.startsWith(`${label}: {`));
  return line ? JSON.parse(line.slice(label.length + 2)) : undefined;
}

const near = (a: number, b: number) => Math.abs(a - b) < 1;

/** The box is the word's, and what is anchored to it sits on it. */
async function follows(app: App, id: string) {
  await app.waitUntil(() => {
    const at = app.layout(id)!, box = shown<Selection>(app, "Selection")?.pageBounds;
    const bar = shown<Bounds>(app, "Toolbar");
    return !!box && !!bar && near(box.origin.x, at.x) && near(box.origin.y, at.y) && near(box.size.width, at.width)
      && near(bar.origin.y + bar.size.height, box.origin.y);
  });
}

test("a selection reports its box, which scrolling moves", async () => {
  const app = await open("./SelectionBounds.tsx");
  await app.longPress("id:second");
  await app.waitUntil(() => shown<Selection>(app, "Selection")?.text === "Second");
  await follows(app, "id:second");
  const before = shown<Selection>(app, "Selection")!;
  // After "First" and, so far below it, an empty line.
  expect(before.start).toBe(7);
  const area = app.layout("id:area")!, text = app.layout("id:second")!;
  expect(near(before.bounds!.origin.y, text.y - area.y)).toBe(true);

  await app.scroll("id:page", 40);
  await app.waitUntil(() => shown<Selection>(app, "Selection")!.pageBounds!.origin.y < before.pageBounds!.origin.y - 10);
  await follows(app, "id:second");
  const after = shown<Selection>(app, "Selection")!;
  expect(after.text).toBe("Second");
  expect(after.bounds).toEqual(before.bounds);
});
