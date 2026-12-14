import { expect, open, test } from "nsh/test";

test("only visible pagination items occupy space with a flex itemClass", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 530, height: 180 });
  const arrowsApart = (pager: string) => {
    const previous = app.layout(`id:${pager} >> label:‹`)!;
    const next = app.layout(`id:${pager} >> label:›`)!;
    return next.x - previous.x;
  };
  const stride = 28 + 3;
  expect([arrowsApart("compact"), arrowsApart("truncated")]).toEqual([stride, 8 * stride]);
});
