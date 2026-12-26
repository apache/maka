// `node --test crates/nsh-platform-web/web/browser/back.test.mjs`.
import test from "node:test";
import assert from "node:assert/strict";
import { createBackHandler } from "./back.js";

function setup(owner = null) {
  const commands = [], cleanups = [];
  let press;
  const dom = { rootProp(name, f) { assert.equal(name, "onBackPress"); press = f; }, rootCommand: name => commands.push(name) };
  const exitApp = () => {};
  const back = createBackHandler({ exitApp }, { getOwner: () => owner, cleanup: f => cleanups.push(f) }, dom);
  return { back, commands, cleanups, exitApp, press: () => press };
}

test("the newest listener runs first, and one that handles the press ends it", () => {
  const { back, commands, press, exitApp } = setup();
  assert.equal(back.exitApp, exitApp);
  const heard = [];
  back.on("press", () => { heard.push("old"); });
  const remove = back.on("press", () => { heard.push("new"); return true; });
  press()();
  assert.deepEqual([heard, commands], [["new"], []]);
  // None handles it: back goes on as without listeners.
  remove();
  press()();
  assert.deepEqual([heard, commands], [["new", "old"], ["back"]]);
});

test("the root listens only while a listener is there, and an owner takes its own away", () => {
  const { back, cleanups, press } = setup({});
  back.on("press", () => true);
  assert.equal(typeof press(), "function");
  cleanups[0]();
  assert.equal(press(), undefined);
});

test("events and listeners are checked as on native", () => {
  const { back, press } = setup();
  assert.throws(() => back.on("other", () => {}), /"press" or "progress"/);
  assert.throws(() => back.on("press"), /a function/);
  back.on("progress", () => {});
  assert.equal(press(), undefined);
});
