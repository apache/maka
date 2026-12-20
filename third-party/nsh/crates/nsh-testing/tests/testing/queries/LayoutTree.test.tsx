import { expect, open, test } from "nsh/test";

test("layoutTree lists the views on screen as a tree", async () => {
  const app = await open("./LayoutTree.tsx");
  const tree = app.layoutTree();
  const find = (nodes: any[], id: string): any => {
    for (const n of nodes) {
      if (n.testID === id) return n;
      const hit = find(n.children, id);
      if (hit) return hit;
    }
  };
  const panel = find(tree, "panel");
  expect(panel.type).toBe("view");
  expect(panel.children.map((c: any) => c.testID)).toEqual(["row", "wide", "ghost"]);

  const row = find(tree, "row");
  expect(row.children.map((c: any) => [c.testID, c.type])).toEqual([["icon", "view"], ["label", "text"]]);
  const icon = find(tree, "icon");
  expect([icon.frame.x - panel.frame.x, icon.frame.y - panel.frame.y]).toEqual([10, 10]);
  expect([icon.frame.width, icon.frame.height]).toEqual([20, 20]);
  expect([icon.hidden, icon.clipped]).toEqual([false, false]);

  expect(find(tree, "wide").clipped).toBe(true);
  expect(panel.clipped).toBe(false);

  const ghost = find(tree, "ghost");
  expect(ghost.hidden).toBe(true);
  expect(ghost.children[0].testID).toBe("inner");
  expect(ghost.children[0].hidden).toBe(true);
  expect(Object.keys(icon).includes("style")).toBe(false);
});
