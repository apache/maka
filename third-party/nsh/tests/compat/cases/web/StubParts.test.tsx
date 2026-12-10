import { expect, open, test } from "nsh/test";

test("a route sends its body in parts on the manual clock and holds it open until the app aborts", async () => {
  const app = await open("./App.tsx", {
    clock: {},
    network: {
      "GET https://stream.test/feed": { body: "one\nt", parts: [{ body: "wo\n", delay: 1000 }], open: true },
    },
  });
  await app.press("id:case-web-fetch-stream");
  expect(app.texts()).toContain("stream.lines=[one]");
  await app.clock!.runFor(1000);
  expect(app.texts()).toContain("stream.lines=[one,two]");
  expect(app.texts()).toContain("stream.state=reading");
  await app.press("id:stream-stop");
  expect(app.texts()).toContain("stream.state=aborted");
});
