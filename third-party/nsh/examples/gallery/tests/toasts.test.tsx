// The Toast demo on a phone (headless runs are touch screens):
// the gallery's `toast()` (`toast.tsx`, on `nsh/base`'s `ToastManager`,
// `ToastStack` and `Toast`) from a button, shown by its `Toaster`; they
// close by themselves, by their action, by their close button and by
// `dismissToast`, and back goes past them to the page; on a phone they are
// capsules across the bottom and a swipe down takes one away (the toast's
// `onDismissRequest`); `updateToast` turns a loading toast
// into its result in place. Then on a desktop: a card in the bottom right
// corner, swiped right, and the pointer on the stack expands it and stops
// the time.
import { beforeEach, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

let app: App;
beforeEach(async () => {
  app = await open("../App.tsx", { clock: {} });
  await app.press("role:button[Toast]");
  await app.waitFor("Copy the link");
});

test("a toast shows, then closes when its time runs out", async () => {
  await app.press("Copy the link");
  await app.waitFor("Copied");
  await app.waitFor("The link is on the clipboard (1)");
  await app.wait(4000);
  expect(app.texts()).toContain("Copied");
  // In 400 ms, 5 s there, out in 200 ms.
  await app.wait(1800);
  expect(app.texts()).not.toContain("Copied");
});

test("an undo restores what was archived, and answers its show", async () => {
  await app.press("label:Archive Lunch on Friday?");
  await app.waitFor("Conversation archived");
  await app.waitFor("label:Archive Lunch on Friday?", { state: "gone" });
  await app.press("Undo");
  // Its exit's time (the gallery's 200 ms) on the test's clock.
  await app.wait(300);
  await app.waitFor("archive Lunch on Friday?: undone");
  await app.waitFor("label:Archive Lunch on Friday?");
  expect(app.texts()).not.toContain("Conversation archived");
});

test("its close button and dismissToast close toasts, and back goes past them to the page", async () => {
  await app.press("label:Archive Invoice for October");
  await app.waitFor("Conversation archived");
  await app.press("label:Dismiss");
  await app.wait(300);
  await app.waitFor("archive Invoice for October: kept");
  await app.press("Copy the link");
  await app.press("Copy the link");
  await app.waitFor("The link is on the clipboard (2)");
  await app.press("Dismiss all");
  await app.wait(300);
  expect(app.texts()).not.toContain("Copied");
  // A toast is not modal: back with one showing leaves the demo's page.
  await app.press("Copy the link");
  await app.waitFor("Copied");
  await app.back();
  await app.waitFor("Copy the link", { state: "gone" });
  await app.waitFor("role:button[Toast]");
});

test("at most three show at once, the older ones waiting", async () => {
  for (let i = 0; i < 4; i++) await app.press("Copy the link");
  await app.waitFor("The link is on the clipboard (4)");
  expect(app.texts()).not.toContain("The link is on the clipboard (1)");
  await app.press("Dismiss all");
  await app.wait(300);
  expect(app.texts()).not.toContain("Copied");
});

test("on a phone, a toast is a capsule across the bottom, above the toolbar", async () => {
  await app.press("Copy the link");
  await app.waitFor("Copied");
  const toast = app.layout("role:alert")!;
  const screen = app.layout("Copy the link")!;
  expect(toast).not.toBeNull();
  expect(screen).not.toBeNull();
  // In the bottom of the window (844 points tall), clear of the bottom
  // toolbar, nearly as wide as the phone's 390 points, 12 points from
  // each side, with fully round ends.
  expect(toast.y).toBeGreaterThan(600);
  expect(toast.y + toast.height).toBeLessThanOrEqual(844 - 64);
  expect(toast.width).toBeGreaterThan(350);
  expect(toast.x).toBeGreaterThanOrEqual(12);
});

test("a swipe down takes a toast away", async () => {
  await app.press("Copy the link");
  await app.waitFor("Copied");
  // Sideways it stays.
  await app.drag("Copied", { x: 120, y: 0 });
  await app.wait(300);
  expect(app.texts()).toContain("Copied");
  await app.drag("Copied", { x: 0, y: 120 });
  await app.wait(300);
  expect(app.texts()).not.toContain("Copied");
});

test("an error's retry becomes a loading toast, then its result", async () => {
  await app.press("Send a message");
  await app.waitFor("Couldn't send the message");
  await app.press("role:button[Retry]");
  // The error leaves (its exit transition on the test's clock), then the
  // loading toast takes its place.
  await app.wait(600);
  await app.waitFor("error toast: Retry");
  await app.waitFor("Sending…");
  await app.wait(1300);
  await app.waitFor("Message sent");
});

test("a loading toast counts its progress, then becomes its result in place", async () => {
  await app.press("Upload 3 photos");
  await app.waitFor("0 of 3");
  await app.wait(750);
  await app.waitFor("1 of 3");
  await app.wait(1700);
  await app.waitFor("3 photos uploaded");
  // Its new time: 4 s, then gone.
  await app.wait(4500);
  expect(app.texts()).not.toContain("3 photos uploaded");
});

test("a failed upload offers a retry, which starts it again", async () => {
  await app.press("role:switch[Fail the last one]");
  await app.press("Upload 3 photos");
  await app.wait(2200);
  await app.waitFor("Upload failed");
  await app.waitFor("2 of 3 uploaded");
  await app.press("Retry");
  await app.wait(300);
  await app.waitFor("upload toast: Retry");
  await app.waitFor("0 of 3");
});

test("on a desktop, a toast is a card in the bottom right corner, swiped right", async () => {
  const desk = await open("../App.tsx", { platform: "macos", clock: {}, width: 1200, height: 800 });
  await desk.press("role:button[Toast]");
  await desk.waitFor("Copy the link");
  await desk.press("Copy the link");
  await desk.waitFor("Copied");
  const toast = desk.layout("role:alert")!;
  expect(toast.width).toBeLessThanOrEqual(340);
  expect(toast.x + toast.width).toBeGreaterThan(1100);
  expect(toast.y).toBeGreaterThan(600);
  await desk.drag("Copied", { x: 120, y: 0 });
  await desk.wait(300);
  expect(desk.texts()).not.toContain("Copied");
});

test("on a desktop, the pointer on a toast stops its time", async () => {
  const desk = await open("../App.tsx", { platform: "macos", clock: {} });
  await desk.press("role:button[Toast]");
  await desk.waitFor("Copy the link");
  await desk.press("Copy the link");
  await desk.waitFor("Copied");
  await desk.hover("Copied");
  await desk.wait(8000);
  expect(desk.texts()).toContain("Copied");
  await desk.hover("Copy the link");
  await desk.wait(5600);
  expect(desk.texts()).not.toContain("Copied");
});
