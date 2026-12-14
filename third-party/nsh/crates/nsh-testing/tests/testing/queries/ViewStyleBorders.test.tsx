import { expect, open, test } from "nsh/test";

test("view styles read corner radii and border widths and colors per side", async () => {
  const app = await open("./ViewStyleBorders.tsx");
  expect(app.viewStyle("id:framed")).toEqual({
    opacity: 1,
    effectiveOpacity: 0.5,
    cornerRadii: [2, 8, 8, 8],
    borderWidths: [1, 1, 1, 3],
    borderColors: ["#ff0000ff", "#ff0000ff", "#ff0000ff", "#00ff00ff"],
  });
  // Square and borderless: the three are absent.
  expect(app.viewStyle("id:square")).toEqual({ opacity: 1, effectiveOpacity: 0.5 });
});
