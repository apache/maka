import { expect, open, test } from "nsh/test";

test("onItemPress reports each press with its clicks, the selected row too", async () => {
  const app = await open("./App.tsx", { platform: "macos", clock: {} });
  await app.waitFor("role:treeitem[lib.rs]");

  await app.press("role:treeitem[lib.rs]");
  await app.waitFor("text:log:select=src/lib.rs press=src/lib.rs:1 open=src/lib.rs");

  // Pressing the selected file again opens it again.
  await app.wait(600);
  await app.press("role:treeitem[lib.rs]");
  await app.waitFor(
    "text:log:select=src/lib.rs press=src/lib.rs:1 open=src/lib.rs press=src/lib.rs:1 open=src/lib.rs",
  );

  // A double press: one click, then two clicks and `onAction`.
  await app.wait(600);
  await app.press("role:treeitem[README.md]");
  await app.press("role:treeitem[README.md]");
  await app.wait(50);
  expect(
    app.shows(
      "text:log:select=src/lib.rs press=src/lib.rs:1 open=src/lib.rs press=src/lib.rs:1 open=src/lib.rs select=README.md press=README.md:1 open=README.md press=README.md:2 action=README.md",
    ),
  ).toBe(true);
});

test("folders report presses, the keys and disabled items do not", async () => {
  const app = await open("./App.tsx", { platform: "macos", clock: {} });
  await app.waitFor("role:treeitem[lib.rs]");

  await app.press("role:treeitem[lazy]");
  await app.waitFor("text:expanded:src,lazy");
  await app.waitFor("text:log:select=lazy press=lazy:1");

  let disabledThrew = false;
  try {
    await app.press("role:treeitem[locked.md]");
  } catch {
    disabledThrew = true;
  }
  expect(disabledThrew).toBe(true);

  // The arrows select, Return acts: neither is a press.
  await app.keyboard.press("down");
  await app.waitFor("text:selected:README.md");
  await app.keyboard.press("enter");
  await app.waitFor("text:log:select=lazy press=lazy:1 select=README.md action=README.md");
});
