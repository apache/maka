import { expect, open, test } from "nsh/test";

// The window server keeps a held button's drags and release with the
// window the press went to: the preview's panel under the pointer never
// takes them, so the release drops on the destination and the preview goes.
test("a drag with a preview drops on its destination far away", async () => {
  const app = await open("./DragPreview.tsx", { width: 600, height: 300 });
  await app.drag("id:source", "id:target");
  await app.waitFor("dropped on target");
  await app.waitUntil(() => !app.shows("preview"));
});
