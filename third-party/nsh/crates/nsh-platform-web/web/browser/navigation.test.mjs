import test from "node:test";
import assert from "node:assert/strict";
import { createNavigation } from "./navigation.js";

/** Navigation on a plain, synchronous reactive fake: each element records the props set on it. */
function fakeNavigation() {
  const signal = (value) => {
    const read = () => value;
    read.set = (next) => { value = next; };
    read.update = (fn) => { value = fn(value); };
    return read;
  };
  const reactive = {
    signal,
    computed: (fn) => fn,
    effect: (fn) => fn(),
    untracked: (fn) => fn(),
    batch: (fn) => fn(),
    split: (props, keys) => [
      Object.fromEntries(Object.entries(props).filter(([k]) => keys.includes(k))),
      Object.fromEntries(Object.entries(props).filter(([k]) => !keys.includes(k))),
    ],
  };
  const rt = {
    element: (tag) => ({ tag, props: {}, children: [] }),
    spread: (el, props) => Object.assign(el.props, props),
    prop: (el, name, value) => { el.props[name] = value; },
    bindProp: (el, name, read) => { el.props[name] = read(); },
    cond: (when, make) => (when() ? make() : null),
    insert: (el, children) => el.children.push(children),
    each: (list, row) => list().map((value, index) => row(() => value, index)),
  };
  const listeners = new Map();
  const dom = { rt, listen: (el, event, fn) => listeners.set(`${el.tag}:${event}`, fn) };
  const environment = {
    api: { reduceMotion: () => true, windowSize: () => ({ height: 800 }), safeArea: () => ({ top: 0, right: 0, bottom: 0, left: 0 }) },
    insets: { Provider: (p) => p.children },
  };
  return { nav: createNavigation(reactive, dom, environment, {}), listeners };
}

test("only removing an existing page publishes a new stack", () => {
  const { nav } = fakeNavigation();
  const state = nav.createNavStack(["home"]);
  const initial = state.__nshEntries();
  state.pop();
  state.popToRoot();
  state.remove("missing");
  assert.equal(state.__nshEntries(), initial);

  state.push("item");
  state.push("detail");
  state.push("item");
  state.remove("item");
  assert.deepEqual(state.routes(), ["home", "item", "detail"]);
  const remaining = state.__nshEntries();
  state.pop(0);
  assert.equal(state.__nshEntries(), remaining);
  state.popToRoot();
  assert.deepEqual(state.routes(), ["home"]);
});

test("a dialog's backdrop takes the pointer's presses but is no stop of Tab and nothing for assistive technologies", () => {
  const { nav } = fakeNavigation();
  const reasons = [];
  const modal = nav.Dialog({ open: true, backdropClass: "bg-black/50", onOpenChange: (e) => reasons.push(e.reason), children: null })();
  const [backdrop] = modal.children[0];
  assert.equal(backdrop.props.focusable, false);
  assert.equal(backdrop.props.accessibilityElementsHidden, true);
  // A press of the pointer still closes it.
  backdrop.props.onPress();
  assert.deepEqual(reasons, ["backdropPress"]);
  // So does Escape (the platform's close request), on another dialog.
  const escaped = [];
  const other = fakeNavigation();
  other.nav.Dialog({ open: true, backdropClass: "bg-black/50", onOpenChange: (e) => escaped.push(e.reason), children: null })();
  other.listeners.get("modal:onRequestClose")({ reason: "cancel" });
  assert.deepEqual(escaped, ["cancel"]);
});

test("a controlled dialog receives the swipe reason even when native dismissal is disabled", () => {
  const { nav, listeners } = fakeNavigation();
  const attempts = [];
  const dialog = nav.Dialog({ closeOnSwipe: false, onCancel: event => attempts.push(event.reason) });
  dialog();
  listeners.get("modal:onRequestClose")({ reason: "swipe" });
  assert.deepEqual(attempts, ["swipe"]);
  assert.ok(dialog());
});

test("a dialog is a dialog for assistive technologies unless the app gives it another role", () => {
  const { nav } = fakeNavigation();
  assert.equal(nav.Dialog({ open: true, accessibilityLabel: "Search", children: null })().props.role, "dialog");
  assert.equal(nav.Dialog({ open: true, role: "alertdialog", accessibilityLabel: "Delete?", children: null })().props.role, "alertdialog");
});

test("a page in a context provider or a fragment (a list of it) is the stack's page, not a page around it", () => {
  const { nav } = fakeNavigation();
  const state = nav.createNavStack(["a", "b"]);
  const made = [];
  const stack = nav.NavStack({
    state,
    children: (route) => {
      const page = nav.NavPage({ children: null });
      made.push(page);
      // A list of the page, as a provider's or a fragment's children render; "b" behind an accessor, as a provider gives it.
      return route === "a" ? [page] : () => [page];
    },
  });
  const [rows] = stack.children;
  const [a, b] = rows.map((row) => (typeof row === "function" ? row() : row));
  assert.equal(a, made[0]);
  assert.equal(b, made[1]);
});
