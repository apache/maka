import { expect, open, test } from "nsh/test";

test("clock moves and timed actions that are no length of time reject", async () => {
  const app = await open("./App.tsx", { clock: {} });
  for (const ms of [NaN, -1, Infinity, -Infinity, 1e308, Number.MAX_VALUE, 1e22]) {
    await expect(() => app.clock!.runFor(ms)).rejects.toThrow("a time is milliseconds, zero or more");
    await expect(() => app.clock!.fastForward(ms)).rejects.toThrow("a time is milliseconds, zero or more");
    await expect(() => app.touch([{ id: 1, actions: [{ type: "pause", duration: ms }] }])).rejects.toThrow(
      "a time is milliseconds, zero or more",
    );
    await expect(() => app.drag("id:hold-valid", { x: 1 }, { hold: ms })).rejects.toThrow("a drag hold is milliseconds");
  }
  await app.clock!.runFor(0);
  await app.clock!.fastForward(1);
  await app.touch([{ id: 1, actions: [{ type: "pause", duration: 0 }] }]);
});

test("a clock start time that is not representable rejects", async () => {
  for (const ms of [1e308, Number.MAX_VALUE]) {
    await expect(() => open("./App.tsx", { clock: { time: ms } })).rejects.toThrow(
      "a Date or milliseconds since the Unix epoch",
    );
  }
});
