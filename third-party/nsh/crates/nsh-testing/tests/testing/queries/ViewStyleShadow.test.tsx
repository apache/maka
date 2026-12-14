import { expect, open, test } from "nsh/test";

test("viewStyle reports resolved box shadows and clears them when removed", async () => {
  const app = await open("./ViewStyleShadow.tsx");
  expect(app.viewStyle("id:shadow")!.boxShadow).toEqual([
    { x: 4, y: 6, blur: 0, spread: 1, color: "#123456ff", inset: false },
    { x: -2, y: 3, blur: 5, spread: 0, color: "#00000080", inset: true },
  ]);
  await app.press("id:shadow");
  expect(app.viewStyle("id:shadow")!.boxShadow).toBeUndefined();
});
