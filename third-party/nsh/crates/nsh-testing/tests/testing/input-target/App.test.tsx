import { expect, open, test } from "nsh/test";

test("Editor value is its complete document", async () => {
  const app = await open("./App.tsx");
  expect(app.value("ed")).toBe("Hallo\nworld");
  await app.type("ed", "A");
  expect(app.value("ed")).toBe("AHallo\nworld");
  await app.press("Update document");
  expect(app.value("ed")).toBe("external\nupdate");
});

test("typing a shared prefix after clearing the Editor keeps the whole input", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.type("ed", "x");
  for (const text of ["ab ", "ab cd", "ab cd🙂"]) {
    await app.keyboard.press("mod+a");
    await app.keyboard.press("backspace");
    expect(app.value("ed")).toBe("");
    await app.type("ed", text);
    expect(app.value("ed")).toBe(text);
  }
  await app.keyboard.press("end");
  await app.keyboard.press("shift+left");
  await app.keyboard.press("backspace");
  expect(app.value("ed")).toBe("ab cd");
});

test("clear empties the Editor's whole document", async () => {
  for (const platform of ["macos", "linux"]) {
    const app = await open("./App.tsx", { platform });
    await app.clear("ed");
    expect(app.value("ed")).toBe("");
    await app.type("ed", "ab ");
    expect(app.value("ed")).toBe("ab ");
    await app.clear("ed");
    expect(app.value("ed")).toBe("");
    await app.press("Update document");
    await app.clear("ed");
    expect(app.value("ed")).toBe("");
  }
});

test("clear empties a plain Input", async () => {
  const app = await open("./App.tsx");
  await app.clear("over");
  expect(app.value("over")).toBe("");
  await app.type("over", "abc");
  await app.clear("over");
  expect(app.value("over")).toBe("");
  expect(app.texts()).toContain("under=U over=");
});

test("covered input steps never edit the input above", async () => {
  const app = await open("./App.tsx");
  // Headless can address the input directly; native targets must reject
  // a pointer that would land in another input.
  for (const step of [() => app.clear("under"), () => app.type("under", "X")]) {
    try { await step(); }
    catch (error) { expect(error).toMatchObject({ code: "ERR_NSH_TEST_COVERED" }); }
    expect(app.value("over")).toBe("O");
  }
});

for (const platform of ["ios", "android"] as const) {
  test(`software edits preserve the input modality on ${platform}`, async () => {
    const app = await open("./Keyboard.tsx", { platform, keyboardHeight: 336 });
    await app.type("field", "hello");
    expect(app.texts()).toContain("Input: none");
    expect(app.value("field")).toBe("hello");

    await app.press("id:touch");
    await app.clear("field");
    expect(app.value("field")).toBe("");
    expect(app.texts()).toContain("Shortcuts: 0");
    expect(app.texts()).toContain("Input: pointer");
    await app.type("field", "again");
    expect(app.texts()).toContain("Input: pointer");
    await app.submit("field");
    expect(app.texts()).toContain("Input: pointer");
    expect(app.texts()).toContain("Submits: 1");
    expect(app.texts()).toContain("Focus: 1 / 1");
    expect(app.texts()).toContain("Height: 336");

    await app.type("field", "a");
    expect(app.texts()).toContain("Focus: 2 / 1");
    await app.keyboard.press("mod+a");
    expect(app.texts()).toContain("Shortcuts: 1");
    expect(app.texts()).toContain("Input: pointer");
    await app.keyboard.press("a");
    expect(app.texts()).toContain("Input: keyboard");
    await app.type("field", "b");
    await app.clear("field");
    await app.submit("field");
    expect(app.texts()).toContain("Input: keyboard");
    expect(app.texts()).toContain("Shortcuts: 1");

    await app.press("id:touch");
    await app.type("field", "c");
    await app.keyboard.press("enter");
    expect(app.texts()).toContain("Input: keyboard");
    expect(app.texts()).toContain("Submits: 3");
  });
}

test("only a raised keyboard changes how text steps enter keys", async () => {
  const app = await open("./App.tsx", { platform: "ios" });
  for (const height of [0, 250, 0]) {
    for (const edit of [() => app.type("over", "a"), () => app.clear("over"), () => app.submit("over")]) {
      await app.press("Update document");
      await app.setKeyboardHeight(height);
      expect(app.texts()).toContain("Input: pointer");
      await edit();
      expect(app.texts()).toContain(height ? "Input: pointer" : "Input: keyboard");
    }
  }
});

test("software clear empties the Editor document even without an edit menu", async () => {
  const app = await open("./App.tsx", { platform: "ios", keyboardHeight: 250 });
  await app.clear("ed");
  expect(app.value("ed")).toBe("");
  await app.type("ed", "typed");
  await app.press("Update document");
  expect(app.value("ed")).toBe("external\nupdate");
  await app.clear("ed");
  expect(app.value("ed")).toBe("");
  expect(app.texts()).toContain("Input: pointer");
});
