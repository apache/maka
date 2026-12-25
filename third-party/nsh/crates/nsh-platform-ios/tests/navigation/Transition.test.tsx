// UIKit regression: run this directory with `nsh test --target ios`.
// `StackDelegate::tell_transition` reads the transition off what
// `navigationController:willShowViewController:` sees, which differs for a
// change by code (a pop, a replace: `reconcile` tells it), one without UIKit's
// animation (fade, shared: no transition coordinator) and a swipe the user
// lets go (UIKit calls it again, cancelled). A pop the user makes (the back
// button, a swipe carried through) ends before the page is dismissed: the app
// removes the page then, and an end after that would reach no page.
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

async function push(app: App, animation: string) {
  await app.press(`text:Open ${animation}`);
  await app.waitFor("text:depth:2");
  await app.waitFor("text:detail:start:false,end:false");
}

test("a pop by code tells the page that leaves, not the one below", async () => {
  const app = await open("./Transition.tsx");
  await push(app, "default");
  await app.wait(400);
  await app.press("text:Pop");
  await app.waitFor("text:depth:1");
  await app.waitFor("text:detail:start:false,end:false,start:true,end:true");
  expect(app.shows("text:root:")).toBe(true);
});

// The fade runs 0.25 s; the hero of the `shared` page moves for 0.6 s.
for (const [animation, after] of [["fade", "after-fade"], ["shared", "after-hero"]]) {
  test(`a ${animation} page hears its transition end once the motion is over`, async () => {
    const app = await open("./Transition.tsx");
    await push(app, animation);
    // Sent with the start, the end would come after no time at all.
    expect(app.shows(`text:ended:${after}`)).toBe(true);
    await app.wait(400);
    await app.press("text:Pop");
    await app.waitFor("text:depth:1");
    await app.waitFor("text:detail:start:false,end:false,start:true,end:true");
    expect(app.shows(`text:ended:${after}`)).toBe(true);
    expect(app.shows("text:root:")).toBe(true);
  });
}

for (const animation of ["default", "fade"]) {
  test(`a ${animation} page popped before its motion is over hears its first end before the second start`, async () => {
    const app = await open("./Transition.tsx");
    await app.press(`text:Glance ${animation}`);
    const heard = "text:detail:start:false,end:false,start:true,end:true";
    await app.waitFor(heard);
    await app.wait(800);
    expect(app.shows(heard)).toBe(true);
    expect(app.shows("text:depth:1")).toBe(true);
    expect(app.shows("text:root:")).toBe(true);
  });
}

for (const [from, to] of [["default", "fade"], ["fade", "default"]]) {
  test(`a ${to} page that replaces another hears itself come in`, async () => {
    const app = await open("./Transition.tsx");
    await push(app, from);
    await app.wait(800);
    await app.press("text:Replace");
    await app.waitFor("text:detail:start:false,end:false");
    await app.wait(800);
    expect(app.shows("text:detail:start:false,end:false")).toBe(true);
    expect(app.shows("text:depth:2")).toBe(true);
    expect(app.shows("text:root:")).toBe(true);
  });
}

// The push's own start and end come first: a gesture does not clear the log.
const pushed = "detail:start:false,end:false";

test("a back swipe let go short of halfway tells only its cancel", async () => {
  const app = await open("./Transition.tsx");
  await push(app, "default");
  await app.wait(800);
  await app.dragAndHold("id:edge", { x: 60, y: 0 });
  try {
    await app.waitFor(`text:${pushed},start:true`);
  } finally {
    await app.drop();
  }
  await app.waitFor(`text:${pushed},start:true,cancel:true`);
  await app.wait(800);
  expect(app.shows(`text:${pushed},start:true,cancel:true`)).toBe(true);
  expect(app.shows("text:depth:2")).toBe(true);
  expect(app.shows("text:root:")).toBe(true);
});

test("a back swipe carried through ends the page that leaves before it is dismissed", async () => {
  const app = await open("./Transition.tsx");
  await push(app, "default");
  await app.wait(800);
  await app.drag("id:edge", { x: 300, y: 0 });
  await app.waitFor("text:depth:1");
  await app.waitFor(`text:${pushed},start:true,end:true,dismiss`);
  await app.wait(800);
  expect(app.shows(`text:${pushed},start:true,end:true,dismiss`)).toBe(true);
  expect(app.shows("text:root:")).toBe(true);
});

test("the back button ends the page that leaves before it is dismissed", async () => {
  const app = await open("./Transition.tsx");
  await push(app, "default");
  await app.wait(800);
  await app.back();
  await app.waitFor("text:depth:1");
  await app.waitFor(`text:${pushed},start:true,end:true,dismiss`);
  await app.wait(800);
  expect(app.shows(`text:${pushed},start:true,end:true,dismiss`)).toBe(true);
  expect(app.shows("text:root:")).toBe(true);
});
