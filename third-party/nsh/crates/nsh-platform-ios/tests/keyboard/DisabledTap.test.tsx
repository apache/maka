// Run with --target ios: a tap on a disabled input, itself or by the view
// around it, gives it no focus and leaves its caret where it was. The core
// would take the focus off again, but the app would hear both (#7857).
import { expect, open, test } from "nsh/test";

for (const name of ["single", "multi", "region"]) {
  test(`a tap on the disabled ${name} input moves no focus`, async () => {
    const app = await open("./DisabledTap.tsx");
    await app.type(`id:${name}`, "xab");
    await app.press(`id:${name}-off`);
    await app.waitFor(`text:${name} off 1 "xab"`);
    // By a drag: a press by the id is refused, as the input is disabled.
    await app.drag(`id:${name}-region`, { x: 2, y: 0 });
    await app.wait(500);
    expect(app.texts()).toContain(`${name} off 1 "xab"`);
    // Enabled and focused in one update, it takes the focus.
    await app.press(`id:${name}-again`);
    await app.waitFor(`text:${name} on 2 "xab"`);
    await app.keyboard.press("z");
    await app.waitFor(`text:${name} on 2 "xabz"`);
  });
}

for (const name of ["before", "after"]) {
  test(`autoFocus works in a view enabled ${name} the input is made, in one update`, async () => {
    const app = await open("./DisabledTap.tsx");
    await app.press(`id:${name}`);
    await app.waitFor(`text:${name} 1`);
  });
}

test("accessibilityState alone keeps no focus away", async () => {
  const app = await open("./DisabledTap.tsx");
  await app.drag("id:said", { x: 2, y: 0 });
  await app.wait(500);
  await app.keyboard.press("x");
  await app.waitFor('text:said "x"');
});

test("an input in a dialog written in a disabled view takes the focus", async () => {
  const app = await open("./DisabledTap.tsx");
  await app.press("id:open");
  await app.waitFor("id:in-dialog");
  await app.type("id:in-dialog", "x");
  await app.waitFor('text:dialog "x"');
});
