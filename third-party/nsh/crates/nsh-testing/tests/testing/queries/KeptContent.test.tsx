import { expect, open, test } from "nsh/test";

for (const kind of ["bar", "view"]) {
  test(`a button kept as the ${kind} around it is made again takes presses`, async () => {
    const app = await open("./KeptContent.tsx");
    for (let round = 1; round <= 3; round++) {
      await app.press(`id:${kind}-button`);
      await app.press(`id:${kind}-plain`);
      expect(app.texts()).toContain(`${kind}: button ${round}, plain ${round}`);
      await app.press(`id:${kind}-grow`);
    }
  });
}

test("options kept as their group is made again are picked in the new one", async () => {
  const app = await open("./KeptContent.tsx");
  await app.press("id:radio-b");
  expect(app.texts()).toContain("Picked b");
  await app.press("id:round");
  await app.press("id:radio-a");
  expect(app.texts()).toContain("Picked a");
  await app.press("id:round");
  await app.press("id:radio-b");
  expect(app.texts()).toContain("Picked b");
});

test("a popover kept as the bar around it is made again stays open", async () => {
  const app = await open("./KeptContent.tsx");
  await app.press("id:details");
  await app.waitFor("Panel at 44");
  for (const height of [52, 60]) {
    await app.press("id:taller");
    await app.waitFor(`Panel at ${height}`);
  }
  await app.keyboard.press("escape");
  expect(app.shows("Panel at 60")).toBe(false);
});
