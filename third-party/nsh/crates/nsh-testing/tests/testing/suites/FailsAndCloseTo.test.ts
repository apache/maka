import { expect, test } from "nsh/test";

test.fails("fails sync throw passes", () => {
  throw new Error("expected boom");
});

test.fails("fails async reject passes", async () => {
  await Promise.reject(new Error("async boom"));
});

test.fails("fails assertion passes", () => {
  expect(1).toBe(2);
});

test.fails("fails unexpected pass fails", () => {
  expect(1).toBe(1);
});

test.fails("fails unexpected async pass fails", async () => {
  await Promise.resolve();
});

test.fails(
  "fails timeout still fails",
  () => new Promise((resolve) => setTimeout(resolve, 2000)),
  100,
);

test("toBeCloseTo works", () => {
  expect(0.1 + 0.2).toBeCloseTo(0.3);
  expect(0.1 + 0.2).toBeCloseTo(0.3, 5);
  expect(0.1 + 0.2).not.toBeCloseTo(0.4);
});

test("cannot declare test.fails inside a test", () => {
  expect(() => test.fails("nested", () => {})).toThrow("declares as the file loads");
});
