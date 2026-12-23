// A drag on a view inside a sheet that keeps its touches (a blocking JS
// responder) leaves the sheet where it is: the sheet's pan does not start, or
// is cancelled if it started before the grant came back. A drag on the rest of
// the sheet still swipes it closed.
import { expect, open, test } from "nsh/test";

test("a drag on a blocking responder inside leaves the sheet open", async () => {
  const app = await open("./App.tsx", { width: 400, height: 800 });
  await app.waitFor("id:index");
  await app.wait(450);
  await app.drag("id:index", { x: 0, y: 200 });
  await app.wait(600);
  expect(app.shows("text:closes:0")).toBe(true);
  expect(app.shows("Sheet body")).toBe(true);
});

test("a drag on the sheet's body still swipes it closed", async () => {
  const app = await open("./App.tsx", { width: 400, height: 800 });
  await app.waitFor("id:body");
  await app.wait(450);
  await app.drag("id:body", { x: 0, y: 300 });
  await app.waitFor("text:closes:1");
});

test("a blocking responder under one finger leaves another finger's pan elsewhere going", async () => {
  const app = await open("./Fingers.tsx", { width: 400, height: 800 });
  await app.press("Down");
  await app.waitFor("text:grants:1");
  await app.wait(200);
  await app.press("Up");
  await app.waitFor("text:end:ended:80");
});
