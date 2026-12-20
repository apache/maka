import { expect, open, test } from "nsh/test";

test("texts reads the texts on screen, or what each match shows", async () => {
  const app = await open("./Texts.tsx");
  // Without a selector, every text on screen as before: a text keeps an inline
  // view's placeholder (U+FFFC) and the inline view's text comes after it.
  const all = app.texts();
  expect(all).toEqual([
    "Alpha", "Beta", "Gamma", "See bold and more here", "a￼c", "b",
    "Shown", "ac", "In", "  padded  ", "Body", "Name",
  ]);
  // One per match, in count's order; a match showing no text reads "".
  expect(app.count("id:row")).toBe(3);
  expect(app.texts("id:row")).toEqual(["AlphaBeta", "Gamma", ""]);
  expect(app.texts("id:nothing")).toEqual([]);
  // Nested texts and a span that takes presses are in their text's characters.
  expect(app.texts("id:paragraph")).toEqual(["See bold and more here"]);
  expect(app.texts("text:more")).toEqual(["more"]);
  // An inline view's text stands where it is in the text.
  expect(app.texts("id:inline")).toEqual(["abc"]);
  // What texts() lists inside a match, joined with nothing between: what does
  // not show is left out (a hidden view, a hidden run, what is clipped away).
  expect(app.texts("id:box")).toEqual([all.slice(6, 8).join("")]);
  expect(app.texts("id:box")).toEqual(["Shownac"]);
  expect(app.texts("id:clip")).toEqual(["In"]);
  // Nothing is trimmed, and a label is no text.
  expect(app.texts("id:spaced")).toEqual(["  padded  "]);
  expect(app.texts("id:labelled")).toEqual(["Body"]);
  // An input's text is its value, not text.
  expect(app.texts("id:form")).toEqual(["Name"]);
  expect(app.value("id:field")).toBe("typed");
});
