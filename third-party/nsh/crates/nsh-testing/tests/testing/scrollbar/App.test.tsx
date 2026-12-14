import { expect, open, test } from "nsh/test";

// A desktop, for a mouse to drag the bar with.
const OPTIONS = { platform: "macos", width: 760, height: 720 } as const;

test("a zoomable scroll view has no built-in bar until it stops zooming", async () => {
  const app = await open("./App.tsx", OPTIONS);
  await app.waitFor("id:unzoom");
  expect(app.count("label:Bar")).toBe(0);
  await app.press("id:unzoom");
  await app.waitFor("label:Bar");
  // Scrolled past its viewport, the bar is still pinned over it — and a
  // drag on it scrolls the content back to the top.
  await app.scroll("id:content", 450);
  await app.waitFor("text:Offset 450");
  const bar = app.layout("label:Bar")!;
  expect(bar.y).toBe(0);
  expect(bar.clipped).toBe(false);
  await app.drag("label:Bar", { x: 0, y: -200 });
  await app.waitFor("text:Offset 0");
});
