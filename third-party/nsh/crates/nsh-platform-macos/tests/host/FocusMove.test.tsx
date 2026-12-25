// A focused view that moves keeps the keyboard focus or hears one `onBlur`,
// as on Android: AppKit reports no blur of a view taken out of its window.
import { open, test, expect } from "nsh/test";

test("a focused view moved to another parent does not lose the focus unheard", async () => {
  const app = await open("./FocusMove.tsx", { width: 480, height: 400 });
  const log = () => app.texts().find((t) => t.startsWith("log: ")) ?? "";
  const run = async (id: string) => {
    await app.press(`id:${id}`);
    await app.waitUntil(() => log().endsWith("done"));
    const heard = log();
    // `press` finds an empty log on the next run.
    await app.press("id:clear");
    await app.waitUntil(() => log() === "log: ");
    return heard;
  };
  // Fading out of a view that moves, it hears the blur of its removal alone.
  await run("inner-b");
  expect(await run("inner-fade")).toBe("log: focus [fade] blur [blur] done");
  for (const name of ["view", "field", "inner"]) {
    // Out of `a` before it is in `b`: it loses the focus.
    expect(await run(`${name}-b`)).toBe("log: focus [b] blur [blur] done");
    // In `a` while still in `b`: the focus goes with it.
    expect(await run(`${name}-a`)).toBe("log: focus [a] [blur] blur done");
    expect(await run(`${name}-out`)).toBe("log: focus [out] blur [blur] done");
  }
});
