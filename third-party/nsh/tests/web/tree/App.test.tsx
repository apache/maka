import { expect, open, test } from "nsh/test";

test("one web tree survives repeated nested collapse and expand", async () => {
  const app = await open("./App.tsx", { platform: "web", width: 600, height: 500, reducedMotion: true });
  for (let turn = 0; turn < 3; turn++) {
    await app.press("id:tree >> role:treeitem[group]");
    expect(app.shows("id:tree >> role:treeitem[entry]")).toBe(false);
    await app.press("id:tree >> role:treeitem[root]");
    expect(app.shows("id:tree >> role:treeitem[group]")).toBe(false);
    await app.press("id:tree >> role:treeitem[root]");
    await app.press("id:tree >> role:treeitem[group]");
    expect(app.shows("id:tree >> role:treeitem[entry]")).toBe(true);
  }
  await app.press("id:alive");
  expect(app.texts()).toContain("Alive count: 1");
  await app.dispose();
});
