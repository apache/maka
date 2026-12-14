import { expect, open, test } from "nsh/test";

test("page-host timers too far out never fire and do not stop the host", async () => {
  for (const label of ["timer infinity", "timer huge", "timer 1e22"]) {
    const app = await open("./App.tsx");
    await app.press(`label:${label}`);
    await app.press("label:echo");
    await app.waitFor("text:result: echo: \"echo\"", { timeout: 1000 });
  }
  const app = await open("./App.tsx");
  await app.press("label:timer normal after huge");
  await app.waitFor("text:result: timerAfterHuge: \"normal\"", { timeout: 1000 });
});
