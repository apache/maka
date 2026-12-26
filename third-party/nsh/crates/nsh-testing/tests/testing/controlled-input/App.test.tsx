import { expect, open, test } from "nsh/test";

// iOS tells of an edit's caret before its text, Android after it.
for (const platform of ["ios", "android"] as const) {
  test(`an input shows what its handler kept of an edit on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.type("id:digits", "12");
    const runs = app.texts().find((t) => t.startsWith("runs: "))!;
    await app.type("id:digits", "a");
    expect(app.value("id:digits")).toBe("12");
    // Two edits before the app hears of the first.
    await app.type("id:digits", "bc");
    expect(app.value("id:digits")).toBe("12");
    // What was written was what the signal held: nothing else ran.
    expect(app.texts()).toContain(runs);
    await app.type("id:digits", "3");
    expect(app.value("id:digits")).toBe("123");

    await app.type("id:short", "abc");
    await app.type("id:short", "d");
    expect(app.value("id:short")).toBe("abc");
  });
}

test("an edit stays until the app writes the value, however late", async () => {
  const app = await open("./App.tsx");
  await app.type("id:late", "ab");
  await app.wait(100);
  expect(app.value("id:late")).toBe("ab");
  await app.press("Check");
  await app.waitUntil(() => app.value("id:late") === "");
});

test("a value reached through a memo or an object follows a write that leaves it as it was", async () => {
  const app = await open("./App.tsx");
  for (const field of ["id:shown", "id:entry", "id:always"]) {
    await app.type(field, "1");
    await app.type(field, "a");
    expect(app.value(field)).toBe("1");
  }
  for (const field of ["id:same", "id:undone"]) {
    await app.type(field, "c");
    expect(app.value(field)).toBe("ab");
  }
});

test("an input given its value by a wrapper goes back to it, and only for a write of it", async () => {
  const app = await open("./App.tsx");
  await app.type("id:wrapped", "1");
  await app.type("id:wrapped", "a");
  expect(app.value("id:wrapped")).toBe("1");
  await app.type("id:note", "ab");
  expect(app.value("id:note")).toBe("ab");
});

test("a write of the value it had leaves a composition alone, and answers its commit", async () => {
  const app = await open("./App.tsx", { platform: "macos" });
  await app.type("id:pinyin", "12");
  await app.compose("id:pinyin", "ni");
  await app.compose("id:pinyin", "nihao");
  await app.press("Commit");
  // The input method's text went in whole; the app kept none of it.
  await app.waitFor("text:heard: 12nihao");
  expect(app.value("id:pinyin")).toBe("12");
});
