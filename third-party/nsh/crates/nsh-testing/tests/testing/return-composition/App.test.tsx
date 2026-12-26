import { expect, open, test } from "nsh/test";

test("Return during a composition commits it and does not submit", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.type("id:raw", "hel");
  await app.compose("id:raw", "ni");
  await app.keyboard.press("enter");
  await app.wait(300);
  expect(app.texts()).toContain("raw=0");
  expect(app.value("id:raw")).toBe("helni");
});

test("Return after the composition ends submits", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.type("id:raw", "hel");
  await app.keyboard.press("enter");
  await app.wait(300);
  expect(app.texts()).toContain("raw=1");
});

const commitSuffixes = {
  macos: "comp:ni,sel:5-5,change:helni,comp:end",
  windows: "comp:ni,change:helni,sel:5-5,comp:end",
} as const;

for (const [platform, commitSuffix] of Object.entries(commitSuffixes)) {
  test(`submit matches Enter event order during composition on ${platform}`, async () => {
    const run = async (viaSubmit: boolean) => {
      const app = await open("./App.tsx", { platform: platform as keyof typeof commitSuffixes });
      await app.type("id:raw", "hel");
      await app.compose("id:raw", "ni");

      if (viaSubmit) {
        await app.submit("id:raw");
      } else {
        await app.keyboard.press("enter");
      }
      await app.wait(300);
      expect(app.texts()).toContain("raw=0");
      expect(app.value("id:raw")).toBe("helni");
      const afterFirst = app.texts("id:log")[0] ?? "";

      if (viaSubmit) {
        await app.submit("id:raw");
      } else {
        await app.keyboard.press("enter");
      }
      await app.wait(300);
      expect(app.texts()).toContain("raw=1");
      expect(app.value("id:raw")).toBe("helni");
      const afterSecond = app.texts("id:log")[0] ?? "";

      return { afterFirst, afterSecond };
    };

    const viaSubmit = await run(true);
    const viaEnter = await run(false);

    expect(viaSubmit.afterFirst).toBe(viaEnter.afterFirst);
    expect(viaSubmit.afterSecond).toBe(viaEnter.afterSecond);
    expect(viaSubmit.afterFirst.endsWith(commitSuffix)).toBe(true);
    expect(viaSubmit.afterSecond).toBe(`${viaSubmit.afterFirst},key:Enter,submit:helni,blur`);
  });
}
