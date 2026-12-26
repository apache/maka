import { open, test } from "nsh/test";

test("tagged JsObject enums round-trip and enforce exact keys across native bridge", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:Update update:7:false:1");
  await app.waitFor("text:Reset reset");
  await app.waitFor("text:Cell 42:1-9");
  await app.press("id:check-error");
  await app.waitFor("text:/unknown field `extra`/");
});
