// Run with --target android: a field that is disabled while it has the focus, or whose surrounding view is, gives the
// focus up (#7828), as on Linux and Windows. It kept it, and what the user typed next still went into it.
import { expect, open, test } from "nsh/test";

for (const name of ["line", "area", "inside"]) {
  test(`a focused field takes no more text once it is disabled: ${name}`, async () => {
    const app = await open("./DisabledFocus.tsx");
    await app.type(`id:${name}`, "ax");
    await app.waitFor(`text:off:${name}`);
    await app.wait(300);
    await app.keyboard.press("b");
    await app.wait(300);
    expect(app.value(`id:${name}`)).toBe("ax");
    expect(app.shows(`text:log: +${name} -${name}`)).toBe(true);
    // Nor does a tap give the focus back. By a drag: a press by the id is refused, as the field is disabled.
    await app.drag(`id:${name}`, { x: 2, y: 0 });
    await app.wait(500);
    expect(app.shows(`text:log: +${name} -${name}`)).toBe(true);
  });
}

test("a field focused as another is disabled keeps the focus", async () => {
  const app = await open("./DisabledFocus.tsx");
  await app.type("id:first", "ax");
  await app.waitFor("text:off:first");
  await app.wait(300);
  await app.keyboard.press("b");
  await app.wait(300);
  expect([app.value("id:first"), app.value("id:second")]).toEqual(["ax", "b"]);
  expect(app.shows("text:log: +first -first +second")).toBe(true);
});

test("a disabled field takes no focus from autoFocus or focus()", async () => {
  const app = await open("./DisabledFocus.tsx");
  await app.wait(500);
  await app.press("id:ask");
  await app.wait(500);
  expect(app.shows("text:/^log:$/")).toBe(true);
});

test("a field that only accessibilityState calls disabled takes the focus", async () => {
  const app = await open("./DisabledFocus.tsx");
  await app.press("id:ask-said");
  await app.waitFor("text:log: +said");
  await app.keyboard.press("b");
  await app.wait(300);
  expect(app.value("id:said")).toBe("b");
});
