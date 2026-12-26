import { expect, open, test } from "nsh/test";

// The second press comes within the double-click interval, so it counts as a
// double click although the focus moved in between.
for (const id of ["area", "line", "masked"]) {
  for (const [place, position] of [["text", { x: 12, y: 12 }], ["middle", undefined]] as const) {
    test(`a repeated press takes the focus back: ${id}, ${place}`, async () => {
      const app = await open("./RepeatPress.tsx");
      await app.press(`id:${id}`, { position });
      await app.waitUntil(() => app.texts().includes(`Focus: ${id}`));
      await app.keyboard.press("escape");
      await app.waitUntil(() => app.texts().includes("Focus: other"));
      await app.press(`id:${id}`, { position });
      await app.keyboard.press("x");
      expect(app.texts()).toContain(`Focus: ${id}`);
      expect(app.value(`id:${id}`)).toContain("x");
      expect(app.value("id:other")).toBe("Text");
    });
  }
}
