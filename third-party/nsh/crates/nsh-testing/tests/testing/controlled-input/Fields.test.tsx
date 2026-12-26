import { expect, open, test } from "nsh/test";

test("a component's input shows what the app kept of an edit", async () => {
  const app = await open("./Fields.tsx");
  for (const field of ["label:Plain digits", "label:Boxed digits", "label:Grouped digits"]) {
    await app.type(field, "12");
    await app.type(field, "a");
    expect(app.value(field)).toBe("12");
    await app.type(field, "bc");
    expect(app.value(field)).toBe("12");
    await app.type(field, "3");
    expect(app.value(field)).toBe("123");
  }
});

test("a write of another of the component's props leaves the edit", async () => {
  const app = await open("./Fields.tsx");
  await app.type("label:Plain note", "ab");
  await app.type("label:Plain note", "c");
  await app.type("label:Boxed note", "ab");
  await app.type("label:Boxed note", "c");
  await app.waitFor("text:note edits: 6");
  expect(app.value("label:Plain note")).toBe("abc");
  expect(app.value("label:Boxed note")).toBe("abc");
});

test("an edit in a component stays until the app writes the value, however late", async () => {
  const app = await open("./Fields.tsx");
  await app.type("label:Plain late", "ab");
  await app.type("label:Boxed late", "cd");
  await app.wait(100);
  expect(app.value("label:Plain late")).toBe("ab");
  expect(app.value("label:Boxed late")).toBe("cd");
  await app.press("Check");
  await app.waitUntil(() => app.value("label:Plain late") === "" && app.value("label:Boxed late") === "");
});

test("an input that shows a number goes back to it", async () => {
  const app = await open("./Fields.tsx");
  await app.type("label:Seats", "5");
  expect(app.value("label:Seats")).toBe("5");
  await app.type("label:Seats", "x");
  expect(app.value("label:Seats")).toBe("5");
});
