// Run with --target android: a mouse (a tablet's, a Chromebook's) hovers views, as on the desktops: the
// views it leaves hear it first, innermost first, then those it enters, outermost first.
import { expect, open, test } from "nsh/test";

test("a mouse entering a view tells it, and moves over it tell it", async () => {
  const app = await open("./MouseHover.tsx");
  await app.hover("id:a");
  await app.waitFor("text:a entered");
  await app.waitFor("text:a moves some");
  expect(app.texts()).toContain("b moves none");
});

test("a mouse moving to another view tells the one it left, then the one it entered", async () => {
  const app = await open("./MouseHover.tsx");
  await app.hover("id:a");
  await app.waitFor("text:a entered");
  await app.hover("id:b");
  await app.waitFor("text:a entered, a left, b entered");
  expect(app.texts()).toContain("b moves some");
});

test("a mouse entering views inside each other tells the outer one first, and leaves it last", async () => {
  const app = await open("./MouseHover.tsx");
  await app.hover("id:inner");
  await app.waitFor("text:a entered, inner entered");
  await app.hover("id:b");
  await app.waitFor("text:a entered, inner entered, inner left, a left, b entered");
});

test("a mouse moving into a view inside another stays over the outer one", async () => {
  const app = await open("./MouseHover.tsx");
  await app.hover("id:a");
  await app.waitFor("text:a entered");
  await app.hover("id:inner");
  await app.waitFor("text:a entered, inner entered");
  await app.hover("id:a");
  await app.waitFor("text:a entered, inner entered, inner left");
});
