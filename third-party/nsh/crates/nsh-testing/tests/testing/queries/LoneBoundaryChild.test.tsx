import { expect, open, test } from "nsh/test";

test("a lone child follows what its expression reads", async () => {
  const app = await open("./LoneBoundaryChild.tsx", { width: 800, height: 1200 });
  for (const text of ["Boundary 0", "Loading 0", "Provider 0 in x", "Page 0"]) expect(app.texts()).toContain(text);
  await app.press("id:bump");
  for (const text of ["Boundary 1", "Loading 1", "Provider 1 in x", "Page 1"]) expect(app.texts()).toContain(text);
  for (const text of ["Boundary 0", "Loading 0", "Provider 0 in x", "Page 0"]) expect(app.texts()).not.toContain(text);
});

test("a lone component or list is made once", async () => {
  const app = await open("./LoneBoundaryChild.tsx", { width: 800, height: 1200 });
  await app.press("id:bump");
  await app.press("id:add");
  for (const name of ["Boundary", "Loading", "Provider"]) {
    expect(app.texts()).toContain(`${name} made 1 at 0, count 1`);
    expect(app.texts()).toContain(`${name} row a made 1 at 0, count 1`);
    expect(app.texts()).toContain(`${name} row b made 1 at 1, count 1`);
  }
});

test("a lone child that throws when it is read again reaches its own boundary, whose reset reads it again", async () => {
  const app = await open("./LoneBoundaryChild.tsx", { width: 800, height: 1200 });
  for (let i = 0; i < 3; i++) await app.press("id:bump");
  expect(app.texts()).toContain("Caught risky 3");
  expect(app.texts()).not.toContain("Risky 2");
  expect(app.texts()).not.toContain("Outer failed");
  await app.press("id:reset");
  expect(app.texts()).toContain("Risky 4");
  expect(app.texts()).not.toContain("Caught risky 3");
  await app.press("id:bump");
  expect(app.texts()).toContain("Risky 5");
});

test("Loading waits for a lone child read again while it loads, then never shows its fallback again", async () => {
  const app = await open("./LoneBoundaryChild.tsx", { width: 800, height: 1200 });
  expect(app.texts()).toContain("Slow fallback");
  await app.press("id:next");
  expect(app.texts()).toContain("Slow fallback");
  await app.press("id:load");
  await app.waitFor("Slow 1 loaded");
  expect(app.texts()).not.toContain("Slow fallback");
  await app.press("id:next");
  expect(app.texts()).toContain("Slow 2 pending");
  expect(app.texts()).not.toContain("Slow fallback");
  await app.press("id:load");
  await app.waitFor("Slow 2 loaded");
});
