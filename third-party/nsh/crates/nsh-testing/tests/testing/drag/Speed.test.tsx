import { expect, open, test } from "nsh/test";

// A 40 point drag moves 10 points per display frame (4 frames): it
// releases at about 600 points per second on either clock. Each move
// renders (the pad follows the finger and fades in), so on the system
// clock a frame that ends early must not speed the drag up (#5346).
const speed = async (clock?: object) => {
  const app = await open("./Speed.tsx", clock ? { clock } : undefined);
  await app.waitFor("id:pad");
  await app.drag("id:pad", { x: 0, y: 40 });
  await app.wait(100);
  const text = app.texts().find((t) => t.startsWith("speed:"))!;
  return Number(text.split(" ")[0]!.slice(6));
};

test("a drag on the system clock releases at its frames' speed", async () => {
  const value = await speed();
  expect(value).toBeGreaterThan(500);
  expect(value).toBeLessThan(650);
});

test("a drag on a manual clock releases at its frames' speed", async () => {
  const value = await speed({});
  expect(value).toBeGreaterThan(500);
  expect(value).toBeLessThan(650);
});
