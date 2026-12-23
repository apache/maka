import { open, test } from "nsh/test";

test("generic HashMap and BTreeMap values round-trip across native bridge", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:Counts 2,10,a,b|a=1,b=2");
  await app.waitFor("text:Bytes true:97,44,98:0");
  await app.press("id:check-error");
  await app.waitFor("text:/`bad`/");
});
