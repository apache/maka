// Run with --target android: a video that ended reports no more progress, and a seek back plays it again.
import { expect, open, test } from "nsh/test";

test("a video stops reporting at its end and plays again after a seek", async () => {
  const app = await open("./VideoEnd.tsx");
  await app.waitFor("text:/ends 1/", { timeout: 10_000 });
  await app.wait(600);
  expect(app.texts()[1]).toBe("ends 1, last 1, after 0");
  await app.press("Restart");
  await app.waitFor("text:/ends 2/", { timeout: 10_000 });
  await app.wait(600);
  expect(app.texts()[1]).toBe("ends 2, last 1, after 0");
});
