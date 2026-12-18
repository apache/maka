// Opens the dense formatted 72 × 28 dual push-sidebar workload (8,064 text
// runs + dual bordered status pills + vector gridlines + Input bar) in a
// 1280 × 800 desktop window and toggles Left (240 pt), Right (260 pt), and
// overlapping dual-open states 520 ms apart, framed by 1.5 s idle periods so
// `--fps -v` captures idle, active sliding, and post-settle metrics.
import { expect, open, test } from "nsh/test";

const desktopPlatform = (): "macos" | "windows" | "linux" => {
  if (
    process.platform === "macos" ||
    process.platform === "windows" ||
    process.platform === "linux"
  ) {
    return process.platform;
  }
  return "windows";
};

test(
  "dual push-sidebar translation slide",
  async () => {
    const app = await open("./App.tsx", {
      platform: desktopPlatform(),
      width: 1280,
      height: 800,
      reducedMotion: false,
    });
    await app.waitFor("id:toggle-left");
    await app.waitFor("id:toggle-right");
    await app.wait(1_500);

    // Exercise Left sidebar push (240 pt)
    for (let i = 0; i < 4; i++) {
      await app.press("id:toggle-left");
      await app.wait(520);
    }

    // Exercise Right sidebar push (260 pt)
    for (let i = 0; i < 4; i++) {
      await app.press("id:toggle-right");
      await app.wait(520);
    }

    // Exercise overlapping dual-open state and return to closed
    await app.press("id:toggle-left");
    await app.wait(520);
    await app.press("id:toggle-right");
    await app.wait(520);
    await app.press("id:toggle-left");
    await app.wait(520);
    await app.press("id:toggle-right");
    await app.wait(520);

    await app.wait(1_500);
    expect(app.shows("Left")).toBe(true);
    expect(app.shows("Right")).toBe(true);
  },
  60_000,
);
