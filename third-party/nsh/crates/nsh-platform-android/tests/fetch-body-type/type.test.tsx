// Run by run.py, which answers the requests.
import { open, test } from "nsh/test";

test("a body without a type is not sent as a form", async () => {
  const app = await open("./App.tsx", { network: "live" });
  await app.waitFor(
    "application/octet-stream | application/octet-stream | text/plain;charset=UTF-8 | application/x-protobuf",
  );
});
