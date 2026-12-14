import { expect, open, test } from "nsh/test";

test("accessibility reports the current page as the pagination changes", async () => {
  const app = await open("./App.tsx");
  await app.press("id:case-base-pagination");
  const page = (number: number) => app.accessibility(`id:pager >> role:button[${number}]`)!.current;
  expect(page(5)).toBe("page");
  expect(page(6)).toBeUndefined();
  await app.press("id:pager >> role:button[6]");
  expect(page(5)).toBeUndefined();
  expect(page(6)).toBe("page");
});
