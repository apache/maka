import { type App, expect, open, test } from "nsh/test";

/** How the props reach the input. */
const ways = ["call", "member", "rest", "named", "component"];

/** What each input named `name` shows after each of `keys`, typed into it. */
async function typed(app: App, name: string, keys: string) {
  const shown: Record<string, string[]> = {};
  for (const way of ways) {
    const input = `label:${name}, ${way}`;
    shown[way] = [];
    for (const key of keys) {
      await app.type(input, key);
      shown[way].push(app.value(input) ?? "");
    }
  }
  return shown;
}

const each = (shown: string[]) => Object.fromEntries(ways.map((way) => [way, shown]));

for (const props of ["getters", "values"]) {
  test(`an edit stays when another prop of a function's ${props} is written`, async () => {
    const app = await open("./Spreads.tsx");
    expect(await typed(app, `Note of ${props}`, "abc")).toEqual(each(["a", "ab", "abc"]));
  });
}

test("a letter the app rejects goes from an input of a function's getters", async () => {
  const app = await open("./Spreads.tsx");
  expect(await typed(app, "Code of getters", "12a3")).toEqual(each(["1", "12", "12", "123"]));
});

test("and stays, until the text is another one, where the function reads it with the rest", async () => {
  const app = await open("./Spreads.tsx");
  expect(await typed(app, "Code of values", "12a3")).toEqual(each(["1", "12", "12a", "123"]));
});
