// `compose` and `keyboard.down` / `up` on the real Windows host
// (`nsh test crates/nsh-platform-windows/tests/host-input/Input.test.tsx --target windows`).
import { expect, open, test } from "nsh/test";

const desktop = { width: 500, height: 560, platform: "windows" } as const;

test("a composition shows without changing the value, and Enter commits it without submitting", async () => {
  const app = await open("./App.tsx", desktop);
  await app.type("id:field", "hello ");
  await app.waitFor("text:Value [hello ]");
  await app.compose("id:field", "ni");
  await app.waitFor("text:Composing [ni]");
  expect(app.shows("text:Value [hello ]")).toBe(true);
  await app.compose("id:field", "你");
  await app.waitFor("text:Composing [你]");
  expect(app.shows("text:Value [hello ]")).toBe(true);
  await app.keyboard.press("enter");
  await app.waitFor("text:Composing []");
  await app.waitFor("text:Value [hello 你]");
  expect(app.shows("text:Submitted [none]")).toBe(true);
  // With nothing composed, Enter submits.
  await app.keyboard.press("enter");
  await app.waitFor("text:Submitted [hello 你]");
});

test("an empty composition ends it with nothing committed", async () => {
  const app = await open("./App.tsx", desktop);
  await app.type("id:field", "ab");
  await app.compose("id:field", "pin");
  await app.waitFor("text:Composing [pin]");
  await app.compose("id:field", "");
  await app.waitFor("text:Composing []");
  expect(app.shows("text:Value [ab]")).toBe(true);
  await app.type("id:field", "c");
  await app.waitFor("text:Value [abc]");
});

test("Escape drops the composition", async () => {
  const app = await open("./App.tsx", desktop);
  await app.type("id:field", "ab");
  await app.compose("id:field", "pin");
  await app.waitFor("text:Composing [pin]");
  await app.keyboard.press("escape");
  await app.waitFor("text:Composing []");
  expect(app.shows("text:Value [ab]")).toBe(true);
});

test("held keys go with the click", async () => {
  const app = await open("./App.tsx", desktop);
  await app.keyboard.down("ctrl");
  await app.press("id:row");
  await app.keyboard.up("ctrl");
  await app.waitFor("text:Pressed [control=true shift=false alt=false]");
  await app.keyboard.down("shift");
  await app.press("id:row");
  await app.keyboard.up("shift");
  await app.waitFor("text:Pressed [control=false shift=true alt=false]");
  await app.press("id:row");
  await app.waitFor("text:Pressed [control=false shift=false alt=false]");
});

test("maxLength keeps an active composition whole and clips on commit", async () => {
  const app = await open("./App.tsx", desktop);
  await app.compose("id:limited", "nihao");
  await app.waitFor("text:Limited Composing [nihao]");
  expect(app.shows("text:Limited Value []")).toBe(true);
  await app.compose("id:limited", "你好");
  await app.waitFor("text:Limited Composing [你好]");
  expect(app.shows("text:Limited Value []")).toBe(true);
  await app.keyboard.press("enter");
  await app.waitFor("text:Limited Composing []");
  await app.waitFor("text:Limited Value [你好]");

  await app.compose("id:limited", "mama");
  await app.waitFor("text:Limited Composing [mama]");
  expect(app.shows("text:Limited Value [你好]")).toBe(true);
  await app.compose("id:limited", "妈妈");
  await app.waitFor("text:Limited Composing [妈妈]");
  expect(app.shows("text:Limited Value [你好]")).toBe(true);
  await app.keyboard.press("enter");
  await app.waitFor("text:Limited Composing []");
  await app.waitFor("text:Limited Value [你好妈]");

  await app.compose("id:limited-area", "nihao");
  await app.waitFor("text:Limited Area Composing [nihao]");
  expect(app.shows("text:Limited Area Value []")).toBe(true);
  await app.keyboard.press("enter");
  await app.waitFor("text:Limited Area Composing []");
  await app.waitFor("text:Limited Area Value [nih]");
});
