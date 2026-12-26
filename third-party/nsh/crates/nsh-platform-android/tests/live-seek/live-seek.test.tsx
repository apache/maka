import { open, test } from "nsh/test";

// A stream without a duration cannot seek: `MediaPlayer` reports an error for it, which ended the playback.

test("a live video plays on when it is sought", async () => {
  const app = await open("./App.tsx");
  await app.press("Watch and seek");
  await app.waitFor("played true, false, ends 0, error none", { timeout: 10_000 });
  await app.press("Seek the video");
  await app.waitFor("played true, true, ends 0, error none", { timeout: 10_000 });
  await app.waitFor("no duration true");
});

test("a live video opened paused plays once it is unpaused", async () => {
  const app = await open("./App.tsx");
  await app.press("Open paused");
  await app.waitFor("no duration true", { timeout: 10_000 });
  await app.press("Unpause");
  await app.waitFor("played true, false, ends 0, error none", { timeout: 10_000 });
});

test("a live audio stream plays on when it is sought", async () => {
  const app = await open("./App.tsx");
  await app.press("Listen and seek");
  await app.waitFor("played true, false, ends 0, error none", { timeout: 10_000 });
  await app.press("Seek the audio");
  await app.waitFor("played true, true, ends 0, error none", { timeout: 10_000 });
  await app.waitFor("no duration true");
});

test("an audio stream without a duration plays again after its end", async () => {
  const app = await open("./App.tsx");
  await app.press("Listen to the short one");
  await app.waitFor("played false, false, ends 1, error none", { timeout: 10_000 });
  await app.press("Play again");
  await app.waitFor("played false, false, ends 2, error none", { timeout: 10_000 });
});
