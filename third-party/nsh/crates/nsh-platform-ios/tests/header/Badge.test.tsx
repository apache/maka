// UIKit regression: run this directory with `nsh test --target ios`. A bar
// button keeps working while its badge comes and goes: the same button
// takes the new badge in place and its presses still arrive.
import { open, test } from "nsh/test";

test("a badged bar button stays pressable as its badge changes", async () => {
  const app = await open("./Badge.tsx");
  await app.press("id:bell");
  await app.waitFor("text:Bell presses: 1");
  await app.waitFor("text:Unread: false");
  await app.press("text:Mark unread");
  await app.waitFor("text:Unread: true");
  await app.press("id:bell");
  await app.waitFor("text:Bell presses: 2");
});

test("a text badge follows its count", async () => {
  const app = await open("./Badge.tsx");
  await app.press("id:mail");
  await app.waitFor("text:Mail: 4");
  await app.press("text:Clear mail");
  await app.waitFor("text:Mail: 0");
  await app.press("id:mail");
  await app.waitFor("text:Mail: 1");
});
