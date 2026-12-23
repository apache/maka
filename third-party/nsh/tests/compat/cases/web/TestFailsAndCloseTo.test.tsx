import { describe, expect, test } from "nsh/test";

describe("test.fails and toBeCloseTo", () => {
  test("toBeCloseTo compares floating-point values", () => {
    expect(0.1 + 0.2).toBeCloseTo(0.3);
    expect(3.14159).toBeCloseTo(3.14, 2);
    expect(2.71828).toBeCloseTo(2.72, 2);
    expect(0.1 + 0.2).not.toBeCloseTo(0.4);
  });

  test.fails("expected failure passes when throwing", () => {
    expect(1).toBe(2);
  });

  test.fails("expected failure with timeout passes when rejecting", async () => {
    await Promise.reject(new Error("expected"));
  }, 1000);
});
