import { expect, open, test } from "nsh/test";

test("network delays that are no length of time reject", async () => {
  for (const ms of [1e308, Number.MAX_VALUE, 1e22]) {
    await expect(() =>
      open("./App.tsx", { network: { "GET https://api.test/a": { body: "a", delay: ms } } }),
    ).rejects.toThrow("a delay is milliseconds");
    await expect(() =>
      open("./App.tsx", {
        network: { "GET https://api.test/a": { parts: [{ body: "a", delay: ms }] } },
      }),
    ).rejects.toThrow("a delay is milliseconds");
  }
});
