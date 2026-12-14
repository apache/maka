import { expect, open, test } from "nsh/test";

// #5306: a child moved into a new wrapper inside a `Button` (an `If` that
// switches from the bare child to the child in a `View`) is laid out in the
// wrapper, as under a plain `View` host, and goes back when it switches back.
test("a child moved into a wrapper in a Button is laid out in it", async () => {
  const app = await open("./ReparentInButton.tsx", { platform: "macos", reducedMotion: true, width: 400, height: 160 });
  const L = (s: string) => {
    const l = app.layout(s);
    return l ? [l.x, l.y, l.width, l.height] : null;
  };
  const kinds = ["button-canvas", "button-view", "view-canvas", "view-view"];
  const bare = kinds.map((k) => L("id:leaf-" + k));
  await app.press("label:flip");
  await app.wait(100);
  for (const k of kinds) {
    const wrap = L("id:wrap-" + k)!;
    const leaf = L("id:leaf-" + k)!;
    // The wrapper fills its 40 x 40 box; the leaf is centred in it.
    expect(wrap[2]).toBe(40);
    expect(wrap[3]).toBe(40);
    expect(leaf).toEqual([wrap[0] + 12, wrap[1] + 12, 16, 16]);
  }
  // A wrapper there from the first frame, for comparison.
  const wrap = L("id:wrap-button-view2")!;
  expect(L("id:leaf-button-view2")).toEqual([wrap[0] + 12, wrap[1] + 12, 16, 16]);
  await app.press("label:flip");
  await app.wait(100);
  expect(kinds.map((k) => L("id:wrap-" + k))).toEqual([null, null, null, null]);
  expect(kinds.map((k) => L("id:leaf-" + k))).toEqual(bare);
});
