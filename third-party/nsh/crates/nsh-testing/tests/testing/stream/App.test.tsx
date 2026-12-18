import { expect, open, test } from "nsh/test";

/** Three lines, the second split across two parts a second apart. */
const FEED = {
  body: '{"n":1}\n{"n',
  parts: [
    { body: '":2}\n', delay: 1000 },
    { body: '{"n":3}\n', delay: 1000 },
  ],
};

test("parts come on the manual clock, and a line split across them is joined", async () => {
  const app = await open("./App.tsx", { clock: {}, network: { "GET https://api.test/feed": FEED } });
  expect(app.shows("Lines: 1")).toBe(true);
  await app.clock!.runFor(999);
  expect(app.shows("Lines: 1")).toBe(true);
  expect(app.shows("Stream: reading")).toBe(true);
  await app.clock!.runFor(1);
  expect(app.shows("Lines: 1,2")).toBe(true);
  await app.clock!.runFor(1000);
  expect(app.shows("Lines: 1,2,3")).toBe(true);
  expect(app.shows("Stream: ended")).toBe(true);
});

test("a route's function gives parts too, and open settles once its first part is read", async () => {
  const app = await open("./App.tsx", { clock: {}, network: { "GET https://api.test/feed": () => FEED } });
  expect(app.shows("Lines: 1")).toBe(true);
  await app.clock!.runFor(2000);
  expect(app.shows("Lines: 1,2,3")).toBe(true);
  expect(app.shows("Stream: ended")).toBe(true);
});

test("an open response is left open when the test ends", async () => {
  const app = await open("./App.tsx", { clock: {}, network: { "GET https://api.test/feed": { ...FEED, open: true } } });
  await app.clock!.runFor(2000);
  expect(app.shows("Lines: 1,2,3")).toBe(true);
});

test("an open response keeps the body coming until the app aborts it", async () => {
  const app = await open("./App.tsx", { clock: {}, network: { "GET https://api.test/feed": { ...FEED, open: true } } });
  await app.clock!.runFor(2000);
  expect(app.shows("Lines: 1,2,3")).toBe(true);
  await app.wait(5_000);
  expect(app.shows("Stream: reading")).toBe(true);
  await app.press("Stop");
  expect(app.shows("Stream: aborted")).toBe(true);
});

test("a response without parts ends with its body, as before", async () => {
  const app = await open("./App.tsx", { clock: {}, network: { "GET https://api.test/feed": { body: '{"n":1}\n{"n":2}\n' } } });
  expect(app.shows("Lines: 1,2")).toBe(true);
  expect(app.shows("Stream: ended")).toBe(true);
});
