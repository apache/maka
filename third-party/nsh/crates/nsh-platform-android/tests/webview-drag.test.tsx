// Run with --target android: `scrollable={false}` stops the page's viewport scrolling, not the touches it hears.
import { expect, open, test } from "nsh/test";

test("a drag over a web view that does not scroll reaches the page, which stays put", async () => {
  const app = await open("./WebViewDrag.tsx");
  await app.waitFor("text:fixed ready");
  await app.drag("id:fixed", { x: 0, y: -200 });
  await app.waitFor("text:fixed moved unscrolled");
});

test("a drag over a web view that scrolls scrolls its page", async () => {
  const app = await open("./WebViewDrag.tsx");
  await app.waitFor("text:scrolling ready");
  await app.drag("id:scrolling", { x: 0, y: -200 });
  await app.waitFor("text:scrolling moved scrolled");
});

// Inside a Scroll, as on iOS: the Scroll takes a drag the page leaves, the page keeps one it claims.
test("a drag over a web view that does not scroll scrolls the Scroll around it", async () => {
  const app = await open("./WebViewDragInScroll.tsx");
  await app.waitFor("text:plain ready");
  await app.drag("id:plain", { x: 0, y: -150 });
  await app.waitFor("text:outer moved");
  await app.waitFor("text:plain cancelled");
});

test("a drag over a scroll area in a web view that does not scroll scrolls the area, not the Scroll", async () => {
  const app = await open("./WebViewDragInScroll.tsx");
  await app.waitFor("text:inner ready");
  await app.drag("id:inner", { x: 0, y: -150 });
  // While the area scrolls, Chromium sends the page few of the moves.
  await app.waitFor("text:/^inner kept (few|many) scrolled$/");
  expect(app.texts()).toContain("outer still");
});

test("a drag over a web view that does not scroll and runs no scripts scrolls the Scroll around it", async () => {
  const app = await open("./WebViewDragInScroll.tsx");
  await app.waitFor("text:untouchable ready");
  await app.drag("id:scriptless", { x: 0, y: -150 });
  await app.waitFor("text:outer moved");
});

test("a page that cancels its touches keeps the drag inside a Scroll", async () => {
  const app = await open("./WebViewDragInScroll.tsx");
  await app.waitFor("text:prevented ready");
  await app.drag("id:prevented", { x: 0, y: -150 });
  await app.waitFor("text:prevented kept many");
  expect(app.texts()).toContain("outer still");
});

test("a page with touch-action: none keeps the drag inside a Scroll", async () => {
  const app = await open("./WebViewDragInScroll.tsx");
  await app.waitFor("text:untouchable ready");
  await app.drag("id:untouchable", { x: 0, y: -150 });
  await app.waitFor("text:untouchable kept many");
  expect(app.texts()).toContain("outer still");
});
