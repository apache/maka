import { expect, open, test } from "nsh/test";

test("a menu opened again on its way out shows its items as they are now", async () => {
  // Wide enough for a menu that is a popup, which fades out.
  const app = await open("./LoneChild.tsx", { width: 800, height: 600 });
  await app.press("id:menu");
  await app.press("Item 0");
  // On its way out, its items still shown.
  expect(app.texts()).toContain("Item 1");
  await app.press("id:menu");
  expect(app.texts()).toContain("Item 1");
  expect(app.texts()).not.toContain("Item 0");
});

test("a lone child of an open component follows what its expression reads", async () => {
  const app = await open("./LoneChild.tsx");
  expect(app.texts()).toContain("Popover even");
  expect(app.texts()).toContain("Condition 0");
  expect(app.texts()).toContain("Else 0");
  await app.press("id:bump");
  expect(app.texts()).toContain("Popover odd");
  expect(app.texts()).not.toContain("Popover even");
  expect(app.texts()).toContain("Condition 1");
  expect(app.texts()).toContain("Else 1");
  // Its own binding changes; the child is not made again.
  expect(app.texts()).toContain("Made 1, count 1");
  await app.press("id:bump");
  await app.waitFor("Sheet 2");
  expect(app.texts()).toContain("Popover even");
  expect(app.texts()).toContain("Made 1, count 2");
});
