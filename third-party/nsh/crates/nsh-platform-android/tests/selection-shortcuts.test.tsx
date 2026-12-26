// Run with --target android: a hardware keyboard's Ctrl+A and Ctrl+C on selected text.
import { open, test } from "nsh/test";

test("Ctrl+A and Ctrl+C select all of a selectable view and copy it", async () => {
  const app = await open("./SelectionShortcuts.tsx");
  await app.longPress("text:Second");
  await app.waitFor("text:Selected: Second");
  await app.keyboard.press("mod+a");
  await app.waitFor("text:Selected: First / Second");
  await app.keyboard.press("mod+c");
  await app.clear("id:input");
  await app.keyboard.press("mod+v");
  await app.waitUntil(() => app.value("id:input") === "First\nSecond");
});

test("they work on a selectable text", async () => {
  const app = await open("./SelectionShortcuts.tsx");
  await app.longPress("text:Copy this sentence");
  await app.wait(500);
  await app.keyboard.press("mod+a");
  await app.keyboard.press("mod+c");
  await app.clear("id:input");
  await app.keyboard.press("mod+v");
  await app.waitUntil(() => app.value("id:input") === "Copy this sentence");
});
