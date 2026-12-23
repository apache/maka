import { expect, open, test } from "nsh/test";

const desktop = { width: 400, height: 600, platform: "linux" } as const;

test("typing at the end of an auto-height editor scrolls the view around it", async () => {
  const app = await open("./fixtures/rich-editor-outer-scroll.tsx", desktop);
  await app.waitFor("text:Offset 0");
  await app.waitFor("text:Last row");
  expect(app.layout("text:Last row")!.clipped).toBe(true);

  await app.press("text:First row");
  await app.keyboard.press("ctrl+end");
  await app.waitUntil(() => !app.layout("text:Last row")!.clipped);
  expect(app.layout("text:Last row")!.clipped).toBe(false);

  await app.keyboard.press("enter");
  await app.type("id:editor", "Last line");
  await app.waitFor("text:Last line");
  await app.waitUntil(() => !app.layout("text:Last line")!.clipped);
  expect(app.layout("text:Last line")!.clipped).toBe(false);
  const offset = Number(
    app.texts().find((t) => t.startsWith("Offset "))!.slice(7),
  );
  expect(offset).toBeGreaterThan(0);
});
