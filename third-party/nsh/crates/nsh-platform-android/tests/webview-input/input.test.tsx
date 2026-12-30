// Run with --target android: a web view's `sendInput` reaches its page as the user's own touches and keys.
import { type App, expect, open, test } from "nsh/test";

const heard = (app: App) => app.texts().at(-1)!.split(" | ");

/** The app with its page loaded. */
async function loaded(): Promise<App> {
  const app = await open("./App.tsx");
  await app.waitFor("text:/loaded/");
  return app;
}

/** Presses the button named `name`, then waits for the page to say `line`. */
async function gives(app: App, name: string, line: string) {
  await app.press(`id:${name}`);
  await app.waitUntil(() => heard(app).includes(line));
}

test("a click is trusted and activates the page, where its viewport's CSS pixels say", async () => {
  const app = await loaded();
  await app.waitFor("text:available true");
  await gives(app, "click", "click true true");
});

test("a click finds its point on a page at another scale", async () => {
  const app = await loaded();
  await app.press("id:half");
  await app.waitUntil(() => heard(app).filter((l) => l === "loaded").length === 2);
  await gives(app, "click", "click true true");
  await gives(app, "field", "focus i");
});

test("text is typed on the US layout's keys, and what they do not type on none", async () => {
  const app = await loaded();
  await gives(app, "field", "focus i");
  await gives(app, "type", "value i=aB1é中😀!");
  const keys = heard(app).filter((l) => l.startsWith("key "));
  expect(keys).toEqual([
    "key a KeyA true",
    "key B KeyB true",
    "key 1 Digit1 true",
    "key Unidentified none true",
    "key Unidentified none true",
    "key Unidentified none true",
    "key ! Digit1 true",
  ]);
  await gives(app, "back", "value i=aB1é中😀");
});

test("every character of a US keyboard has its key", async () => {
  const app = await loaded();
  await gives(app, "field", "focus i");
  await gives(app, "punctuation", "value i=`~1!2@3#4$5%6^7&8*9(0)-_=+[{]}\\|;:'\",<.>/? zZ");
  expect(heard(app).filter((l) => l.startsWith("key ") && / none /.test(l))).toEqual([]);
});

test("a tab in a text moves the page's focus, and keys reach the page", async () => {
  const app = await loaded();
  await gives(app, "field", "focus i");
  await gives(app, "line", "value j=y");
  expect(heard(app)).toContain("value i=x");
  await gives(app, "enter", "key Enter Enter true");
  await gives(app, "escape", "key Escape Escape true");
});
