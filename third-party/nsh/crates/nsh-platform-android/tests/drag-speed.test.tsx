// Run with --target android: a drag's velocity follows the touchscreen's
// own times. The test agent's 40 point drag moves 10 points per 16 ms frame,
// each event stamped with its time, and renders on each move (the pad
// follows the finger and fades in), so the UI thread takes the moves late
// and close together: their times, not when it took them, say how fast the
// finger went.
import { expect, open, test } from "nsh/test";

for (const run of [1, 2, 3]) {
  test(`a drag releases at the finger's speed, whenever the UI thread takes its moves (${run})`, async () => {
    const app = await open("./DragSpeed.tsx");
    await app.waitFor("id:pad");
    await app.drag("id:pad", { x: 0, y: 40 });
    await app.wait(100);
    const text = app.texts().find((t) => t.startsWith("speed:"))!;
    const speed = Number(text.split(" ")[0]!.slice(6));
    expect(speed).toBeGreaterThan(500);
    expect(speed).toBeLessThan(650);
  });
}
