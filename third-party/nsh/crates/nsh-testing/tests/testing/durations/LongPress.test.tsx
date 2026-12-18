import { expect, open, test } from "nsh/test";

test("a long-press delay that is no length of time rejects", async () => {
  for (const id of ["hold-infinity", "hold-max", "hold-1e22"]) {
    const app = await open("./App.tsx");
    await expect(() => app.longPress(`id:${id}`)).rejects.toThrow("a long-press delay is milliseconds");
  }
  const app = await open("./App.tsx");
  await app.longPress("id:hold-valid");
});
