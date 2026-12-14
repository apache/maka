import { expect, open, test } from "nsh/test";

test("plot axis labels stay on the requested side of each physical edge", async () => {
  const app = await open("./App.tsx", { width: 500, height: 240 });
  const edges = () => {
    const plot = app.layout("id:plot")!;
    const label = (name: string) => app.layout(`text:${name}`)!;
    const leftOutside = label("Left outside");
    const leftInside = label("Left inside");
    const rightOutside = label("Right outside");
    const rightInside = label("Right inside");
    return [
      leftOutside.x + leftOutside.width - plot.x,
      leftInside.x - plot.x,
      rightOutside.x - (plot.x + plot.width),
      rightInside.x + rightInside.width - (plot.x + plot.width),
    ];
  };
  expect(edges()).toEqual([0, 0, 0, 0]);
  await app.press("id:flip");
  expect(edges()).toEqual([0, 0, 0, 0]);
});
