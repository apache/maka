// `app.back()` sends a second Escape only when the first left the field
// without navigating (`nsh test crates/nsh-platform-macos/tests/host/EscapeBack.test.tsx --target macos`).
import { expect, open, test } from "nsh/test";

test("app.back() dismisses only the inner dialog when a closeOnEscape popup has a focused input", async () => {
  const app = await open("./EscapeBack.tsx");
  await app.waitFor("text:/^Real host: (true|false)$/");
  expect(app.shows("Real host: true")).toBe(true);
  await app.press("Open popup");
  await app.waitFor("State: popup=true dialog=true focused=true");
  await app.back();
  await app.waitFor("State: popup=true dialog=false focused=true");
  expect(app.shows("Popup body")).toBe(true);
  await app.back();
  await app.waitFor("State: popup=false dialog=false focused=true");
});

test("app.back() in an ordinary window cancels active composition without blurring the field", async () => {
  const app = await open("./EscapeBack.tsx");
  await app.waitFor("text:/^Real host: (true|false)$/");
  expect(app.shows("Real host: true")).toBe(true);
  await app.type("id:main-input", "hello");
  await app.compose("id:main-input", "pin");
  await app.waitFor("Main: focused=true value=[hello] composing=[pin]");
  await app.back();
  await app.waitFor("Main: focused=true value=[hello] composing=[]");
  await app.back();
  await app.waitFor("Main: focused=false value=[hello] composing=[]");
});

test("one Escape in a dialog's focused field closes the dialog", async () => {
  const app = await open("./EscapeBack.tsx");
  await app.waitFor("text:/^Real host: (true|false)$/");
  expect(app.shows("Real host: true")).toBe(true);
  await app.press("Open form");
  await app.waitFor("Form: open=true focused=true");
  await app.keyboard.press("escape");
  await app.waitFor("text:/^Form: open=false/");
});
