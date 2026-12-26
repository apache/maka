// Run by run.py, which tells the app that the headphones were unplugged once this prints READY.
import { expect, open, test } from "nsh/test";

test("what is heard pauses when the headphones are unplugged", async () => {
  const app = await open("./App.tsx");
  const read = () => {
    const [heard, muted, state] = app.texts()[1].split(" ");
    return { heard: Number(heard), muted: Number(muted), state };
  };
  await app.press("Play");
  await app.waitFor("text:/playing/", { timeout: 5000 });
  console.log("READY");
  await app.waitFor("text:/paused/", { timeout: 5000 });
  await app.wait(500);
  const before = read();
  await app.wait(1500);
  const after = read();
  expect(after.heard).toBe(before.heard);
  expect(after.state).toBe("paused");
  expect(after.muted > before.muted).toBe(true);
});
