import { expect, open, test } from "nsh/test";

for (const size of [120, 60]) {
  test(`a spare row resized to ${size} meets the next row on return`, async () => {
    const app = await open("./App.tsx");
    if (size === 60) await app.press("Resize");
    const row = (i: number) => app.layout(`id:row${i}`)!;
    expect(row(0).height).toBe(size === 60 ? 120 : 60);
    await app.scroll("id:list", 500);
    await app.press("Resize");
    expect(app.layout("id:row0")).toBeNull();
    await app.press("Top");
    expect(row(0).hidden).toBe(false);
    expect(row(0).height).toBe(size);
    expect(row(0).y).toBe(app.layout("id:list")!.y);
    for (let i = 0; i < 2; i++) {
      expect(row(i + 1).y).toBe(row(i).y + row(i).height);
    }
    expect(app.texts()).toContain(size === 120 ? "Seen:[0,1,2]" : "Seen:[0,1,2,3]");
  });
}
