import { expect, open, test } from "nsh/test";

// The app does not build: the file's top level rejects, and no test runs.
const app = await open("./App.tsx");

test("opens", () => {
  expect(app.shows("text:hello")).toBe(true);
});
