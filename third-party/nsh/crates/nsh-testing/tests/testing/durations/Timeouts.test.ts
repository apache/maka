import { afterEach, beforeAll, expect, test } from "nsh/test";

test("test and hook timeouts that are no length of time reject", () => {
  for (const ms of [1e308, Number.MAX_VALUE, 1e22]) {
    expect(() => test("nested", () => {}, ms)).toThrow("a timeout is a positive number of milliseconds");
    expect(() => beforeAll(() => {}, ms)).toThrow("a timeout is a positive number of milliseconds");
    expect(() => afterEach(() => {}, ms)).toThrow("a timeout is a positive number of milliseconds");
  }
  for (const ms of [NaN, -1, 0, Infinity, -Infinity]) {
    expect(() => test("nested", () => {}, ms)).toThrow("a timeout is a positive number of milliseconds");
  }
});
