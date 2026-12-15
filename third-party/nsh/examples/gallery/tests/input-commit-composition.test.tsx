// `commitComposition()` ends what an input method composes when the app
// asks: a chat composer that empties itself on Send is empty afterwards,
// though the user never ended the composition. Headless, and on macOS
// (`nsh test --target macos`).
import { expect, open, test } from "nsh/test";

const desktop = { width: 600, height: 500, platform: "macos" } as const;

test("a composer emptied on Send ends the composition and stays empty", async () => {
  const app = await open("./fixtures/input-commit-composition.tsx", desktop);
  await app.type("id:composer", "hello ");
  await app.compose("id:composer", "ok");
  await app.waitFor("text:Composing [ok]");
  await app.press("Send");
  await app.waitFor("text:Composing []");
  await app.waitFor("text:Value []");
  expect(app.shows("text:Sent []")).toBe(false);
  // The next message starts from the empty composer.
  await app.type("id:composer", "next");
  await app.waitFor("text:Value [next]");
});

test("committing keeps what was composed", async () => {
  const app = await open("./fixtures/input-commit-composition.tsx", desktop);
  await app.type("id:composer", "hello ");
  await app.compose("id:composer", "ok");
  await app.waitFor("text:Composing [ok]");
  await app.press("Commit");
  await app.waitFor("text:Composing []");
  await app.waitFor("text:Value [hello ok]");
  // Without a composition it does nothing.
  await app.press("Commit");
  expect(app.shows("text:Value [hello ok]")).toBe(true);
});
