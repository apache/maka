// Run on a platform host that takes 400 ms to start and then fails: the start
// is no part of the 200 ms a test has.
import { expect, open, test } from "nsh/test";

test("a host's start does not count", async () => {
  await expect(open("./App.tsx")).rejects.toThrow("no such device");
}, 200);

test("two at once do not count twice", async () => {
  await Promise.allSettled([open("./App.tsx"), open("./App.tsx")]);
  await new Promise((resolve) => setTimeout(resolve, 60_000));
}, 200);
