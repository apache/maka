// Run by run.py, which answers the requests.
import { open, test } from "nsh/test";

test("a redirect the engine follows keeps its connection", async () => {
  const app = await open("./App.tsx", { network: "live" });
  await app.waitFor("text:connections 1 | stalled end soon | 302 19 true | 302 19 true | 302 200000 true", {
    timeout: 15_000,
  });
});
