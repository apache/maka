import { expect, open, test } from "nsh/test";

// Eight times over, each from an app opened anew at a phone's size, as a
// file of tests opens one in turn: on the web the page that answered one
// wait's clock step by running the engine lost the step.
for (let i = 0; i < 8; i++) {
  test(`a navigation and a focus that land while a wait moves the clock ${i}`, async () => {
    const app = await open("./App.tsx", { clock: {} });
    await app.press("id:go");
    expect(app.shows("text:Pressed")).toBe(true);
    await app.waitFor("text:Page");
    await app.waitFor("text:Focused");
  });
}
