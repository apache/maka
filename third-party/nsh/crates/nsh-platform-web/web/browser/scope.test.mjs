import test from "node:test";
import assert from "node:assert/strict";
import { configureAPIs } from "./scope.js";

test("desktop tray and global shortcuts retain their off-platform behavior", async () => {
  const desktop = {};
  const modules = { exports: new Map([["nsh/desktop", desktop]]) };
  configureAPIs({}, modules, {}, () => true, { titleBar: () => ({ height: 0 }) });
  assert.equal(desktop.isAvailable, false);
  desktop.Tray.set({ tooltip: "Gallery", menu: [] });
  desktop.Tray.set(null);
  let pressed = false;
  const registered = desktop.GlobalShortcut.register("ctrl+alt+k", () => { pressed = true; });
  assert.ok(registered instanceof Promise);
  assert.equal(await registered, false);
  desktop.GlobalShortcut.unregister("ctrl+alt+k");
  desktop.GlobalShortcut.unregisterAll();
  assert.equal(pressed, false);
});

test("the window API: there are no windows, and <Window> renders its content", () => {
  const desktop = {};
  const modules = { exports: new Map([["nsh/desktop", desktop]]) };
  const titleBar = () => ({ height: 0, left: 0, right: 0 });
  configureAPIs({}, modules, {}, () => true, { titleBar });
  assert.equal(desktop.isAvailable, false);
  assert.deepEqual(desktop.titleBar(), { height: 0, left: 0, right: 0 });
  assert.deepEqual(desktop.windows(), []);
  assert.equal(desktop.Window.get("main"), null);
  assert.equal(desktop.Window.get("inspector"), null);
  assert.equal(desktop.focusedWindow(), null);
  assert.equal(desktop.windowState(), null);
  assert.deepEqual(desktop.displays(), []);
  assert.throws(() => desktop.currentWindow(), { code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" });
  // `<Window>` is the app's one surface: its content while open.
  assert.equal(desktop.Window({ id: "main", children: "inside" })(), "inside");
  assert.equal(desktop.Window({ id: "main", open: true, children: "inside" })(), "inside");
  assert.equal(desktop.Window({ id: "main", open: false, children: "inside" })(), null);
  assert.equal(desktop.Window({ id: "main", defaultOpen: false, children: "inside" })(), null);
  assert.throws(() => desktop.Window.open(() => null, { id: "inspector" }), { code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" });
});

test("a GPU view is a gpuview with its renderer's name, props and events, and its children", () => {
  const nsh = {};
  const calls = [];
  const rt = {
    element: tag => ({ tag }),
    prop: (node, name, value) => calls.push(["prop", node.tag, name, typeof value === "function" ? "fn" : value]),
    bindProp: (node, name, get) => calls.push(["bind", node.tag, name, get()]),
    spread: (node, props) => calls.push(["spread", node.tag, Object.keys(props)]),
    insert: (node, children) => calls.push(["insert", node.tag, children()]),
  };
  configureAPIs(nsh, { exports: new Map() }, { rt }, () => true, { titleBar: () => ({ height: 0 }) });
  const Pulse = nsh.gpuView("app.pulse", { props: ["period"], events: ["cycle"] });
  const cycles = [];
  const node = Pulse({ period: 2, onCycle: data => cycles.push(data), style: { height: 64 }, children: "Pulses: 0" });
  assert.equal(node.tag, "gpuview");
  assert.deepEqual(calls, [
    ["prop", "gpuview", "component", "app.pulse"],
    ["spread", "gpuview", ["style"]],
    ["bind", "gpuview", "$period", 2],
    ["prop", "gpuview", "onNativeEvent", "fn"],
    ["insert", "gpuview", "Pulses: 0"],
  ]);
});
