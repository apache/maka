import { expect, open, test } from "nsh/test";

test("two writes in one handler run a dependent effect once", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("id:view");
  const runs = () => Number(app.texts().find((t) => t.startsWith("runs:"))!.slice(5));
  for (const id of ["view", "button", "checkbox", "toggle"]) {
    const before = runs();
    await app.press(`id:${id}`);
    await app.waitUntil(() => runs() > before);
    expect(`${id}: ${runs() - before}`).toBe(`${id}: 1`);
  }
  app.dispose();
});
