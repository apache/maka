// Plays the falling notes in each of the four modes for `SECONDS` while
// `--fps` logs frame rate, CPU and memory once a second; the log line
// `mode …` before each phase marks where it starts.
//
//   nsh test examples/bench/falling-notes --target macos --release --fps -v
//   nsh test examples/bench/falling-notes --target android --release --fps -v
import { expect, open, test } from "nsh/test";

const SECONDS = 10;

test(
  "falling notes, glow on and off, simple and dense",
  async () => {
    const app = await open("./App.tsx", { width: 1280, height: 800 });
    await app.waitFor("Glow on");
    // Glow on / simple, glow on / dense, glow off / dense, glow off / simple.
    const modes: [string, string | null][] = [
      ["glow simple", null],
      ["glow dense", "id:dense"],
      ["flat dense", "id:glow"],
      ["flat simple", "id:dense"],
    ];
    for (const [mode, press] of modes) {
      if (press) await app.press(press);
      console.log(`mode ${mode}`);
      await app.wait(SECONDS * 1000);
    }
    expect(app.shows("Glow off")).toBe(true);
  },
  (SECONDS * 4 + 30) * 1000,
);
