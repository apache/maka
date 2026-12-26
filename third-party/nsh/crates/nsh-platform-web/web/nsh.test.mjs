// nsh.js's host channel without a browser or nsh.wasm:
// `node --test crates/nsh-platform-web/web/nsh.test.mjs`. A fake engine
// records what reaches it through the real `call` / `withStrings` path.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("nsh.js", import.meta.url), "utf8");
// `Player` is not exported; the page only gets it from `createPlayer`.
const { Player, PLUGIN_SANDBOX_CSP, buildPluginSandboxSrcdoc, SIDE_STALL_MS, keyCode, elementTag, runtimeSheet, charLength, clipChars, webNetwork, webAccent, imageDensity, inlineUrl, cssFont, cssClass, measureBatch, fillRun, CLASSES } = await import(
  `data:text/javascript,${encodeURIComponent(`${source}\nexport { Player, PLUGIN_SANDBOX_CSP, buildPluginSandboxSrcdoc, SIDE_STALL_MS, keyCode, runtimeSheet, charLength, clipChars, webNetwork, webAccent, imageDensity, inlineUrl, cssFont, cssClass, measureBatch, fillRun, CLASSES };`)}`
);

test("the accent color is the browser's AccentColor in each appearance, none without one", () => {
  const appended = [];
  const doc = {
    documentElement: { append: node => appended.push(node) },
    createElement: () => {
      const node = { style: {}, remove: () => appended.splice(appended.indexOf(node), 1) };
      return node;
    },
  };
  const shades = { light: "rgb(0, 95, 184)", dark: "rgb(96, 205, 255)" };
  const computed = node => ({ color: node.style.color === "AccentColor" ? shades[node.style.colorScheme] : "" });
  assert.deepEqual(webAccent(doc, () => true, computed), { light: "#005FB8", dark: "#60CDFF" });
  // The probe is gone again.
  assert.equal(appended.length, 0);
  assert.equal(webAccent(doc, () => false, computed), null);
  assert.equal(webAccent(undefined, () => true, computed), null);
});

test("the network is the browser's link, none while it is offline", () => {
  const network = (onLine, connection) => webNetwork({ onLine, connection });
  // A desktop browser names no link: online, of an unknown kind.
  assert.deepEqual(network(true, undefined), { kind: "unknown", expensive: false, constrained: false });
  assert.deepEqual(network(false, undefined), { kind: "none", expensive: false, constrained: false });
  assert.deepEqual(network(true, { type: "wifi" }), { kind: "wifi", expensive: false, constrained: false });
  assert.deepEqual(network(true, { type: "ethernet" }), { kind: "wired", expensive: false, constrained: false });
  assert.deepEqual(network(true, { type: "cellular", saveData: true }), {
    kind: "cellular",
    expensive: true,
    constrained: true,
  });
  assert.deepEqual(network(true, { type: "bluetooth" }).kind, "other");
  assert.deepEqual(network(true, { type: "unknown" }).kind, "unknown");
  // Offline wins over the link the connection last named.
  assert.deepEqual(network(false, { type: "wifi" }).kind, "none");
  assert.deepEqual(webNetwork(undefined).kind, "unknown");
});

test("an image's placeholder stays while a source that replaced a fading one loads", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { player } = fakePlayer();
  const classes = () => {
    const names = new Set();
    return {
      add: (name) => names.add(name),
      remove: (name) => names.delete(name),
      contains: (name) => names.has(name),
      toggle: (name, on) => (on ? names.add(name) : names.delete(name)),
    };
  };
  const img = { style: {}, src: "", classList: classes(), removeAttribute() {}, getAttribute() {} };
  const ph = { style: {}, src: "", classList: classes(), removeAttribute() {}, getAttribute() {} };
  const el = { _id: 1, _img: img, _ph: ph, _events: new Set(), classList: classes(), insertBefore() {}, append() {} };
  player.views = new Map([[1, el]]);
  player.op_img([, 1, "https://a.test/1.jpg", "cover", "https://a.test/ph.jpg", 0, 300, ""]);
  player.imageLoaded(el, img);
  t.mock.timers.tick(100);
  player.op_img([, 1, "https://a.test/2.jpg", "cover", "https://a.test/ph.jpg", 0, 300, ""]);
  t.mock.timers.tick(300);
  assert.equal(ph.classList.contains("nsh-hidden"), false, "the placeholder shows while the new source loads");
  player.imageLoaded(el, img);
  t.mock.timers.tick(300);
  assert.equal(ph.classList.contains("nsh-hidden"), true, "the placeholder fades out once the new source has loaded");
});

test("an image stays hidden while empty, loading, replaced, cleared, or failed, and shows once loaded", () => {
  const savedDocument = globalThis.document;
  const savedLocation = globalThis.location;
  const savedSheet = globalThis.CSSStyleSheet;
  class Sheet {
    constructor() { this.cssRules = []; }
    insertRule(text) {
      this.cssRules.push({ text, style: {} });
      return this.cssRules.length - 1;
    }
    replaceSync(text) { this.text = text; }
  }
  const makeEl = (tag) => {
    const names = new Set();
    const listeners = new Map();
    const attrs = new Map();
    return {
      tagName: tag.toUpperCase(),
      style: {},
      children: [],
      get className() { return [...names].join(" "); },
      set className(v) {
        names.clear();
        for (const n of String(v).split(/\s+/).filter(Boolean)) names.add(n);
      },
      classList: {
        add: (...xs) => xs.forEach((n) => names.add(n)),
        remove: (...xs) => xs.forEach((n) => names.delete(n)),
        contains: (n) => names.has(n),
        toggle: (n, on) => ((on ?? !names.has(n)) ? names.add(n) : names.delete(n)),
      },
      addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, []).get(type)).push(fn); },
      dispatch(type) { for (const fn of listeners.get(type) ?? []) fn(); },
      append(...nodes) { this.children.push(...nodes); },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.get(k) ?? null; },
      removeAttribute(k) { attrs.delete(k); if (k === "src") this.src = ""; },
      src: "",
      complete: false,
      naturalWidth: 0,
      naturalHeight: 0,
    };
  };
  globalThis.CSSStyleSheet = Sheet;
  globalThis.document = { createElement: makeEl, adoptedStyleSheets: [], head: { append() {} } };
  globalThis.location = { href: "https://example.test/app/", origin: "https://example.test" };
  try {
    const { player, sent } = fakePlayer();
    player.views = new Map();
    player.op_c(["c", 1, "image"]);
    const el = player.view(1);
    const img = el._img;
    el._events.add("onLoad");
    el._events.add("onError");

    // Created empty: hidden so no browser placeholder frame paints.
    assert.equal(img.classList.contains("nsh-hidden"), true, "hidden when created");

    // Pending load stays hidden across same-source style/mode and tint updates.
    player.op_img([, 1, "https://a.test/1.jpg", "cover", null, 0, 0, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), true, "hidden while loading");
    player.op_img([, 1, "https://a.test/1.jpg", "contain", null, 0, 0, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), true, "stays hidden on same-source prop update while loading");
    player.applyTint(el);
    assert.equal(img.classList.contains("nsh-hidden"), true, "stays hidden on applyTint while loading");

    // Load completes: revealed.
    img.complete = true;
    img.naturalWidth = 100;
    img.naturalHeight = 50;
    img.dispatch("load");
    assert.equal(img.classList.contains("nsh-hidden"), false, "visible once loaded");
    assert.equal(sent.at(-1)[0], "onLoad");

    // Replacing with a new pending source hides it again, and fading in restores visibility and transition.
    img.complete = false;
    img.naturalWidth = 0;
    player.op_img([, 1, "https://a.test/2.jpg", "cover", null, 0, 200, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), true, "hidden again when source changes");
    assert.equal(img.style.opacity, "0");
    img.complete = true;
    img.naturalWidth = 80;
    img.naturalHeight = 40;
    img.dispatch("load");
    assert.equal(img.classList.contains("nsh-hidden"), false, "visible once faded replacement loads");
    assert.equal(img.style.transition, "opacity 200ms linear");
    assert.equal(img.style.opacity, "");

    // Load failure hides it again; subsequent applyTint does not unhide it.
    img.complete = false;
    img.naturalWidth = 0;
    player.op_img([, 1, "https://a.test/fail.jpg", "cover", null, 0, 0, ""]);
    img.dispatch("error");
    assert.equal(img.classList.contains("nsh-hidden"), true, "hidden on error");
    player.applyTint(el);
    assert.equal(img.classList.contains("nsh-hidden"), true, "stays hidden after error");

    // Synchronously cached image (`complete && naturalWidth > 0`) reveals at once without fading.
    const origSetSrc = player.setImageSource.bind(player);
    player.setImageSource = (target, uri, src) => {
      origSetSrc(target, uri, src);
      target.complete = true;
      target.naturalWidth = 64;
      target.naturalHeight = 64;
    };
    player.op_img([, 1, "https://a.test/cached.jpg", "cover", null, 0, 200, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), false, "cached image visible immediately");
    assert.equal(img.style.opacity, "", "cached image skips fade");

    // Complete with zero naturalWidth stays hidden until `load`.
    player.setImageSource = (target, uri, src) => {
      origSetSrc(target, uri, src);
      target.complete = true;
      target.naturalWidth = 0;
    };
    player.op_img([, 1, "https://a.test/broken-sync.jpg", "cover", null, 0, 0, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), true, "complete image with zero naturalWidth stays hidden");

    // Clearing source hides img and ignores late stale `load`/`error` events.
    const beforeClear = sent.length;
    player.op_img([, 1, null, "cover", null, 0, 0, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), true, "hidden when source cleared");
    img.dispatch("load");
    img.dispatch("error");
    assert.equal(img.classList.contains("nsh-hidden"), true, "stale events after clear keep img hidden");
    assert.equal(sent.length, beforeClear, "stale events after clear emit no event");

    // Tinted image stays hidden on load, then reveals only when tint is cleared while loaded.
    player.setImageSource = (target, uri, src) => {
      origSetSrc(target, uri, src);
      target.complete = false;
      target.naturalWidth = 0;
    };
    el._tint = "rgb(255, 0, 0)";
    player.op_img([, 1, "https://a.test/tinted.png", "contain", null, 0, 0, ""]);
    assert.equal(img.classList.contains("nsh-hidden"), true);
    img.complete = true;
    img.naturalWidth = 24;
    img.dispatch("load");
    assert.equal(img.classList.contains("nsh-hidden"), true, "tinted image keeps underlying img hidden after load");
    el._tint = null;
    player.applyTint(el);
    assert.equal(img.classList.contains("nsh-hidden"), false, "clearing tint reveals an already-loaded image");
  } finally {
    globalThis.document = savedDocument;
    globalThis.location = savedLocation;
    globalThis.CSSStyleSheet = savedSheet;
  }
});

/** A player on a fake engine; `sent` holds `[name, payload]` of the events it got. */
function fakePlayer(options = {}) {
  const sent = [];
  const memory = { buffer: new ArrayBuffer(1 << 16) };
  let next = 8;
  const text = (ptr, len) => new TextDecoder().decode(new Uint8Array(memory.buffer, ptr, len));
  const player = Object.create(Player.prototype);
  Object.assign(player, {
    // What the constructor sets that these paths read.
    options: { idiom: "phone", ...options },
    baseURL: "https://example.test/app/",
    assetBase: "https://example.test/app/",
    assets: options.assets,
    data: options.data,
    inlineImages: new Map(),
    heldClasses: new Set(),
    hostEvents: [],
    fileOperations: new Map(),
    requests: new Map(),
    websockets: new Map(),
    environment: () => ({}),
    updateRootClasses() {},
    wasm: {
      memory,
      nsh_alloc(len) {
        const ptr = next;
        next += len;
        return ptr;
      },
      nsh_dealloc() {},
      nsh_stop() {},
      nsh_event(_id, np, nl, pp, pl) {
        sent.push([text(np, nl), JSON.parse(text(pp, pl))]);
        return -1;
      },
    },
  });
  return { player, sent };
}

const started = () => -1;
const failing = () => {
  throw new Error("unreachable");
};
const events = (sent) =>
  sent.filter(([name, p]) => name === "onHost" && p.type === "event").map(([, p]) => p.event);

test("keyboard context menus have no pointer even when Chromium names a mouse", () => {
  const { player } = fakePlayer();
  const el = {
    _id: 2,
    _events: new Set(["onContextMenu"]),
    getBoundingClientRect: () => ({ left: 10, right: 90, top: 20, bottom: 60 }),
  };
  player.viewOf = () => el;
  player.ancestors = () => [el];
  player.point = (at) => [at.clientX, at.clientY];
  let payload;
  player.event = (_, name, value) => { assert.equal(name, "onContextMenu"); payload = value; };
  const saved = globalThis.getComputedStyle;
  globalThis.getComputedStyle = () => ({ direction: "ltr", transform: "none", width: "80px", height: "40px" });
  try {
    for (const [pointerType, button, keyboard] of [
      ["mouse", -1, true],
      ["", -1, true],
      ["", 0, true],
      ["mouse", 2, false],
      [undefined, 2, false],
      ["mouse", 0, false],
    ]) {
      let prevented = false;
      assert.equal(player.contextMenu({
        target: el, pointerType, button, clientX: 40, clientY: 30,
        preventDefault() { prevented = true; },
      }), true);
      assert.equal(prevented, true);
      assert.equal(payload.pointerType, keyboard ? null : "mouse");
      assert.deepEqual(payload.pagePosition, keyboard ? { x: 10, y: 60 } : { x: 40, y: 30 });
    }
  } finally {
    globalThis.getComputedStyle = saved;
  }
});

test("views are drawn as headings and links by their role, else the element they name", () => {
  // Headings: `role="header"`, by level, `h2` without one, levels clamped.
  assert.equal(elementTag({ role: "header", level: 1 }), "h1");
  assert.equal(elementTag({ role: "header" }), "h2");
  assert.equal(elementTag({ role: "header", level: 9 }), "h6");
  // Links: `role="link"` with the `href` `Link` sets; without one, a view.
  assert.equal(elementTag({ role: "link", href: "/notes/q3" }), "a");
  assert.equal(elementTag({ role: "link" }), "div");
  // `web={{ element }}` names the rest, and wins over the role.
  assert.equal(elementTag({ element: "nav" }), "nav");
  assert.equal(elementTag({ role: "header", element: "p" }), "p");
  assert.equal(elementTag({}), "div");
});

test("a textbox role is ARIA's textbox", () => {
  const { player } = fakePlayer();
  const attrs = new Map();
  const el = {
    attrs,
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
  };
  el._props = { role: "textbox" };
  player.updateAria(el);
  assert.equal(el.attrs.get("role"), "textbox");
});

test("a status role is ARIA's status", () => {
  const { player } = fakePlayer();
  const attrs = new Map();
  const el = {
    attrs,
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
  };
  el._props = { role: "status" };
  player.updateAria(el);
  assert.equal(el.attrs.get("role"), "status");
});

test("a text box input is its field, multi-line as ARIA says", () => {
  const { player } = fakePlayer();
  const element = () => {
    const attrs = new Map();
    return {
      attrs,
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
    };
  };
  const el = element();
  const field = element();
  field.tagName = "TEXTAREA";
  el._field = field;
  el._props = { role: "textbox" };
  player.updateAria(el);
  // The field is the text box, never the view around it.
  assert.equal(el.attrs.has("role"), false);
  assert.equal(field.attrs.get("role"), "textbox");
  assert.equal(field.attrs.get("aria-multiline"), "true");

  // A single line input is a text box still, not multi-line.
  field.tagName = "INPUT";
  player.updateAria(el);
  assert.equal(field.attrs.get("role"), "textbox");
  assert.equal(field.attrs.has("aria-multiline"), false);
});

test("links the app shows no menu for keep the browser's context menu", () => {
  const { player } = fakePlayer();
  const link = {
    _id: 4,
    _events: new Set(),
    localName: "a",
    hasAttribute: (name) => name === "href",
    matches: () => false,
  };
  const text = { _id: 6, _events: new Set(), localName: "span", hasAttribute: () => false, matches: () => false };
  player.viewOf = () => text;
  player.ancestors = () => [text, link];
  player.event = failing;
  let prevented = false;
  const e = { target: text, button: 2, pointerType: "mouse", preventDefault() { prevented = true; } };
  // Handled: the listener leaves the event to the browser, which shows its menu.
  assert.equal(player.contextMenu(e), true);
  assert.equal(prevented, false);
  // A link without an href is a view like any other: no menu of the browser's.
  link.hasAttribute = () => false;
  assert.equal(player.contextMenu(e), false);
});

test("a right click keeps the browser menu unless an app view takes it", () => {
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  globalThis.window = new EventTarget();
  globalThis.document = { addEventListener() {}, createElement: fakeElement };
  try {
    const { player } = fakePlayer();
    const root = fakeElement("div");
    const view = fakeElement("div");
    Object.assign(view, {
      _id: 2,
      parentNode: root,
      getBoundingClientRect: () => ({ left: 0, top: 0 }),
    });
    const opened = [];
    player.root = root;
    player.event = (id, name) => opened.push([id, name]);
    player.point = (at) => [at.clientX, at.clientY];
    player.mousePoint = () => [10, 10];
    player.installInput();

    const rightClick = () => {
      const event = new Event("contextmenu", { cancelable: true });
      fire(root, event.type, {
        target: view, button: 2, pointerType: "mouse", clientX: 10, clientY: 10,
        preventDefault: () => event.preventDefault(),
      });
      return event.defaultPrevented;
    };

    assert.equal(rightClick(), false);
    assert.deepEqual(opened, []);
    view._events = new Set(["onContextMenu"]);
    assert.equal(rightClick(), true);
    assert.deepEqual(opened, [[2, "onContextMenu"]]);
  } finally {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

test("maxLength counts characters and cuts between user-perceived characters", () => {
  assert.equal(charLength("a😀𠀀"), 3);
  assert.equal(clipChars("hello", 3), "hel");
  assert.equal(clipChars("hello", 0), "");
  assert.equal(clipChars("a😀b", 2), "a😀");
  assert.equal(clipChars("😀".repeat(3), 2), "😀😀");
  // A letter with its combining accent, an emoji with its skin tone, a
  // family joined by zero-width joiners: whole or not at all.
  assert.equal(clipChars("café", 4), "caf");
  assert.equal(clipChars("ok👍🏽", 3), "ok");
  assert.equal(clipChars("ok👍🏽", 4), "ok👍🏽");
  assert.equal(clipChars("a👨‍👩‍👧b", 5), "a");
});

test("a field's maxlength lets in what fits by characters, an emoji counting once", () => {
  const { player } = fakePlayer();
  const field = {
    tagName: "INPUT",
    value: "",
    classList: { toggle() {} },
    getAttribute: () => null,
    setAttribute() {},
    removeAttribute(name) {
      if (name === "maxlength") delete this.maxLength;
    },
  };
  const el = { _field: field, getAttribute: () => null };
  player.view = () => el;
  player.op_in(["in", 1, { multiline: false, maxLength: 10 }, null]);
  assert.equal(field.maxLength, 10);
  // 800 emoji in a 1500 limit: room for 700 more characters, 1600 + 700 units.
  player.op_in(["in", 1, { multiline: false, maxLength: 1500 }, null]);
  field.value = "😀".repeat(800);
  player.fieldLimit(field);
  assert.equal(field.maxLength, 2300);
  // Before a paste at the end: exactly what fits by characters.
  field.selectionStart = field.selectionEnd = field.value.length;
  const paste = (text) => ({ inputType: "insertFromPaste", data: null, dataTransfer: { getData: () => text } });
  player.beforeInput(field, paste("😀".repeat(800)));
  assert.equal(field.maxLength, 3000, "700 emoji more");
  player.beforeInput(field, paste("ab👍🏽"));
  assert.equal(field.maxLength, 1600 + "ab👍🏽".length);
  // Typing over a selected emoji frees one character's room.
  field.value = "😀".repeat(1500);
  field.selectionStart = 0;
  field.selectionEnd = 2;
  player.beforeInput(field, { inputType: "insertText", data: "ab" });
  assert.equal(field.maxLength, 2998 + 1, "only the a");
  // A composition is held to the room left, one unit per character.
  field.selectionStart = field.selectionEnd = 3000;
  player.beforeInput(field, { inputType: "insertCompositionText", data: "中" });
  assert.equal(field.maxLength, 3000);
  // No maxLength, no limit.
  player.op_in(["in", 1, { multiline: false }, null]);
  assert.equal(field.maxLength, undefined);
});

test("an app replacing a field's text keeps the caret where the user types", () => {
  const { player, sent } = fakePlayer();
  const ranges = [];
  const field = {
    _count: 0,
    _value: "abc",
    selectionStart: 1,
    selectionEnd: 1,
    get value() { return this._value; },
    set value(text) {
      this._value = text;
      this.selectionStart = this.selectionEnd = text.length;
    },
    setSelectionRange(start, end) {
      ranges.push([start, end]);
      this.selectionStart = start;
      this.selectionEnd = end;
    },
    removeAttribute() {},
  };
  const el = { _field: field, _id: 1, _events: new Set(["onSelectionChange"]) };
  player.view = () => el;
  globalThis.document = { activeElement: field };
  try {
    player.op_iv(["iv", 1, "ABC", field._count]);
    assert.equal(field.selectionStart, 1);
    assert.equal(field.selectionEnd, 1);
    assert.deepEqual(sent, [["onSelectionChange", { start: 1, end: 1 }]]);

    field.value = "abc";
    player.op_iv(["iv", 1, "abc-1", field._count]);
    assert.equal(field.selectionStart, 5);
    assert.equal(field.selectionEnd, 5);

    field.value = "abcdef";
    field.selectionStart = field.selectionEnd = 4;
    player.op_iv(["iv", 1, "ab", field._count]);
    assert.equal(field.selectionStart, 2);
    assert.equal(field.selectionEnd, 2);

    field.value = "ab";
    field.selectionStart = field.selectionEnd = 1;
    player.op_iv(["iv", 1, "😀😀", field._count]);
    assert.equal(field.selectionStart, 0);
    assert.equal(field.selectionEnd, 0);

    ranges.length = 0;
    field.value = "abc";
    field.selectionStart = field.selectionEnd = 1;
    document.activeElement = {};
    player.op_iv(["iv", 1, "ABC", field._count]);
    assert.equal(field.selectionStart, 3);
    assert.equal(field.selectionEnd, 3);
    assert.deepEqual(ranges, []);

    const email = {
      _count: 0,
      value: "abc",
      selectionStart: null,
      selectionEnd: null,
      setSelectionRange() { throw new Error("email inputs have no selection"); },
      removeAttribute() {},
    };
    el._field = email;
    document.activeElement = email;
    assert.doesNotThrow(() => player.op_iv(["iv", 1, "ABC", email._count]));
  } finally {
    delete globalThis.document;
  }
});

test("insertText leaves a read-only input as it is and still edits a writable one", () => {
  const { player } = fakePlayer();
  const focused = [];
  const inserted = [];
  const dispatched = [];
  const field = {
    readOnly: true,
    value: "keep",
    selectionStart: 4,
    selectionEnd: 4,
    focus() { focused.push("focus"); },
    setRangeText(...args) {
      inserted.push(args);
      this.value = this.value.slice(0, args[1]) + args[0] + this.value.slice(args[2]);
    },
    dispatchEvent(event) { dispatched.push(event.type); },
  };
  player.view = () => ({ _field: field });
  const savedDocument = globalThis.document;
  globalThis.document = { activeElement: null, execCommand: () => false };
  try {
    player.op_cmd([0, 1, "insertText", "x"]);
    assert.equal(field.value, "keep");
    assert.deepEqual(inserted, []);
    assert.deepEqual(dispatched, []);
    assert.deepEqual(focused, []);

    field.readOnly = false;
    player.op_cmd([0, 1, "insertText", "x"]);
    assert.equal(field.value, "keepx");
    assert.deepEqual(inserted, [["x", 4, 4, "end"]]);
    assert.deepEqual(dispatched, ["input"]);
    assert.deepEqual(focused, ["focus"]);
  } finally {
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

/** The files a `withFiles` table at `table` lists: each one's bytes. */
function filesAt(memory, table, count) {
  const view = new DataView(memory.buffer, table, count * 8);
  return Array.from({ length: count }, (_, i) =>
    [...new Uint8Array(memory.buffer, view.getUint32(i * 8, true), view.getUint32(i * 8 + 4, true))]);
}

/** Records `player`'s allocations and frees as `[ptr, len]`s. */
function trackMemory(player) {
  const allocs = [];
  const frees = [];
  const { nsh_alloc } = player.wasm;
  player.wasm.nsh_alloc = (len) => {
    const ptr = nsh_alloc(len);
    allocs.push([ptr, len]);
    return ptr;
  };
  player.wasm.nsh_dealloc = (ptr, len) => frees.push([ptr, len]);
  return { allocs, frees };
}

test("a pasted file larger than pasteMaxSize is not read, only named", async () => {
  const { player } = fakePlayer();
  const pasted = [];
  player.wasm.nsh_paste = (_id, jp, jl, fp, fl) => {
    const memory = player.wasm.memory;
    pasted.push([JSON.parse(new TextDecoder().decode(new Uint8Array(memory.buffer, jp, jl))), filesAt(memory, fp, fl)]);
    return -1;
  };
  const read = [];
  const file = (name, type, bytes) => ({
    name,
    type,
    size: bytes.length,
    arrayBuffer() {
      read.push(name);
      return Promise.resolve(new Uint8Array(bytes).buffer);
    },
  });
  const el = { _id: 7, _events: new Set(["onPaste"]), _config: { pasteMaxSize: 4 } };
  player.pasted(el, {
    preventDefault() {},
    clipboardData: {
      getData: () => "",
      files: [file("a.png", "image/png", [1, 2, 3, 4]), file("clip.mp4", "video/mp4", [1, 2, 3, 4, 5])],
    },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(read, ["a.png"]);
  assert.deepEqual(pasted, [
    [
      {
        text: "",
        html: "",
        files: [
          { name: "a.png", type: "image/png", size: 4 },
          { name: "clip.mp4", type: "video/mp4", size: 5, read: false },
        ],
        uris: [],
      },
      [[1, 2, 3, 4]],
    ],
  ]);
});

test("a pasted file that cannot be read is left out", async () => {
  const { player } = fakePlayer();
  const pasted = [];
  player.wasm.nsh_paste = (_id, jp, jl, fp, fl) => {
    const { memory } = player.wasm;
    const { text, files } = JSON.parse(new TextDecoder().decode(new Uint8Array(memory.buffer, jp, jl)));
    pasted.push(text, files.map((f) => f.name), filesAt(memory, fp, fl));
    return -1;
  };
  const folder = { name: "folder", type: "", size: 0, arrayBuffer: () => Promise.reject(new Error("a folder")) };
  player.pasted({ _id: 7, _events: new Set(["onPaste"]), _config: {} }, {
    preventDefault() {},
    clipboardData: { getData: (t) => (t === "text/plain" ? "notes" : ""), files: [folder, new File([new Uint8Array([1, 2])], "a.png")] },
  });
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.deepEqual(pasted, ["notes", ["a.png"], [[1, 2]]]);
});

// A file's bytes are one copy in WebAssembly: each file in memory of its
// own that the engine takes over, never joined with the others first nor
// copied again there.
test("pasted and dropped files cross one by one, each taken over by the engine", async () => {
  const { player } = fakePlayer();
  const { allocs, frees } = trackMemory(player);
  const received = [];
  const receive = (jp, jl, fp, fl) => {
    const memory = player.wasm.memory;
    const view = new DataView(memory.buffer, fp, fl * 8);
    received.push({
      info: JSON.parse(new TextDecoder().decode(new Uint8Array(memory.buffer, jp, jl))),
      files: filesAt(memory, fp, fl),
      ptrs: Array.from({ length: fl }, (_, i) => view.getUint32(i * 8, true)),
    });
    return -1;
  };
  player.wasm.nsh_paste = (_id, jp, jl, fp, fl) => receive(jp, jl, fp, fl);
  player.wasm.nsh_file_drop = (_id, _kind, jp, jl, fp, fl) => receive(jp, jl, fp, fl);
  const file = (name, bytes) => ({ name, type: "", size: bytes.length, arrayBuffer: () => Promise.resolve(new Uint8Array(bytes).buffer) });
  player.pasted({ _id: 7, _events: new Set(["onPaste"]), _config: {} }, {
    preventDefault() {},
    clipboardData: { getData: () => "", files: [file("a", [1, 2, 3]), file("b", [4, 5])] },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  player.fileDrop({ _id: 8 }, 1, { files: [] }, [new Uint8Array([6, 7, 8, 9]), new Uint8Array([10])]);
  assert.deepEqual(received.map((r) => r.files), [[[1, 2, 3], [4, 5]], [[6, 7, 8, 9], [10]]]);
  // Each file had an allocation of its own size: none of the joined size.
  const sizes = allocs.map(([, len]) => len);
  for (const len of [3, 2, 4, 1]) assert.ok(sizes.includes(len), `an allocation of ${len}`);
  assert.ok(!sizes.includes(5), "the pasted files are not joined");
  // The engine owns the files' memory: the page frees only the JSON and the table.
  const owned = received.flatMap((r) => r.ptrs);
  assert.equal(frees.filter(([ptr]) => owned.includes(ptr)).length, 0);
  assert.equal(frees.length, 4);
});

test("a view that only highlights files dragged over it hears the drag leave when files are dropped on it", async () => {
  const { player } = fakePlayer();
  const listeners = new Map();
  const root = { parentNode: null, addEventListener: (type, f) => listeners.set(type, f) };
  const target = { _id: 96, _events: new Set(["onFileDragEnter", "onFileDragLeave"]), parentNode: root };
  player.installFileDrop(root);
  player.fileDrop = () => {};
  const heard = [];
  player.event = (id, name) => heard.push([id, name]);
  const dataTransfer = { types: ["Files"], items: [] };
  listeners.get("dragenter")({ target, dataTransfer, preventDefault() {} });
  listeners.get("drop")({ target, dataTransfer, preventDefault() {} });
  assert.deepEqual(heard, [[96, "onFileDragLeave"]]);

  const dropListeners = new Map();
  const dropRoot = { parentNode: null, addEventListener: (type, f) => dropListeners.set(type, f) };
  const receiving = { _id: 97, _events: new Set(["onFileDragEnter", "onFileDragLeave", "onFileDrop"]), parentNode: dropRoot };
  player.installFileDrop(dropRoot);
  player.point = () => [12, 34];
  player.fileDrop = (el, kind) => heard.push([el._id, kind === 1 ? "onFileDrop" : "onFileDragEnter"]);
  heard.length = 0;
  const dropEvent = { target: receiving, dataTransfer: { types: ["Files"], items: [] }, preventDefault() {} };
  dropListeners.get("dragenter")(dropEvent);
  dropListeners.get("drop")(dropEvent);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(heard, [[97, "onFileDragEnter"], [97, "onFileDrop"]]);
});

test("a directory-only file drop keeps the async microtask and current-app guard", async () => {
  const { player } = fakePlayer();
  const listeners = new Map();
  const root = { parentNode: null, addEventListener: (type, fn) => listeners.set(type, fn) };
  const target = { _id: 5, _events: new Set(["onFileDrop"]), parentNode: root };
  player.root = root;
  player.app = 1;
  player.point = () => [12, 34];
  const calls = [];
  player.fileDrop = (el, kind, info, parts) => calls.push({ id: el._id, kind, info, parts });
  player.installFileDrop(root);

  const dirDrop = () => ({
    target,
    preventDefault() {},
    dataTransfer: {
      types: ["Files"],
      items: [{ kind: "file", type: "", webkitGetAsEntry: () => ({ isDirectory: true }) }],
    },
  });

  listeners.get("drop")(dirDrop());
  assert.equal(calls.length, 0);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(calls, [{ id: 5, kind: 1, info: { mimeTypes: [""], x: 12, y: 34, files: [] }, parts: [] }]);

  calls.length = 0;
  listeners.get("drop")(dirDrop());
  player.app = 2;
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(calls.length, 0);
});

test("a picked file's bytes are taken over by the engine and let go by the page", async () => {
  const { player } = fakePlayer();
  const { frees } = trackMemory(player);
  const picked = [];
  player.wasm.nsh_picked_file = (np, nl, tp, tl, bp, bl) => {
    const memory = player.wasm.memory.buffer;
    const text = (ptr, len) => new TextDecoder().decode(new Uint8Array(memory, ptr, len));
    picked.push({ name: text(np, nl), type: text(tp, tl), ptr: bp, bytes: [...new Uint8Array(memory, bp, bl)] });
  };
  player.wasm.nsh_picked_too_large = () => {};
  player.wasm.nsh_picked = () => -1;
  let input;
  const saved = globalThis.document;
  globalThis.document = {
    createElement: () => {
      const handlers = {};
      input = { style: {}, addEventListener: (name, f) => { handlers[name] = f; }, click() {}, remove() {}, fire: (name) => handlers[name]() };
      return input;
    },
  };
  try {
    player.root = { append() {} };
    player.app = 1;
    player.pickFiles(3, 2, "", 1 << 20);
  } finally {
    globalThis.document = saved;
  }
  input.files = [
    { name: "a.bin", type: "application/octet-stream", size: 3, lastModified: 1, arrayBuffer: () => Promise.resolve(new Uint8Array([1, 2, 3]).buffer) },
    { name: "b.txt", type: "text/plain", size: 2, lastModified: 2, arrayBuffer: () => Promise.resolve(new Uint8Array([4, 5]).buffer) },
  ];
  input.fire("change");
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(picked.map(({ name, type, bytes }) => [name, type, bytes]), [
    ["a.bin", "application/octet-stream", [1, 2, 3]],
    ["b.txt", "text/plain", [4, 5]],
  ]);
  // Only the names and types are freed by the page.
  assert.equal(frees.filter(([ptr]) => picked.some((p) => p.ptr === ptr)).length, 0);
  assert.equal(frees.length, 4);
});

test("a picked image is encoded to the compatible format and keeps its name for the core", async () => {
  const saved = [globalThis.createImageBitmap, globalThis.OffscreenCanvas];
  globalThis.createImageBitmap = async () => ({ width: 400, height: 300, close() {} });
  globalThis.OffscreenCanvas = class {
    constructor(width, height) {
      Object.assign(this, { width, height });
    }
    getContext() {
      return { drawImage() {} };
    }
    async convertToBlob({ type }) {
      return new Blob([`${this.width}x${this.height}`], { type });
    }
  };
  try {
    const { player } = fakePlayer();
    const file = (name, type, bytes = [1, 2, 3, 4]) => ({
      name,
      type,
      lastModified: 1,
      arrayBuffer: () => Promise.resolve(new Uint8Array(bytes).buffer),
    });
    const picked = (name, type, maxDimension = 0, quality = -1, current = false, bytes) =>
      player.preparePicked(file(name, type, bytes), maxDimension, quality, current);

    // An AVIF is not compatible: a JPEG, its name left for the core to change.
    const avif = await picked("photo.avif", "image/avif");
    assert.deepEqual([avif.type, avif.name, avif.width, avif.height], ["image/jpeg", "photo.avif", 400, 300]);
    // The app asked for the current format: kept as it is.
    const kept = await picked("photo.avif", "image/avif", 0, -1, true, [5, 6]);
    assert.deepEqual([kept.type, kept.name, kept.width, kept.height], ["image/avif", "photo.avif", 400, 300]);
    assert.deepEqual([...kept.bytes], [5, 6]);
    // A PNG larger than the limit is scaled and stays a PNG.
    const png = await picked("photo.png", "image/png", 100);
    assert.deepEqual([png.type, png.name, png.width, png.height], ["image/png", "photo.png", 100, 75]);
    // A JPEG with a quality is encoded again.
    const jpeg = await picked("photo.jpg", "image/jpeg", 0, 0.5);
    assert.deepEqual([jpeg.type, jpeg.name], ["image/jpeg", "photo.jpg"]);
    // A compatible format with nothing asked is kept.
    const webp = await picked("photo.webp", "image/webp");
    assert.deepEqual([webp.type, webp.name, webp.width, webp.height], ["image/webp", "photo.webp", 400, 300]);
    // A name without an extension is not cut at its last dot.
    const named = await picked("v1.2 draft", "image/jpeg", 0, 0.5);
    assert.deepEqual([named.type, named.name], ["image/jpeg", "v1.2 draft"]);
  } finally {
    globalThis.createImageBitmap = saved[0];
    globalThis.OffscreenCanvas = saved[1];
  }
});

test("a textarea reports its scrolling only while a bar of the app's follows it", () => {
  const { player } = fakePlayer();
  const field = {
    tagName: "TEXTAREA",
    value: "",
    scrollTop: 40,
    clientWidth: 280,
    scrollHeight: 400,
    clientHeight: 90,
    classList: { toggle() {} },
    getAttribute: () => null,
    setAttribute() {},
    removeAttribute() {},
  };
  const el = { _id: 6, _field: field, getAttribute: () => null };
  player.view = () => el;
  const reports = [];
  player.call = (f) => f({ nsh_input_scroll: (...args) => reports.push(args) });
  player.op_in(["in", 6, { multiline: true }, null]);
  assert.deepEqual(reports, [], "nothing follows it");
  player.op_in(["in", 6, { multiline: true, noIndicator: true, reportScroll: true }, null]);
  assert.deepEqual(reports, [[6, 40, 280, 400, 90]]);
  field.scrollTop = 60;
  player.inputScrolled(el, field);
  assert.deepEqual(reports.at(-1), [6, 60, 280, 400, 90]);
  player.op_in(["in", 6, { multiline: true }, null]);
  field.scrollTop = 80;
  player.inputScrolled(el, field);
  assert.equal(reports.length, 2, "no longer followed");
});

test("input autofill hints are set, changed and cleared on both field kinds", () => {
  const { player } = fakePlayer();
  const attrs = new Map();
  const field = {
    classList: { toggle() {} },
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
  };
  const el = { _field: field, getAttribute: () => null };
  player.view = () => el;
  for (const multiline of [false, true]) {
    field.tagName = multiline ? "TEXTAREA" : "INPUT";
    const config = { multiline };
    const update = () => player.op_in(["in", 1, config, null]);
    update();
    assert.equal(attrs.has("autocomplete"), false, "the browser decides by default");
    for (const token of ["username", "current-password", "new-password", "one-time-code", "off"]) {
      config.autoComplete = token;
      update();
      assert.equal(attrs.get("autocomplete"), token);
    }
    delete config.autoComplete;
    update();
    assert.equal(attrs.has("autocomplete"), false, "returning to default clears the hint");
  }
});

test("input autoCorrect sets spellcheck and the autocorrect attribute on both field kinds", () => {
  const { player } = fakePlayer();
  const attrs = new Map();
  const field = {
    classList: { toggle() {} },
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
  };
  const el = { _field: field, getAttribute: () => null };
  player.view = () => el;
  for (const multiline of [false, true]) {
    field.tagName = multiline ? "TEXTAREA" : "INPUT";
    for (const autoCorrect of [true, false, true]) {
      player.op_in(["in", 1, { multiline, autoCorrect }, null]);
      assert.equal(field.spellcheck, autoCorrect);
      assert.equal(attrs.get("autocorrect"), autoCorrect ? "on" : "off");
    }
    // A password shown as plain text is never corrected, whatever autoCorrect says.
    player.op_in(["in", 1, { multiline, autoCorrect: true, autoComplete: "current-password" }, null]);
    assert.equal(field.spellcheck, false);
    assert.equal(attrs.get("autocorrect"), "off");
  }
});

test("an input that turns multiline keeps the user's text, edit count, selection and focus", () => {
  const savedDocument = globalThis.document;
  const { player } = fakePlayer();
  const old = {
    tagName: "INPUT",
    type: "text",
    value: "Half a message",
    selectionStart: 5,
    selectionEnd: 9,
    _known: "Half a message",
    _count: 4,
    remove() {
      this.removed = true;
    },
  };
  const makeField = (tag) => {
    const attrs = new Map();
    return {
      tagName: tag,
      value: "",
      selectionStart: 0,
      selectionEnd: 0,
      _known: "",
      _count: 0,
      focused: false,
      selection: null,
      attrs,
      classList: { add() {}, remove() {}, toggle() {} },
      remove() {},
      focus() {
        this.focused = true;
        globalThis.document.activeElement = this;
      },
      setSelectionRange(start, end) {
        this.selection = [start, end];
      },
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
    };
  };
  let made;
  globalThis.document = {
    activeElement: old,
    createElement: (tag) => (made = makeField(tag)),
  };
  try {
    const attrs = new Map();
    const el = {
      _field: old,
      append() {},
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
    };
    player.view = () => el;
    player.wireInput = () => {};
    player.fieldStop = () => {};
    player.op_in(["in", 1, { multiline: true }, null]);
    assert.equal(made.value, "Half a message");
    assert.equal(made._known, "Half a message");
    assert.equal(made._count, 4);
    assert.equal(made.focused, true);
    assert.deepEqual(made.selection, [5, 9]);
  } finally {
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

test("view and field ARIA write only changed attributes", () => {
  const { player } = fakePlayer();
  const element = () => {
    const attrs = new Map();
    const writes = [];
    return {
      attrs,
      writes,
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute(name, value) {
        writes.push(["set", name, value]);
        attrs.set(name, value);
      },
      removeAttribute(name) {
        writes.push(["remove", name]);
        attrs.delete(name);
      },
    };
  };
  const el = element();
  player.updateAria(el);
  assert.deepEqual(el.writes, []);

  // A label can arrive before the field, which then takes it from the view.
  el._props = { label: "Price" };
  player.updateAria(el);
  assert.deepEqual(el.writes.splice(0), [["set", "aria-label", "Price"]]);
  const field = element();
  el._field = field;
  player.fieldAria(el, field);
  assert.deepEqual(el.writes.splice(0), [["remove", "aria-label"]]);
  assert.deepEqual(field.writes.splice(0), [["set", "aria-label", "Price"]]);

  player.updateAria(el);
  assert.deepEqual(el.writes, []);
  assert.deepEqual(field.writes, []);
  el._props = {};
  player.updateAria(el);
  assert.deepEqual(field.writes.splice(0), [["remove", "aria-label"]]);
  assert.equal(field.attrs.has("aria-label"), false);
  player.updateAria(el);
  assert.deepEqual(el.writes, []);
  assert.deepEqual(field.writes, []);
});

/** What a view says of `aria-pressed` and `aria-selected` as its props change. */
function pressedAndSelected(own = {}) {
  const { player } = fakePlayer();
  const attrs = new Map();
  const el = {
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
    ...own,
  };
  return (props) => {
    el._props = props;
    player.updateAria(el);
    return [attrs.get("aria-pressed") ?? null, attrs.get("aria-selected") ?? null];
  };
}

test("a selected button is aria-pressed, and says it is not once it has been", () => {
  // Every role that is ARIA's button, and a pressable view, a button without one.
  for (const [role, own] of [["button"], ["togglebutton"], ["imagebutton"], ["keyboardkey"], ["none", { _button: true }]]) {
    const aria = pressedAndSelected(own);
    assert.deepEqual(aria({ role }), [null, null], `${role}: never selected, no toggle button`);
    assert.deepEqual(aria({ role, selected: true }), ["true", null], role);
    assert.deepEqual(aria({ role }), ["false", null], role);
    assert.deepEqual(aria({ role, selected: true }), ["true", null], role);
    // What the app says of `pressed` wins.
    assert.deepEqual(aria({ role, selected: true, pressed: "false" }), ["false", null], role);
    assert.deepEqual(aria({ role, pressed: "mixed" }), ["mixed", null], role);
  }
});

test("a role that can be selected keeps aria-selected", () => {
  for (const role of ["tab", "option", "row", "cell", "columnheader", "treeitem", "radio", "link", "none"]) {
    const aria = pressedAndSelected();
    assert.deepEqual(aria({ role, selected: true }), [null, "true"], role);
    assert.deepEqual(aria({ role }), [null, null], role);
  }
  // A view that is a button no more is no toggle button when it is one again.
  const aria = pressedAndSelected();
  assert.deepEqual(aria({ role: "button", selected: true }), ["true", null]);
  assert.deepEqual(aria({ role: "tab", selected: true }), [null, "true"]);
  assert.deepEqual(aria({ role: "button" }), [null, null]);
});

test("a pagination's page is the current one, no toggle button", () => {
  const aria = pressedAndSelected();
  assert.deepEqual(aria({ role: "button", selected: true, current: "page" }), [null, null]);
  assert.deepEqual(aria({ role: "button" }), [null, null]);
});

test("a button that opens something is selected while that is open, no toggle button", () => {
  // A popup's trigger, with and without `expanded`, and a disclosure.
  for (const [shut, open] of [
    [{ hasPopup: true, expanded: false }, { hasPopup: true, expanded: true }],
    [{ hasPopup: true }, { hasPopup: true }],
    [{ expanded: false }, { expanded: true }],
  ]) {
    const aria = pressedAndSelected();
    assert.deepEqual(aria({ role: "button", ...shut }), [null, null]);
    assert.deepEqual(aria({ role: "button", ...open, selected: true }), [null, null]);
    assert.deepEqual(aria({ role: "button", ...shut }), [null, null]);
    const pressed = { role: "button", ...open, selected: true, pressed: "true" };
    assert.deepEqual(aria(pressed), ["true", null], "the app says so");
  }
});

test("an invalid view is aria-invalid, and so is the field of an input", () => {
  const { player } = fakePlayer();
  const element = () => {
    const attrs = new Map();
    return {
      attrs,
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
    };
  };
  const el = { ...element(), _props: { invalid: true } };
  const field = element();
  player.updateAria(el);
  assert.equal(el.attrs.get("aria-invalid"), "true");
  // The field made after the props takes them too: it is what screen readers read.
  field.classList = { toggle() {} };
  field.tagName = "INPUT";
  el._field = field;
  player.view = () => el;
  player.op_in(["in", 1, { multiline: false }, null]);
  assert.equal(field.attrs.get("aria-invalid"), "true");
  el._props.invalid = false;
  player.updateAria(el);
  assert.equal(el.attrs.has("aria-invalid"), false);
  assert.equal(field.attrs.has("aria-invalid"), false);
  el._props.invalid = true;
  player.updateAria(el);
  assert.equal(field.attrs.get("aria-invalid"), "true");
});

for (const multiline of [false, true]) {
  for (const propsFirst of [false, true]) {
    test(`a ${multiline ? "textarea" : "single-line input"} takes its name and description with props ${propsFirst ? "before" : "after"} its field`, () => {
      const { player } = fakePlayer();
      const element = () => {
        const attrs = new Map();
        return {
          attrs, style: {}, classList: { toggle() {} },
          getAttribute: (name) => attrs.get(name) ?? null,
          setAttribute: (name, value) => attrs.set(name, value),
          removeAttribute: (name) => attrs.delete(name),
        };
      };
      const el = { ...element(), _props: {} };
      const field = { ...element(), tagName: multiline ? "TEXTAREA" : "INPUT" };
      player.view = () => el;
      const props = { label: "价格", hint: "Amount in USD", invalid: true };
      const update = (changes) => {
        Object.assign(el._props, changes);
        player.updateAria(el);
      };
      const input = () => {
        el._field = field;
        player.op_in(["in", 2, { multiline }, null]);
      };
      if (propsFirst) {
        update(props);
        assert.equal(el.attrs.get("aria-label"), "价格");
        assert.equal(el.attrs.get("aria-description"), "Amount in USD");
        input();
      } else {
        input();
        update(props);
      }
      const named = (label, hint) => {
        assert.equal(field.attrs.get("aria-label"), label);
        assert.equal(field.attrs.get("aria-description"), hint);
        assert.equal(el.attrs.has("aria-label"), false);
        assert.equal(el.attrs.has("aria-description"), false);
      };
      named("价格", "Amount in USD");
      assert.equal(field.attrs.get("aria-invalid"), "true");
      player.op_al(["al", 2, "Limit price"]);
      update({ hint: "Amount in EUR" });
      named("Limit price", "Amount in EUR");
      player.op_al(["al", 2, null]);
      update({ hint: null, invalid: false });
      named(undefined, undefined);
      assert.equal(field.attrs.has("aria-invalid"), false);

      // Text mount items supply the fallback name, independently of props.
      player.updateRuns = () => true;
      const text = (label) => player.op_t(["t", 2, 0, 0, 0, 0,
        label ? [[0, 0, label, 0, 0]] : [], [], false, null]);
      text("Price");
      named("Price", undefined);
      text("Market price");
      named("Market price", undefined);
      player.op_al(["al", 2, "Explicit price"]);
      text("Latest price");
      named("Explicit price", undefined);
      player.op_al(["al", 2, null]);
      named("Latest price", undefined);
      text("");
      named(undefined, undefined);
      player.op_al(["al", 2, "Price"]);
      update({ hint: "Enter a price" });
      named("Price", "Enter a price");
      player.op_al(["al", 2, ""]);
      update({ hint: "" });
      named(undefined, undefined);
    });
  }
}

test("a text a line limit cut is named by all of it, not by its lines and their ellipsis", () => {
  const { player } = fakePlayer();
  const attrs = new Map();
  const el = {
    attrs, style: {}, classList: { toggle() {} },
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
  };
  player.view = () => el;
  player.updateRuns = () => true;
  const sentence = "The quick brown fox jumps over the lazy dog";
  // Cut to one line: the run is the line left, the label the whole text.
  player.op_t(["t", 2, 0, 0, 0, 0, [[0, 0, "The quick brown f…", 0, 0]], [], false, null, null, [], [], [], sentence]);
  assert.equal(attrs.get("aria-label"), sentence);
  // Cut to nothing but the ellipsis.
  player.op_t(["t", 2, 0, 0, 0, 0, [[0, 0, "…", 0, null]], [], false, null, null, [], [], [], sentence]);
  assert.equal(attrs.get("aria-label"), sentence);
  // Not cut: no label is sent, and the runs name it.
  player.op_t(["t", 2, 0, 0, 0, 0, [[0, 0, "The quick ", 0, 0, null, "\n"], [0, 20, "fox", 0, 10]], [], false, null]);
  assert.equal(attrs.get("aria-label"), "The quick \nfox");
  // A text with a label of its own keeps it: op_t leaves the name alone.
  el._props = { label: "Guards" };
  player.op_t(["t", 2, 0, 0, 0, 0, [[0, 0, "…", 0, null]], [], false, null, null, [], [], [], sentence]);
  assert.equal(attrs.get("aria-label"), "The quick \nfox");
});

test("a run style's font is the font its CSS starts with, as the engine wrote it", () => {
  // A family name is quoted and may hold a `;` or an escaped quote.
  assert.equal(
    cssFont('font:italic 700 13px "A;b", "C\\"D", sans-serif;line-height:18.5px;'),
    'italic 700 13px "A;b", "C\\"D", sans-serif',
  );
  assert.equal(cssFont("font: 400 20px / 23px Arial;"), "400 20px / 23px Arial");
  assert.equal(cssFont("font:400 13px sans-serif"), "400 13px sans-serif");
  assert.equal(cssFont("color:red;font:400 13px sans-serif;"), null);
  assert.equal(cssFont(undefined), null);
});

test("a run of a justified line spreads its spaces, on the page and in a picture of it", () => {
  const { player } = fakePlayer();
  const span = {
    style: {},
    children: [],
    textContent: "a b",
    classList: { contains: (name) => name === "nsh-run" },
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 10, height: 10 }),
  };
  const host = { children: [span] };
  const drawn = [];
  const cx = new Proxy({}, {
    get: (own, name) => name === "measureText" ? () => ({ fontBoundingBoxAscent: 8 })
      : name === "fillText" ? (text) => drawn.push([text, own.wordSpacing]) : () => {},
  });
  const saved = globalThis.getComputedStyle;
  globalThis.getComputedStyle = () => ({
    display: "block", opacity: "1", visibility: "visible", backgroundColor: "transparent", borderTopWidth: "0px",
  });
  player.paintGen = 0;
  player.paintReset = 0;
  try {
    player.placeRun(span, null, 0, 0, null, 7.5);
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
    // The span of a line that is not spread any more.
    player.placeRun(span, null, 0, 0, null);
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
    assert.deepEqual(drawn, [["a b", "7.5px"], ["a b", "0px"]]);
  } finally {
    globalThis.getComputedStyle = saved;
  }
});

test("a batch measures the line baselines its runs need at once, before it changes the page", () => {
  const { player } = fakePlayer();
  player.classPrefix = "nsh-p1-";
  player.metricsCache = new Map();
  player.measure = {
    font: "",
    measureText: () => ({ actualBoundingBoxAscent: 7, fontBoundingBoxAscent: 0, fontBoundingBoxDescent: 0 }),
  };
  Object.assign(player, {
    staleValues: null,
    changedStacks: new Set(),
    removals: [],
    endLayoutAnimation() {},
  });
  const order = [];
  // Every run in a probe: 10 high at its own line height, its baseline at
  // 8; in a line of `height`, half the difference lower.
  player.probeRuns = (lines) => {
    order.push(["probe", lines]);
    return lines.map(([, height]) => (height ? [height, 8 + (height - 10) / 2] : [10, 8]));
  };
  // The class as `op_css` defines it, which `placeRun` reads.
  player.op_css = ([, name, text]) => {
    order.push(["css", name]);
    CLASSES.texts.set(player.styleClass(name), text);
  };
  const placed = [];
  player.op_t = ([, , , , , , runs, styles]) => {
    order.push(["t"]);
    for (const [, , , style, , , , height] of runs) {
      const span = { style: {} };
      player.placeRun(span, player.styleClass(styles[style]), 0, 0, height);
      placed.push(span._lead ?? 0);
    }
  };
  const a = '400 13px "Inter", sans-serif';
  const b = '600 15px "Inter", sans-serif';
  const texts = new Map([
    ["nsh-0000000a", `font:${a};line-height:10px;`],
    ["nsh-p1-i7t0", `font:${b};font-variant-numeric:tabular-nums;line-height:10px;`],
  ]);
  const savedDocument = globalThis.document;
  globalThis.document = { body: {} };
  try {
    // [x, y, text, style, start, parts, after, lineHeight]
    const run = (style, height) => [0, 0, "Hg", style, 0, null, null, height];
    player.apply([
      ["css", "nsh-0000000a", texts.get("nsh-0000000a")],
      ["css", "i7t0", texts.get("nsh-p1-i7t0")],
      ["t", 7, 0, 0, 0, 0, [run(0, 18), run(1, 18), run(0, 18), run(0, 24), run(1)], ["nsh-0000000a", "i7t0"], true, null],
    ]);
    // One probe layout, before the batch's first change: each font at its
    // own height, then each new font and height once.
    assert.deepEqual(order, [
      ["probe", [[a, 0], [b, 0], [a, 18], [b, 18], [a, 24]]],
      ["css", "nsh-0000000a"],
      ["css", "i7t0"],
      ["t"],
    ]);
    assert.deepEqual(placed, [4, 4, 4, 7, 0]);
    assert.deepEqual(player.metricsCache.get(a), [8, 2, 7]);
    // Known now: a batch of the same runs measures nothing.
    order.length = 0;
    placed.length = 0;
    player.apply([["t", 7, 0, 0, 0, 0, [run(0, 18), run(1, 24)], ["nsh-0000000a", "i7t0"], true, null]]);
    assert.deepEqual(order, [["probe", [[b, 0], [b, 24]]], ["t"]]);
    assert.deepEqual(placed, [4, 7]);
    // A font that lays out at no height has no line baseline.
    player.probeRuns = (lines) => lines.map(() => [0, 0]);
    assert.equal(player.lineBaseline("400 0px sans-serif", 20), null);
    assert.equal(player.metricsCache.has("400 0px sans-serif"), false);
    // Without a document nothing is measured: the run keeps its font's
    // own line box.
    delete player.probeRuns;
    globalThis.document = undefined;
    placed.length = 0;
    player.apply([["t", 7, 0, 0, 0, 0, [run(0, 30)], ["nsh-0000000a"], true, null]]);
    assert.deepEqual(placed, [0]);
    assert.equal(player.lineBaselines.get(`30|${a}`), null);
  } finally {
    globalThis.document = savedDocument;
    for (const name of texts.keys()) CLASSES.texts.delete(name);
  }
});

test("a combo box's field names its highlighted row and its list by DOM id", () => {
  const { player } = fakePlayer();
  player.classPrefix = "nsh-p1-";
  const element = (extra = {}) => {
    const attrs = new Map();
    return {
      attrs,
      id: "",
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
      ...extra,
    };
  };
  const views = new Map();
  player.view = (id) => views.get(id);
  const field = element({ classList: { toggle() {} }, tagName: "INPUT" });
  const el = element({ _field: field, _props: { role: "combobox", label: "Tags", expanded: true, hasPopup: true, activeDescendant: 6, controls: 4 } });
  const list = element();
  views.set(2, el);
  views.set(4, list);
  // The row named is made after the field's props: linked after the
  // batch (`apply` ends with `linkRelations`).
  player.updateAria(el);
  player.linkRelations();
  assert.equal(field.attrs.get("aria-controls"), "nsh-p1-v4");
  assert.equal(list.id, "nsh-p1-v4");
  assert.equal(field.attrs.has("aria-activedescendant"), false, "not made yet");
  const row = element();
  views.set(6, row);
  player.linkRelations();
  assert.equal(field.attrs.get("aria-activedescendant"), "nsh-p1-v6");
  assert.equal(row.id, "nsh-p1-v6");
  // The field is the combo box: the wrapper has no role of its own.
  assert.equal(field.attrs.get("role"), "combobox");
  assert.equal(field.attrs.get("aria-label"), "Tags");
  assert.equal(field.attrs.get("aria-expanded"), "true");
  assert.equal(field.attrs.get("aria-haspopup"), "listbox");
  assert.equal(el.attrs.has("role"), false);
  assert.equal(el.attrs.has("aria-activedescendant"), false);
  // The highlight moves, then the list closes.
  el._props = { ...el._props, activeDescendant: 8 };
  views.set(8, element());
  player.updateAria(el);
  player.linkRelations();
  assert.equal(field.attrs.get("aria-activedescendant"), "nsh-p1-v8");
  el._props = { role: "combobox", expanded: false, hasPopup: true };
  player.updateAria(el);
  player.linkRelations();
  assert.equal(field.attrs.has("aria-activedescendant"), false);
  assert.equal(field.attrs.has("aria-controls"), false);
  assert.equal(field.attrs.get("aria-expanded"), "false");
});

test("Projects and Docs each control just their direct rows", () => {
  const { player } = fakePlayer();
  player.classPrefix = "tree-";
  const make = (id, controls) => ({
    id,
    _props: { controls },
    attrs: new Map(),
    setAttribute(name, value) { this.attrs.set(name, value); },
    removeAttribute(name) { this.attrs.delete(name); },
  });
  const projects = make("Projects", [4, 6]);
  const design = make("Design");
  const docs = make("Docs", 8);
  const api = make("API");
  const views = new Map([[2, projects], [4, design], [6, docs], [8, api]]);
  player.view = (id) => views.get(id);
  player.relating = new Set([projects, docs]);
  player.linkRelations();
  assert.equal(docs.attrs.get("aria-controls"), "API");
  assert.equal(projects.attrs.get("aria-controls"), "Design Docs");
});

test("detached live controllers still clear and update aria-controls while deleted ones are skipped", () => {
  const { player } = fakePlayer();
  player.classPrefix = "nsh-p1-";
  const make = (id, extra = {}) => {
    const attrs = new Map();
    return {
      _id: id,
      id: "",
      isConnected: true,
      attrs,
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
      ...extra,
    };
  };
  const ctrl = make(4, { _props: { controls: [6, 8] } });
  const design = make(6);
  const docs = make(8);
  const removed = make(10, { _props: { controls: [99] } });
  const views = new Map([[4, ctrl], [6, design], [8, docs]]);
  player.views = views;
  player.view = (id) => views.get(id);

  player.updateAria(ctrl);
  player.linkRelations();
  assert.equal(ctrl.attrs.get("aria-controls"), "nsh-p1-v6 nsh-p1-v8");

  // Overlay closes: controller is detached in the same batch its controls clear.
  ctrl.isConnected = false;
  ctrl._props = {};
  player.updateAria(ctrl);
  player.linkRelations();
  assert.equal(ctrl.attrs.has("aria-controls"), false);

  // Updated while detached: attributes are ready when re-inserted.
  ctrl._props = { controls: [8, 6] };
  player.updateAria(ctrl);
  player.linkRelations();
  assert.equal(ctrl.attrs.get("aria-controls"), "nsh-p1-v8 nsh-p1-v6");

  // A deleted view is skipped and not re-queued when its target is absent.
  player.relating = new Set([removed]);
  player.linkRelations();
  assert.equal(removed.attrs.has("aria-controls"), false);
  assert.equal(player.relating, null);
});

test("reset clears pending relation links from the replaced app", () => {
  const { player } = fakePlayer();
  resettable(player);
  const attrs = new Map();
  const pending = {
    _id: 4,
    id: "",
    isConnected: true,
    _props: { controls: [99] },
    attrs,
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
  };
  player.views.set(4, pending);
  player.updateAria(pending);
  player.linkRelations();
  assert.equal(player.relating?.has(pending), true);

  player.reset();
  assert.equal(player.relating, null);
});

test("a field names the line describing it by DOM id, followed as it comes and goes", () => {
  const { player } = fakePlayer();
  player.classPrefix = "nsh-p1-";
  const element = (extra = {}) => {
    const attrs = new Map();
    return {
      attrs,
      id: "",
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
      ...extra,
    };
  };
  const views = new Map();
  player.view = (id) => views.get(id);
  const field = element({ classList: { toggle() {} }, tagName: "INPUT" });
  const el = element({ _field: field, _props: { label: "Name", describedBy: 4 } });
  views.set(2, el);
  // The error line is made after the field's props: linked once it is.
  player.updateAria(el);
  player.linkRelations();
  assert.equal(field.attrs.has("aria-describedby"), false, "not made yet");
  const error = element();
  views.set(4, error);
  player.linkRelations();
  assert.equal(field.attrs.get("aria-describedby"), "nsh-p1-v4");
  assert.equal(error.id, "nsh-p1-v4");
  assert.equal(el.attrs.has("aria-describedby"), false, "on the field, which has the focus");
  // The error is fixed: the field names none.
  el._props = { label: "Name" };
  player.updateAria(el);
  player.linkRelations();
  assert.equal(field.attrs.has("aria-describedby"), false);
});

test("events sent before the app runs reach it in order once it starts, later ones at once", () => {
  const { player, sent } = fakePlayer();
  player.hostEvent("a", 1);
  player.hostEvent("b", 2);
  assert.deepEqual(sent, []);
  player.begin(390, started);
  assert.deepEqual(sent, [
    ["onHost", { type: "event", event: "a", payload: 1 }],
    ["onHost", { type: "event", event: "b", payload: 2 }],
  ]);
  player.hostEvent("c");
  assert.deepEqual(events(sent), ["a", "b", "c"]);
});

test("posts go to the page host's post, else its call, and nothing comes back", async () => {
  const posted = [];
  const { player, sent } = fakePlayer({ host: { call: () => 1, post: (...args) => posted.push(args) } });
  player.begin(390, started);
  player.hostPost("note", { a: 1 });
  assert.deepEqual(posted, [["note", { a: 1 }]]);
  const called = [];
  const fallback = fakePlayer({ host: { call: async (...args) => { called.push(args); throw new Error("boom"); } } });
  fallback.player.begin(390, started);
  fallback.player.hostPost("note", 2);
  const throwing = fakePlayer({ host: { call() {}, post() { throw new Error("boom"); } } });
  throwing.player.hostPost("note", 3);
  fakePlayer().player.hostPost("note", 4);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(called, [["note", 2]]);
  assert.deepEqual([...sent, ...fallback.sent, ...throwing.sent], []);
});

test("events for an app that failed to start reach neither it nor the next app", () => {
  const { player, sent } = fakePlayer();
  player.hostEvent("before");
  assert.throws(() => player.begin(390, failing));
  player.hostEvent("after");
  player.begin(390, started);
  player.hostEvent("next");
  assert.deepEqual(events(sent), ["next"]);
});

test("a replacing app that fails to start gets no events", () => {
  const { player, sent } = fakePlayer();
  player.begin(390, started);
  assert.throws(() => player.begin(390, failing));
  player.hostEvent("lost");
  assert.deepEqual(events(sent), []);
});

test("events sent while a replacing app starts reach it once it has started", () => {
  const { player, sent } = fakePlayer();
  player.begin(390, started);
  let during;
  player.begin(390, () => {
    player.hostEvent("early");
    during = events(sent).length;
    return -1;
  });
  assert.equal(during, 0);
  assert.deepEqual(events(sent), ["early"]);
});

test("stopping a player releases GPU canvases and ignores queued observer callbacks", (t) => {
  const { document, ResizeObserver, IntersectionObserver, cancelAnimationFrame } = globalThis;
  t.after(() => Object.assign(globalThis, { document, ResizeObserver, IntersectionObserver, cancelAnimationFrame }));
  globalThis.cancelAnimationFrame = () => {};
  const callbacks = [];
  let disconnected = 0, removed = 0;
  globalThis.document = { createElement: () => ({ dataset: {}, remove() { removed++; } }) };
  globalThis.ResizeObserver = globalThis.IntersectionObserver = class {
    constructor(callback) { callbacks.push(callback); }
    observe() {}
    disconnect() { disconnected++; }
  };
  const { player } = fakePlayer();
  const el = { _id: 2, insertBefore() {} };
  player.views = new Map([[2, el]]);
  player.op_gpu(["gpu", 2, true]);
  player.stop();
  player.stop();
  assert.equal(removed, 1);
  assert.equal(disconnected, 2);
  player.op_gpu(["gpu", 2, true]);
  // Neither callback from the first run may reach the new engine.
  for (const callback of callbacks.slice(0, 2)) callback([{ devicePixelContentBoxSize: [{ inlineSize: 40, blockSize: 20 }] }]);
  player.op_gpu(["gpu", 2, false]);
  assert.equal(removed, 2);
  assert.equal(disconnected, 4);
});

test("events sent after the app stopped wait for the next app", () => {
  // `stop` cancels the frame it asked for; node has no frames.
  globalThis.cancelAnimationFrame ??= () => {};
  const { player, sent } = fakePlayer();
  player.begin(390, started);
  player.hostEvent("running");
  player.stop();
  player.hostEvent("stopped");
  assert.deepEqual(events(sent), ["running"]);
  player.begin(390, started);
  assert.deepEqual(events(sent), ["running", "stopped"]);
});

const trap = () => {
  throw new WebAssembly.RuntimeError("unreachable");
};

test("an engine that trapped takes no more calls, nor the ones it deferred", () => {
  const { player } = fakePlayer();
  const reached = [];
  assert.throws(
    () =>
      player.call(() => {
        player.call(() => reached.push("deferred"));
        trap();
      }),
    WebAssembly.RuntimeError,
  );
  player.call(() => reached.push("later"));
  assert.deepEqual(reached, []);
});

test("an error that is not a trap leaves the engine taking calls", () => {
  const { player } = fakePlayer();
  const reached = [];
  assert.throws(() => player.call(failing));
  player.call(() => {
    reached.push("later");
    return -1;
  });
  assert.deepEqual(reached, ["later"]);
});

test("a test step is answered under the engine's guard, keeping its schedule", () => {
  const { player } = fakePlayer();
  // A call that returns nothing (a step's answer) keeps the pump the engine
  // has pending.
  const pump = setTimeout(() => {}, 1e9);
  try {
    player.timer = pump;
    player.call(() => {});
    assert.equal(player.timer, pump);
    // A wait's clock step runs the engine, and the batch it applies asks the
    // engine for more (a screen's size, a focus): that waits for the step's
    // call to return, as any call made while the engine runs does.
    const reached = [];
    let inAnswer = false;
    let answer = 0;
    player.wasm.nsh_test_answer = () => {
      inAnswer = true;
      player.event(7, "onFocus");
      inAnswer = false;
      const bytes = new TextEncoder().encode('{"page":true}');
      answer = player.wasm.nsh_alloc(bytes.length);
      new Uint8Array(player.wasm.memory.buffer, answer, bytes.length).set(bytes);
      return bytes.length;
    };
    player.wasm.nsh_test_answer_ptr = () => answer;
    player.wasm.nsh_event = () => {
      reached.push(inAnswer ? "inside the answer" : "after the answer");
      return -1;
    };
    player.views = new Map();
    const step = { query: { query: "bounds", id: 3 } };
    assert.deepEqual(player.testStep(step), { outcome: "done", value: null });
    assert.deepEqual(reached, ["after the answer"]);
    // An engine that trapped takes no step: the step fails, it is not left
    // unanswered.
    player.trapped = true;
    assert.match(player.testStep(step).message, /trapped/);
  } finally {
    clearTimeout(pump);
  }
});

test("the overlay keeps the first panic, whichever entry the next one comes from", () => {
  const { player } = fakePlayer();
  const shown = [];
  const box = { replaceChildren: (_copy, message) => shown.push(message) };
  player.root = { querySelector: () => box, append() {} };
  const document = globalThis.document;
  globalThis.document = { createElement: () => ({ addEventListener() {} }) };
  const error = console.error;
  console.error = () => {};
  try {
    player.reportPanic("nsh panicked: the real one");
    // The engine is left borrowed: an app's own timer calling into it in
    // the browser runtime panics again, and the engine reports an error.
    player.reportPanic("nsh panicked: RefCell already borrowed");
    player.showError("a later error");
  } finally {
    globalThis.document = document;
    console.error = error;
  }
  assert.deepEqual(shown, ["nsh panicked: the real one"]);
  const reached = [];
  player.call(() => reached.push("later"));
  assert.deepEqual(reached, []);
});

async function reply(host) {
  const { player, sent } = fakePlayer(host === undefined ? {} : { host });
  player.app = 1;
  await player.hostCall(7, "echo", ["x"]);
  return sent;
}

test("a host call that returns answers ok with its value", async () => {
  assert.deepEqual(await reply({ call: async (name, args) => ({ name, args }) }), [
    ["onHost", { type: "reply", id: 7, ok: true, value: { name: "echo", args: ["x"] } }],
  ]);
});

test("a host call that throws answers not ok with its message", async () => {
  const host = {
    call() {
      throw new Error("boom");
    },
  };
  assert.deepEqual(await reply(host), [["onHost", { type: "reply", id: 7, ok: false, error: "boom" }]]);
});

test("a host call that rejects answers not ok with its message", async () => {
  const host = { call: () => Promise.reject(new Error("denied")) };
  assert.deepEqual(await reply(host), [["onHost", { type: "reply", id: 7, ok: false, error: "denied" }]]);
});

test("a host call that rejects with a non-Error answers its string", async () => {
  const host = { call: () => Promise.reject("nope") };
  assert.deepEqual(await reply(host), [["onHost", { type: "reply", id: 7, ok: false, error: "nope" }]]);
});

test("a host call whose result is not JSON answers not ok", async () => {
  const [[name, payload]] = await reply({ call: () => 1n });
  assert.equal(name, "onHost");
  assert.equal(payload.type, "reply");
  assert.equal(payload.ok, false);
  assert.match(payload.error, /BigInt/);
});

test("a page without a host answers not ok", async () => {
  assert.deepEqual(await reply(undefined), [
    ["onHost", { type: "reply", id: 7, ok: false, error: "this page has no host (createPlayer's `host`)" }],
  ]);
});

test("a host reply for an app that was replaced is dropped", async () => {
  const { player, sent } = fakePlayer({ host: { call: () => Promise.reject(new Error("late")) } });
  player.app = 1;
  const pending = player.hostCall(7, "echo", []);
  player.app = 2;
  await pending;
  assert.deepEqual(sent, []);
});

test("a clipboard read for a replaced app is dropped, but the current app's answers", async () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  let answer;
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { clipboard: { readText: () => new Promise((resolve) => (answer = resolve)) } },
  });
  try {
    const { player, sent } = fakePlayer();
    player.app = 1;
    const replaced = player.readClipboard(7, false);
    player.app = 2;
    answer("late");
    await replaced;
    assert.deepEqual(sent, []);
    const current = player.readClipboard(8, false);
    answer("now");
    await current;
    assert.deepEqual(sent, [["onClipboard", { id: 8, has: true, text: "now" }]]);
  } finally {
    if (saved) Object.defineProperty(globalThis, "navigator", saved);
    else delete globalThis.navigator;
  }
});

test("an eyedropper answer for a replaced app is dropped, but the current app's answers", async () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "EyeDropper");
  let answer;
  globalThis.EyeDropper = class {
    open() {
      return new Promise((resolve) => (answer = resolve));
    }
  };
  try {
    const { player, sent } = fakePlayer();
    player.app = 1;
    const replaced = player.pickScreenColor(7);
    player.app = 2;
    answer({ sRGBHex: "#112233" });
    await replaced;
    assert.deepEqual(sent, []);
    const current = player.pickScreenColor(8);
    answer({ sRGBHex: "#445566" });
    await current;
    assert.deepEqual(sent, [["onScreenColor", { id: 8, color: 0x445566ff }]]);
  } finally {
    if (saved) Object.defineProperty(globalThis, "EyeDropper", saved);
    else delete globalThis.EyeDropper;
  }
});

test("a notification permission for a replaced app is dropped, but the current app's answers", async () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "window");
  let answer;
  globalThis.window = {
    Notification: {
      permission: "default",
      requestPermission: () => new Promise((resolve) => (answer = resolve)),
    },
  };
  try {
    const { player, sent } = fakePlayer();
    player.app = 1;
    const replaced = player.notificationPermission(7, true);
    player.app = 2;
    answer("granted");
    await replaced;
    assert.deepEqual(sent, []);
    const current = player.notificationPermission(8, true);
    answer("denied");
    await current;
    assert.deepEqual(sent, [["onNotification", { id: 8, permission: "denied" }]]);
  } finally {
    if (saved) Object.defineProperty(globalThis, "window", saved);
    else delete globalThis.window;
  }
});

test("a notification press for a replaced app is dropped", () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "window");
  const shown = [];
  globalThis.window = {
    focus() {},
    Notification: class {
      static permission = "granted";
      constructor() {
        shown.push(this);
      }
      close() {}
    },
  };
  try {
    const { player, sent } = fakePlayer();
    player.app = 1;
    player.showNotification(7, "old", "Old", "", false);
    sent.length = 0;
    player.app = 2;
    shown[0].onclick();
    assert.deepEqual(sent, []);
    player.showNotification(8, "new", "New", "", false);
    sent.length = 0;
    shown[1].onclick();
    assert.deepEqual(sent, [["onNotification", { pressed: "new" }]]);
  } finally {
    if (saved) Object.defineProperty(globalThis, "window", saved);
    else delete globalThis.window;
  }
});

test("a notification's icon is loaded from where the app's files are", () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "window");
  const icons = [];
  globalThis.window = {
    Notification: class {
      static permission = "granted";
      constructor(_title, options) {
        icons.push(options.icon);
      }
    },
  };
  try {
    const { player } = fakePlayer();
    player.asset = (uri) => uri.replace("asset:/", "https://app.example/assets/");
    player.showNotification(1, "a", "A", "", false, "asset:/ada.png");
    player.showNotification(2, "b", "B", "", false, null);
    assert.deepEqual(icons, ["https://app.example/assets/ada.png", undefined]);
  } finally {
    if (saved) Object.defineProperty(globalThis, "window", saved);
    else delete globalThis.window;
  }
});

test("an in-memory icon stays until its notification shows", () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "window");
  const shown = [];
  globalThis.window = {
    Notification: class {
      static permission = "granted";
      constructor() {
        shown.push(this);
      }
    },
  };
  const revoke = URL.revokeObjectURL;
  const revoked = [];
  URL.revokeObjectURL = (url) => revoked.push(url);
  try {
    const { player } = fakePlayer();
    player.inlineImages = new Map([["blob:key", "blob:image"]]);
    player.svgTexts = new Map();
    player.coloredSvgs = new Map();
    player.showNotification(1, "a", "A", "", false, "blob:key");
    // The core let go of the bytes: `release_image`.
    player.inlineImages.delete("blob:key");
    player.forgetInlineUrl("blob:image");
    assert.deepEqual(revoked, [], "the browser has not loaded it yet");
    shown[0].onshow();
    assert.deepEqual(revoked, ["blob:image"]);
    shown[0].onclose();
    assert.deepEqual(revoked, ["blob:image"], "once");
  } finally {
    URL.revokeObjectURL = revoke;
    if (saved) Object.defineProperty(globalThis, "window", saved);
    else delete globalThis.window;
  }
});

test("reset forgets a replaced app's notifications without closing them", () => {
  const { player } = fakePlayer();
  const notification = { closed: false, close() { this.closed = true; } };
  player.notifications = new Map([["old", notification]]);
  resettable(player);
  player.askBeforeLeaving = () => {};
  player.watchPageEnd = () => {};
  player.reset();
  assert.equal(notification.closed, false);
  assert.equal(player.notifications.size, 0);
});

test("a browser-cancelled pan reports cancellation rather than a release", () => {
  for (const [cancelled, phase] of [[true, 3], [false, 2]]) {
    const { player } = fakePlayer();
    const sent = [];
    player.pointers = new Map([[7, {
      mode: "pan", pan: { _id: 12 }, touchPath: [], states: [], layer: null,
      startX: 10, startY: 20, x: 10, y: 120,
    }]]);
    player.track = () => {};
    player.velocity = () => [0, 400];
    player.root = { getBoundingClientRect: () => ({ left: 0, top: 0 }) };
    player.cssZoom = () => 1;
    player.call = (f) => f({ nsh_pan: (...args) => sent.push(args) });
    player.pointerUp({ pointerId: 7, clientX: 10, clientY: 120 }, cancelled);
    assert.deepEqual(sent, [[12, phase, 0, 100, 0, 400, 10, 20]]);
    assert.equal(player.pointers.size, 0);
  }
});

test("a touch end reports where it lifted, a cancel where it last was", (t) => {
  const savedGetSelection = Object.getOwnPropertyDescriptor(globalThis, "getSelection");
  t.after(() => {
    if (savedGetSelection) Object.defineProperty(globalThis, "getSelection", savedGetSelection);
    else delete globalThis.getSelection;
  });
  globalThis.getSelection = () => null;
  const { player } = fakePlayer();
  const touches = [];
  player.wasm.nsh_touch = (ptr, len) => {
    const json = new TextDecoder().decode(new Uint8Array(player.wasm.memory.buffer, ptr, len));
    touches.push(JSON.parse(json));
  };
  player.pointers = new Map();
  player.root = {
    clientWidth: 390,
    clientHeight: 844,
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
    contains: () => true,
  };
  player.cssZoom = () => 1;
  const target = {
    _id: 5,
    _kind: "view",
    _events: new Set(["onTouch"]),
    _tracked: 0,
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
    closest: () => null,
  };
  player.views = new Map([[5, target]]);
  player.viewOf = () => target;
  player.ancestors = () => [target];
  player.dropFieldPress = () => {};
  player.areaOf = () => null;
  player.areaSelects = () => false;
  player.editable = () => false;
  player.linkPress = () => null;
  player.pickPress = () => ({ press: null, longPress: null });
  player.zooms = () => false;
  player.setState = () => {};
  const event = (x, y, buttons) => ({
    pointerId: 7,
    pointerType: "touch",
    button: 0,
    buttons,
    clientX: x,
    clientY: y,
    target,
    pressure: 0.5,
    tiltX: 0,
    tiltY: 0,
    preventDefault() {},
  });
  const drag = (cancelled) => {
    touches.length = 0;
    player.pointerDown(event(10, 20, 1));
    player.pointerMove(event(30, 40, 1));
    player.pointerUp(event(60, 80, 0), cancelled);
    return touches.map((t) => [t.phase, t.points[0].pageX, t.points[0].pageY]);
  };
  assert.deepEqual(drag(false), [[0, 10, 20], [1, 30, 40], [2, 60, 80]]);
  assert.deepEqual(drag(true), [[0, 10, 20], [1, 30, 40], [3, 30, 40]]);
});

test("a pan activation with a way or an edge decides as PanActivation does", () => {
  const { player } = fakePlayer();
  const right = [null, null, null, null, "right", null];
  assert.equal(player.decideActivation(right, 6, 2), undefined);
  assert.equal(player.decideActivation(right, 11, 4), true);
  // The other way, or mostly across, fails.
  assert.equal(player.decideActivation(right, -11, 0), false);
  assert.equal(player.decideActivation(right, 3, 12), false);
  // Its axis's active offset; a fail offset across decides across.
  const up = [null, 20, 30, null, "up", null];
  assert.equal(player.decideActivation(up, 0, -15), undefined);
  assert.equal(player.decideActivation(up, 0, -21), true);
  assert.equal(player.decideActivation(up, 0, 21), false);
  assert.equal(player.decideActivation(up, 25, -5), undefined);
  assert.equal(player.decideActivation(up, 31, -5), false);
  // An edge pan moves away from its edge, whatever the direction says.
  const edge = [null, null, null, null, "left", "left"];
  assert.equal(player.decideActivation(edge, 12, 1), true);
  assert.equal(player.decideActivation(edge, -12, 1), false);
  assert.equal(player.startsAt(edge, 20, 400, 390, 844), true);
  assert.equal(player.startsAt(edge, 21, 400, 390, 844), false);
  assert.equal(player.startsAt([null, null, null, null, null, "bottom"], 200, 830, 390, 844), true);
  assert.equal(player.startsAt([null, null, null, null, null, "bottom"], 200, 800, 390, 844), false);
  assert.equal(player.startsAt(right, 200, 400, 390, 844), true);
  assert.equal(player.startsAt(undefined, 200, 400, 390, 844), true);
  // The offsets alone, as before.
  assert.equal(player.decideActivation([10, null, null, 8], -11, 3), true);
  assert.equal(player.decideActivation([10, null, null, 8], 4, -9), false);
});

test("a native pan with a way starts only that way, and its start says where it began", () => {
  for (const [dx, started] of [[30, true], [-30, false]]) {
    const { player } = fakePlayer();
    const sent = [];
    const pan = { _id: 12, _gestures: { pan: 1 }, _props: { panActivation: [null, null, null, null, "right", null] } };
    player.pointers = new Map([[7, {
      pan: null, pans: [{ el: pan, scrolls: null }], touchPath: [], states: [], mode: null, gate: null, gateState: 0,
      startX: 10, startY: 20, x: 10, y: 20, t: 0, layer: null,
    }]]);
    player.point = (e) => [e.x, e.y];
    player.pointTransform = () => [0, 0, 1, 1];
    player.track = () => {};
    player.velocity = () => [0, 0];
    player.pressOut = () => {};
    player.call = (f) => f({ nsh_pan: (...args) => sent.push(args) });
    player.pointerMove({ pointerId: 7, x: 10 + dx, y: 20, preventDefault() {} });
    assert.equal(sent.length > 0, started);
    if (started) assert.deepEqual(sent[0], [12, 0, 0, 0, 0, 0, 10, 20]);
    else assert.deepEqual(player.pointers.get(7).pans, []);
  }
});

test("a responder that takes the touches while a scroll bar is held leaves the bar's drag alone", () => {
  const { player } = fakePlayer();
  const scroll = { _id: 3, style: {}, scrollLeft: 0, scrollTop: 40 };
  player.pointers = new Map();
  player.viewOf = () => scroll;
  player.ancestors = () => [scroll];
  player.barHit = () => true;
  player.drive = player.scrollEvent = player.showBar = () => {};
  assert.equal(player.grabBar({ pointerId: 7, target: scroll, clientX: 0, clientY: 10, preventDefault() {} }), true);
  player.blockPans({ _id: 4 });
  assert.equal(player.pointers.get(7).mode, "bar");
});

test("a pointer move maps its coalesced samples with the one root box and zoom it reads", () => {
  const { player } = fakePlayer();
  let boxes = 0;
  let zooms = 0;
  player.root = { getBoundingClientRect: () => (boxes++, { left: 10, top: 20 }) };
  player.cssZoom = () => (zooms++, 2);
  player.pointers = new Map([[7, {
    touchPath: [5], states: [], mode: null, gate: null, gateState: 0,
    startX: 17, startY: 22, x: 17, y: 22, t: 0, layer: null,
  }]]);
  player.track = () => {};
  player.pressOut = () => {};
  let samples = null;
  player.touchEvent = (phase, id) => {
    samples = player.pointers.get(id).coalesced;
  };
  const at = (clientX, clientY, timeStamp) => ({ clientX, clientY, timeStamp, pressure: 0.5, tiltX: 0, tiltY: 0 });
  player.pointerMove({
    pointerId: 7, ...at(44, 64, 3), preventDefault() {},
    getCoalescedEvents: () => [at(24, 44, 1), at(34, 54, 2), at(44, 64, 3)],
  });
  // At zoom 2 below a root at (10, 20): client (24, 44) is (24 / 2 - 5, 44 / 2 - 10).
  assert.deepEqual(samples.map((s) => [s.pageX, s.pageY, s.time]), [[7, 12, 1], [12, 17, 2]]);
  const p = player.pointers.get(7);
  assert.deepEqual([p.x, p.y], [17, 22]);
  assert.deepEqual([boxes, zooms], [1, 1]);
});

test("a pointer move reads no coalesced samples when no view listens to touches", () => {
  const { player } = fakePlayer();
  player.root = { getBoundingClientRect: () => ({ left: 0, top: 0 }) };
  player.cssZoom = () => 1;
  player.pointers = new Map([[7, {
    touchPath: [], states: [], mode: null, gate: null, gateState: 0,
    startX: 5, startY: 5, x: 5, y: 5, t: 0, layer: null,
  }]]);
  player.track = () => {};
  player.touchEvent = () => assert.fail("no view listens to touches");
  player.pointerMove({
    pointerId: 7, clientX: 6, clientY: 6, preventDefault() {},
    getCoalescedEvents: () => assert.fail("the samples are read"),
  });
  const p = player.pointers.get(7);
  assert.deepEqual([p.x, p.y, p.coalesced], [6, 6, undefined]);
});

test("a batch's items run the player's op_ methods by their names, its own first", () => {
  const { player } = fakePlayer();
  Object.assign(player, { changedStacks: new Set(), removals: [], endLayoutAnimation() {} });
  const ran = [];
  const { op_dir } = Player.prototype;
  Player.prototype.op_dir = function ([, rtl]) {
    ran.push(["class", this === player, rtl]);
  };
  try {
    player.op_ref = ([, id, refreshing]) => ran.push(["own", id, refreshing]);
    // A name no method of the class has: still the player's own.
    player.op_x = () => ran.push(["x"]);
    player.apply([["dir", true], ["ref", 4, false], ["x"], ["none", 1]]);
  } finally {
    Player.prototype.op_dir = op_dir;
  }
  assert.deepEqual(ran, [["class", true, true], ["own", 4, false], ["x"]]);
});

test("a face registered while another loads keeps the app hidden until both have loaded", async () => {
  const { player } = fakePlayer();
  const classes = new Set();
  player.root = {
    classList: {
      add: (name) => classes.add(name),
      remove: (name) => classes.delete(name),
      contains: (name) => classes.has(name),
    },
  };
  player.starting = true;
  player.metricsCache = new Map();
  let loaded = 0;
  player.call = (f) => f({ nsh_fonts_loaded: () => loaded++ });
  const face = () => {
    let resolve;
    const loading = new Promise((r) => (resolve = r));
    return { loading, resolve };
  };
  const first = face();
  const second = face();
  player.fontLoading(first.loading);
  player.fontLoading(second.loading);
  first.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(loaded, 0);
  assert.ok(classes.has("nsh-hidden"));
  second.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(loaded, 1);
  assert.ok(!classes.has("nsh-hidden"));
  clearTimeout(player.fontTimer);
});

test("the WOFF decoder a starting app's font asks for holds the first frame until the font's face loads", async () => {
  const { player } = fakePlayer({ sides: { nsh_feature_woff: { url: "woff.wasm", gate: "nsh_feature_woff", needs: [], onDemand: true } } });
  const classes = new Set();
  player.root = {
    classList: {
      add: (name) => classes.add(name),
      remove: (name) => classes.delete(name),
      contains: (name) => classes.has(name),
    },
  };
  player.metricsCache = new Map();
  let side;
  player.loadSide = (name) => {
    assert.equal(name, "nsh_feature_woff");
    return new Promise((resolve) => (side = resolve));
  };
  let face;
  const after = [];
  let loaded = 0;
  player.call = (f) => f({
    // The core registers the font that waited: its face starts loading.
    nsh_after_gate: (p, l) => {
      after.push(player.str(p, l));
      face = {};
      face.promise = new Promise((resolve) => (face.resolve = resolve));
      player.fontLoading(face.promise);
    },
    nsh_fonts_loaded: () => loaded++,
  });
  player.starting = true;
  const load = player.loadData("feature:woff");
  player.starting = false;
  assert.ok(classes.has("nsh-hidden"));
  side({});
  await load;
  assert.deepEqual(after, ["nsh_feature_woff"]);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(loaded, 0);
  assert.ok(classes.has("nsh-hidden"), "hidden while the face loads");
  face.resolve();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(loaded, 1);
  assert.ok(!classes.has("nsh-hidden"));
  clearTimeout(player.fontTimer);
});

test("a WOFF decoder that does not load is answered, and the first frame shows without waiting out the timeout", async () => {
  const { player } = fakePlayer({ sides: { nsh_feature_woff: { url: "woff.wasm", gate: "nsh_feature_woff", needs: [], onDemand: true } } });
  const classes = new Set();
  player.root = {
    classList: {
      add: (name) => classes.add(name),
      remove: (name) => classes.delete(name),
      contains: (name) => classes.has(name),
    },
  };
  player.metricsCache = new Map();
  player.loadSide = async () => {
    throw new Error("woff.wasm: HTTP 500");
  };
  const after = [];
  let loaded = 0;
  player.call = (f) => f({ nsh_after_gate: (p, l) => after.push(player.str(p, l)), nsh_fonts_loaded: () => loaded++ });
  const warnings = [];
  const warn = console.warn;
  console.warn = (...args) => warnings.push(args.join(" "));
  try {
    player.starting = true;
    const load = player.loadData("feature:woff");
    player.starting = false;
    assert.ok(classes.has("nsh-hidden"));
    await load;
  } finally {
    console.warn = warn;
  }
  // The core is told, so it refuses the fonts that waited.
  assert.deepEqual(after, ["nsh_feature_woff"]);
  assert.ok(warnings.some((w) => w.includes("woff.wasm: HTTP 500")), warnings.join("\n"));
  await new Promise((r) => setTimeout(r, 0));
  // The hold ends with the failed load, not after 3 s.
  assert.deepEqual(player.fontsPending, []);
  assert.equal(loaded, 1);
  assert.ok(!classes.has("nsh-hidden"));
  clearTimeout(player.fontTimer);
});

test("a part of a Rust app's own UI set made by name loads its side module, then the gate is announced", async () => {
  const gate = "nsh_ui_set_app_ui__Editor";
  const { player } = fakePlayer({ sides: { [gate]: { url: "editor.wasm", gate, needs: [], onDemand: true } } });
  const loads = [];
  player.loadSide = async (name) => loads.push(name);
  const after = [];
  player.call = (f) => f({ nsh_after_gate: (p, l) => after.push(player.str(p, l)) });
  await player.loadData("ui_set:app_ui__Editor");
  assert.deepEqual(loads, [gate]);
  assert.deepEqual(after, [gate]);
  // A runtime published whole (development) runs the gate it exports.
  const { player: whole } = fakePlayer();
  let ran = 0;
  whole.wasm[gate] = () => ran++;
  const announced = [];
  whole.call = (f) => f({ nsh_after_gate: (p, l) => announced.push(whole.str(p, l)) });
  await whole.loadData("ui_set:app_ui__Editor");
  assert.equal(ran, 1);
  assert.deepEqual(announced, [gate]);
});

test("a part whose load failed is loaded again once the page is back online and shown", async () => {
  const gate = "nsh_ui_set_app_ui__Editor";
  const { player } = fakePlayer({ sides: { [gate]: { url: "editor.wasm", gate, needs: [], onDemand: true } } });
  let fail = true;
  const loads = [];
  player.loadSide = async (name) => {
    loads.push(name);
    if (fail) throw new TypeError("Failed to fetch");
  };
  const after = [];
  player.call = (f) => f({ nsh_after_gate: (p, l) => after.push(player.str(p, l)) });
  const on = new Map();
  let onLine = false;
  let visibility = "visible";
  const saved = {
    addEventListener: Object.getOwnPropertyDescriptor(globalThis, "addEventListener"),
    document: Object.getOwnPropertyDescriptor(globalThis, "document"),
    navigator: Object.getOwnPropertyDescriptor(globalThis, "navigator"),
    warn: console.warn,
  };
  globalThis.addEventListener = (type, f) => on.set(type, f);
  globalThis.document = {
    get visibilityState() { return visibility; },
    addEventListener: (type, f) => on.set(type, f),
  };
  Object.defineProperty(globalThis, "navigator", { configurable: true, get: () => ({ onLine }) });
  console.warn = () => {};
  const settled = () => new Promise((r) => setTimeout(r, 0));
  try {
    player.watchPartRetries();
    // The component made by name asked once; nothing asks again by itself.
    await player.loadData("ui_set:app_ui__Editor");
    assert.deepEqual(loads, [gate]);
    assert.deepEqual(after, []);
    // Shown again while offline: not yet.
    on.get("visibilitychange")();
    await settled();
    assert.equal(loads.length, 1);
    // Back online while hidden: not yet.
    onLine = true;
    visibility = "hidden";
    on.get("online")();
    await settled();
    assert.equal(loads.length, 1);
    // Shown: asked again; it fails again, and the next time asks again.
    visibility = "visible";
    on.get("visibilitychange")();
    await settled();
    assert.equal(loads.length, 2);
    fail = false;
    on.get("online")();
    await settled();
    assert.deepEqual(loads, [gate, gate, gate]);
    // The engine makes the components still waiting for it.
    assert.deepEqual(after, [gate]);
    // Loaded: nothing is asked for again.
    on.get("online")();
    await settled();
    assert.equal(loads.length, 3);
  } finally {
    for (const name of ["addEventListener", "document", "navigator"]) {
      if (saved[name]) Object.defineProperty(globalThis, name, saved[name]);
      else delete globalThis[name];
    }
    console.warn = saved.warn;
  }
});

test("compileAndRun hands the compiled module to runSource, or returns the compile error", async () => {
  const { player } = fakePlayer();
  const ran = [];
  player.compile = (source) => (source === "bad" ? { error: "1 | bad" } : { code: `compiled ${source}` });
  player.browserHost = { runSource: async (code, options) => { ran.push([code, options]); } };
  assert.equal(await player.compileAndRun("bad"), "1 | bad");
  assert.equal(await player.compileAndRun("good", "Demo.tsx", { appId: "demo" }), null);
  assert.deepEqual(ran, [["compiled good", { appId: "demo", capabilities: "", sourceMap: "", name: "Demo.tsx" }]]);
});

test("hotUpdate goes to the browser host, and is not applied without one", async () => {
  const { player } = fakePlayer();
  assert.equal(await player.hotUpdate("__nsh_hot.update({});"), false);
  const updates = [];
  player.browserHost = { hotUpdate: async (...args) => { updates.push(args); return true; } };
  assert.equal(await player.hotUpdate("code", "hot-2.js", null), true);
  assert.deepEqual(updates, [["code", "hot-2.js", ""]]);
});

/** A view element as `updateFocusable` and `keyDown` see it. */
function focusView(pressable, props) {
  const attrs = new Map();
  return {
    _pressable: pressable,
    _props: props,
    _events: new Set(pressable ? ["onPress"] : []),
    _tracked: 0,
    listeners: [],
    set tabIndex(v) {
      attrs.set("tabindex", String(v));
    },
    get tabIndex() {
      return Number(attrs.get("tabindex") ?? -1);
    },
    hasAttribute: (name) => attrs.has(name),
    removeAttribute: (name) => attrs.delete(name),
    addEventListener(type) {
      this.listeners.push(type);
    },
    closest: () => null,
    blur() {
      this.blurred = true;
    },
  };
}

test("Tab stops are the pressables and the focusable views, pressable or not", () => {
  const { player } = fakePlayer();
  player.updateAria = () => {};
  globalThis.document = { activeElement: null };
  const stop = (pressable, props) => {
    const el = focusView(pressable, props);
    player.updateFocusable(el);
    return el.hasAttribute("tabindex") ? el.tabIndex : null;
  };
  assert.equal(stop(true, {}), 0, "a pressable");
  assert.equal(stop(false, { focusable: true }), 0, "focusable without presses");
  assert.equal(stop(false, {}), null, "neither");
  assert.equal(stop(false, undefined), null, "no props yet");
  assert.equal(stop(true, { focusable: false }), null, "kept out");
  assert.equal(stop(false, { focusable: true, disabled: true }), null, "disabled");
  assert.equal(stop(false, { focusable: true, hidden: true }), null, "hidden");
  // Its focus and blur follow the keyboard focus, as a pressable's do.
  const chart = focusView(false, { focusable: true });
  player.updateFocusable(chart);
  assert.deepEqual(chart.listeners, ["focus", "blur"]);
  // No longer a stop with the focus on it: it gives the focus up.
  document.activeElement = chart;
  chart._props = {};
  player.updateFocusable(chart);
  assert.equal(chart.hasAttribute("tabindex"), false);
  assert.equal(chart.blurred, true);
  delete globalThis.document;
});

test("native links with focusable=false or hidden=true stay out of Tab order until re-enabled", () => {
  const savedDocument = globalThis.document;
  const createElement = (tag) => {
    const el = fakeElement(tag);
    if (tag !== "a") return el;
    return Object.create(el, {
      isConnected: { value: true },
      closest: { value: () => null },
      focus: { value() { document.activeElement = this; } },
      blur: { value() { this.blurred = true; if (document.activeElement === this) document.activeElement = null; } },
      matches: {
        value: (selector) => selector === ":focus-visible" || (selector.includes("a[href]") && el.hasAttribute("href")),
      },
    });
  };
  globalThis.document = { activeElement: null, createElement };
  try {
    const { player } = fakePlayer();
    const classes = () => ({ toggle() {}, remove() {} });
    const stop = (el) => (el.hasAttribute("tabindex") ? el.tabIndex : null);
    player.updateAria = () => {};
    player.updateTouchAction = () => {};
    player.placeFrame = () => {};
    player.readingChanged = () => {};
    player.caretMoved = () => {};
    Object.assign(player, { views: new Map(), mouseTracked: new Set(), wheelTracked: new Set() });

    const parent = Object.assign(focusView(false, {}), { _id: 1, _props: {}, parentElement: null });
    player.root = parent;
    const panel = Object.assign(focusView(false, {}), { _id: 2, _props: {}, parentElement: parent });

    const link = Object.assign(focusView(true, {}), {
      _id: 3,
      _kind: "view",
      _frame: [0, 0, 120, 32],
      parentElement: panel,
      tagName: "A",
      classList: classes(),
      matches: (selector) => selector.includes("a[href]"),
      focus() { this.focused = true; },
    });
    player.views.set(3, link);

    player.updateFocusable(link);
    assert.equal(stop(link), 0, "enabled link");

    // Disabling focus while focused blurs it and sets tabindex=-1 instead of removing it.
    document.activeElement = link;
    link._props = { focusable: false };
    player.updateFocusable(link);
    assert.equal(stop(link), -1, "focusable=false link");
    assert.equal(link.blurred, true, "focused link blurs when focusable becomes false");
    document.activeElement = null;

    // focusPressable skips a link with tabindex=-1.
    link.focused = false;
    player.focusPressable(link);
    assert.equal(link.focused, false, "focusPressable skips focusable=false link");

    // Remains tabindex=-1 across hiding/showing by frame size and disabled/enabled ancestor toggles.
    panel.querySelectorAll = () => [link, nativeButton];
    player.op_f([0, 3, 0, 0, 0, 0]);
    assert.equal(stop(link), -1, "zero-size focusable=false link");
    player.op_f([0, 3, 0, 0, 120, 32]);
    assert.equal(stop(link), -1, "restored-size focusable=false link");

    const nativeButton = Object.assign(focusView(false, {}), {
      _id: 4,
      _props: {},
      _frame: [0, 40, 100, 32],
      parentElement: panel,
      tagName: "BUTTON",
      matches: (selector) => selector.includes("button"),
    });
    player.updateFocusable(nativeButton);
    assert.equal(stop(nativeButton), null, "native button keeps no tabindex by default");

    panel._props = { disabled: true };
    player.keysOffChanged(panel);
    assert.equal(stop(link), -1, "focusable=false link under disabled panel");
    assert.equal(stop(nativeButton), -1, "native button under disabled panel");

    panel._props = {};
    player.keysOffChanged(panel);
    assert.equal(stop(link), -1, "focusable=false link stays -1 after panel re-enabled");
    assert.equal(stop(nativeButton), null, "native button removes tabindex after panel re-enabled");

    // hidden=true also sets tabindex=-1.
    link._props = { hidden: true };
    player.updateFocusable(link);
    assert.equal(stop(link), -1, "hidden link");

    // Re-enabling restores tabindex=0.
    link._props = {};
    player.updateFocusable(link);
    assert.equal(stop(link), 0, "re-enabled link");
    link._props = { focusable: false };
    player.updateFocusable(link);
    assert.equal(stop(link), -1);
    link._props = { focusable: true };
    player.updateFocusable(link);
    assert.equal(stop(link), 0, "explicitly focusable link");

    // op_e + op_vp + retag flow for a Link with href.
    const rawLink = fakeElement("div", { class: "nsh-v" });
    Object.assign(rawLink, { _id: 6, _kind: "view", _events: new Set(), _frame: [0, 0, 120, 32] });
    player.views.set(6, rawLink);
    player.op_e([, 6, ["onPress"]]);
    player.op_vp([, 6, { role: "link", href: "/docs", focusable: false }]);
    const retagged = player.view(6);
    assert.equal(retagged.localName, "a");
    assert.equal(stop(retagged), -1, "retagged link with focusable=false");
    player.op_vp([, 6, { role: "link", href: "/docs" }]);
    assert.equal(stop(retagged), 0, "retagged link re-enabled");
    player.op_vp([, 6, { role: "link", href: "/docs", hidden: true }]);
    assert.equal(stop(retagged), -1, "retagged link hidden");

    // Screen-reader focus (a11yFocus) stays on a focusable=false link across prop updates.
    player.op_vp([, 6, { role: "link", href: "/docs", focusable: false }]);
    assert.equal(stop(retagged), -1);
    document.activeElement = null;
    player.op_cmd([0, 6, "a11yFocus"]);
    assert.equal(document.activeElement, retagged, "a11yFocus focuses focusable=false link");
    assert.equal(stop(retagged), -1, "a11yFocus keeps tabindex=-1");
    retagged.blurred = false;
    player.op_vp([, 6, { role: "link", href: "/docs", focusable: false, label: "Docs updated" }]);
    assert.equal(document.activeElement, retagged, "a11yFocus survives prop update with new label");
    assert.equal(retagged.blurred, false, "a11yFocus link is not blurred on prop update");
    assert.equal(stop(retagged), -1, "updated focusable=false link stays out of Tab order");
  } finally {
    globalThis.document = savedDocument;
  }
});

test("only a view that takes presses is a Tab stop; one that hears its press going down is none", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { createElement: (tag) => fakeElement(tag), activeElement: null };
  try {
    const { player } = fakePlayer();
    Object.assign(player, { views: new Map(), mouseTracked: new Set(), wheelTracked: new Set() });
    player.seenByKeys = () => true;
    const view = (events, props = {}) => {
      const el = fakeElement("div", { class: "nsh-v" });
      Object.assign(el, { _id: 6, _kind: "view", _props: props, _frame: [0, 0, 40, 20] });
      player.views.set(6, el);
      player.op_e([, 6, events]);
      return { stop: el.hasAttribute("tabindex") ? el.tabIndex : null, role: el.getAttribute("role") };
    };
    // As `ViewProps::focus_stop` decides on the other platforms.
    assert.deepEqual(view(["onPress"]), { stop: 0, role: "button" });
    assert.deepEqual(view(["onPressIn"]), { stop: null, role: null }, "press down only");
    assert.deepEqual(view(["onPressOut"]), { stop: null, role: null }, "press up only");
    assert.deepEqual(view(["onPressIn", "onPressOut"]), { stop: null, role: null }, "press down and up");
    // A long press makes a button for assistive technologies, but no stop
    // Return or Space would press.
    assert.deepEqual(view(["onLongPress"]), { stop: null, role: "button" }, "long press only");
    assert.deepEqual(view(["onPressIn", "onPress"]), { stop: 0, role: "button" });
    // `focusable` still makes a stop of any view.
    assert.deepEqual(view(["onPressIn"], { focusable: true }), { stop: 0, role: null });
  } finally {
    globalThis.document = savedDocument;
  }
});

test("an input's view is no Tab stop, pressable or focusable: its field is its one stop", () => {
  const { player } = fakePlayer();
  player.updateAria = () => {};
  globalThis.document = { activeElement: null };
  try {
    const stop = (el) => {
      player.updateFocusable(el);
      return el.hasAttribute("tabindex") ? el.tabIndex : null;
    };
    const input = (pressable, props, field = true) =>
      Object.assign(focusView(pressable, props), { _kind: "input", _field: field ? focusView(false, {}) : undefined });
    assert.equal(stop(input(true, {})), null, "an input that listens for presses (a combo box's)");
    assert.equal(stop(input(true, {}, false)), null, "its presses before its field");
    // As on the desktops, `focusable` does not make a second stop of it.
    assert.equal(stop(input(false, { focusable: true })), null, "focusable");
    assert.equal(stop(input(true, { focusable: true })), null, "focusable and pressable");
    // A view that takes presses stays a stop.
    assert.equal(stop(Object.assign(focusView(true, {}), { _kind: "view" })), 0, "a pressable view");
    assert.equal(stop(Object.assign(focusView(false, { focusable: true }), { _kind: "view" })), 0, "a focusable view");
  } finally {
    delete globalThis.document;
  }
});

test("an input that takes presses is no button, and keeps the role its app gives it", () => {
  const { player } = fakePlayer();
  const element = (fields) => {
    const attrs = new Map();
    return {
      attrs, style: {}, classList: { toggle() {} },
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
      ...fields,
    };
  };
  const role = (el) => {
    player.updateAria(el);
    return el.attrs.get("role") ?? null;
  };
  const field = element({ tagName: "INPUT" });
  const input = element({ _kind: "input", _pressable: true, _button: true, _props: { label: "Search" }, _field: field });
  assert.equal(role(input), null, "no button around its text box");
  assert.equal(field.attrs.get("aria-label"), "Search", "its name stays on its field");
  assert.equal(role(element({ _kind: "input", _pressable: true, _button: true, _props: {} })), null, "before its field");
  // A role of its app's still applies.
  input._props.role = "search";
  assert.equal(role(input), "searchbox");
  // A combo box is its field, as before.
  input._props.role = "combobox";
  assert.equal(role(input), null);
  assert.equal(field.attrs.get("role"), "combobox");
  // A view that takes presses is still a button.
  assert.equal(role(element({ _kind: "view", _pressable: true, _button: true, _props: {} })), "button");
  assert.equal(role(element({ _kind: "view", _pressable: true, _button: true, _props: { role: "link" } })), "link");
});

test("a view that takes presses and is no element (accessible false) is no button", () => {
  const { player } = fakePlayer();
  const element = (props) => {
    const attrs = new Map();
    return {
      attrs, style: {}, classList: { toggle() {} },
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
      _kind: "view", _pressable: true, _button: true, _props: props,
    };
  };
  const role = (el) => {
    player.updateAria(el);
    return el.attrs.get("role") ?? null;
  };
  assert.equal(role(element({})), "button");
  assert.equal(role(element({ accessible: false })), null, "as iOS, macOS and Android make it none");
  // A role of its app's still applies, as on macOS.
  assert.equal(role(element({ accessible: false, role: "link" })), "link");
});

test("a view laid out at no size, as in a display none subtree, is no Tab stop, nor is its field", () => {
  const { player } = fakePlayer();
  player.updateAria = () => {};
  player.placeFrame = () => {};
  player.readingChanged = () => {};
  player.caretMoved = () => {};
  globalThis.document = { activeElement: null };
  try {
    const classes = () => ({ toggle() {}, remove() {} });
    const stop = (el) => (el.hasAttribute("tabindex") ? el.tabIndex : null);
    const button = Object.assign(focusView(true, {}), { classList: classes() });
    const field = Object.assign(focusView(false, {}), { classList: classes(), style: {} });
    const input = Object.assign(focusView(false, {}), { classList: classes(), _field: field });
    const views = new Map([[2, button], [4, input]]);
    player.view = (id) => views.get(id);
    // Its props come before its first frame: a stop until the frame says.
    player.updateFocusable(button);
    assert.equal(stop(button), 0);
    player.op_f([0, 2, 0, 0, 120, 32]);
    assert.equal(stop(button), 0, "shown");
    player.op_f([0, 4, 0, 40, 120, 32]);
    player.op_ic([0, 4, 8, 4, 104, 24]);
    assert.equal(stop(field), null, "a shown field keeps the browser's Tab stop");
    // Hidden with the focus on it: no stop, and it gives the focus up.
    document.activeElement = button;
    player.op_f([0, 2, 0, 0, 0, 0]);
    assert.equal(stop(button), null, "hidden");
    assert.equal(button.blurred, true);
    document.activeElement = field;
    player.op_f([0, 4, 0, 0, 0, 0]);
    player.op_ic([0, 4, 0, 0, 0, 0]);
    assert.equal(stop(field), -1, "a hidden field");
    assert.equal(field.blurred, true);
    // Shown again: stops again.
    player.op_f([0, 2, 0, 0, 120, 32]);
    assert.equal(stop(button), 0);
    player.op_f([0, 4, 0, 40, 120, 32]);
    player.op_ic([0, 4, 8, 4, 104, 24]);
    assert.equal(stop(field), null);
    // A link is a stop without a `tabindex`: hidden, it gets -1 instead.
    const link = Object.assign(focusView(true, {}), { classList: classes(), tagName: "A", matches: () => true });
    views.set(6, link);
    player.updateFocusable(link);
    player.op_f([0, 6, 0, 0, 120, 32]);
    assert.equal(stop(link), 0);
    player.op_f([0, 6, 0, 0, 0, 0]);
    assert.equal(stop(link), -1, "a hidden link");
    player.op_f([0, 6, 0, 0, 120, 32]);
    assert.equal(stop(link), 0);
    // A field whose view is mounted hidden, before any content box.
    const late = Object.assign(focusView(false, {}), { classList: classes(), _frame: [0, 0, 0, 0] });
    late._field = field;
    player.fieldStop(late);
    assert.equal(stop(field), -1);
  } finally {
    delete globalThis.document;
  }
});

test("an input hidden from assistive technologies is no Tab stop, and is one again when shown", () => {
  const { player } = fakePlayer();
  globalThis.document = { activeElement: null };
  try {
    const attrs = new Map([["tabindex", "0"]]);
    const field = {
      tagName: "INPUT",
      tabIndex: 0,
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, value),
      removeAttribute: (name) => attrs.delete(name),
    };
    const el = {
      _id: 95,
      _kind: "input",
      _field: field,
      _events: new Set(),
      _frame: [0, 0, 100, 20],
      localName: "div",
      dataset: {},
      classList: { toggle() {} },
      style: { removeProperty() {} },
      hasAttribute: () => false,
      removeAttribute() {},
      setAttribute() {},
      getAttribute: () => null,
      matches: () => false,
    };
    player.views = new Map([[95, el]]);
    player.op_vp([, 95, { hidden: true }]);
    assert.equal(field.tabIndex, -1);
    player.op_vp([, 95, {}]);
    assert.equal(field.getAttribute("tabindex"), null, "a shown field keeps the browser's Tab stop");
  } finally {
    delete globalThis.document;
  }
});

test("setAccessibilityFocus leaves the keyboard focus in a field the user is typing in", async () => {
  const { player } = fakePlayer();
  player.live = { textContent: "" };
  const focusable = (attrs = {}) => {
    const el = {
      attrs: new Map(Object.entries(attrs)),
      focused: false,
      isConnected: true,
      closest: () => null,
      hasAttribute(name) { return this.attrs.has(name); },
      getAttribute(name) { return this.attrs.get(name) ?? null; },
      set tabIndex(v) { this.attrs.set("tabindex", String(v)); },
      focus() { this.focused = true; globalThis.document.activeElement = this; },
    };
    return el;
  };
  const field = Object.assign(focusable(), { tagName: "INPUT", type: "search" });
  const title = Object.assign(focusable({ "aria-label": "Search" }), { textContent: "Search" });
  const input = { _field: field };
  const views = new Map([[2, title], [4, input]]);
  player.view = (id) => views.get(id);
  const a11yFocus = (id) => player.op_cmd([0, id, "a11yFocus"]);
  try {
    // Typing in the search field: the title is read out, the field keeps
    // the keyboard focus.
    globalThis.document = { activeElement: field };
    a11yFocus(2);
    assert.equal(title.focused, false);
    assert.equal(document.activeElement, field);
    await new Promise((resolve) => setTimeout(resolve, 60));
    assert.equal(player.live.textContent, "Search");
    // Nothing typed into: the title takes the focus, as before.
    globalThis.document = { activeElement: null };
    a11yFocus(2);
    assert.equal(title.focused, true);
    assert.equal(title.getAttribute("tabindex"), "-1");
    // An input takes it into its field.
    a11yFocus(4);
    assert.equal(field.focused, true);
    assert.equal(document.activeElement, field);
    // A field that no longer takes input (under a dialog) keeps nothing.
    title.focused = false;
    field.closest = (selector) => (selector === "[inert]" ? {} : null);
    a11yFocus(2);
    assert.equal(title.focused, true);
    // Nor does a checkbox, which takes no typing.
    title.focused = false;
    field.closest = () => null;
    globalThis.document = { activeElement: Object.assign(focusable(), { tagName: "INPUT", type: "checkbox" }) };
    a11yFocus(2);
    assert.equal(title.focused, true);
  } finally {
    delete globalThis.document;
  }
});

test("announce writes messages that arrive together in order", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { player } = fakePlayer();
  player.live = { textContent: "" };
  player.announce("First");
  player.announce("Second");
  t.mock.timers.tick(50);
  assert.equal(player.live.textContent, "First\nSecond");
  player.announce("Third");
  t.mock.timers.tick(50);
  assert.equal(player.live.textContent, "Third");
});

test("announce clears the live region once the message has had time to be read", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { player } = fakePlayer();
  player.live = { textContent: "" };
  player.announce("Saved");
  t.mock.timers.tick(50);
  assert.equal(player.live.textContent, "Saved");
  t.mock.timers.tick(6999);
  assert.equal(player.live.textContent, "Saved");
  t.mock.timers.tick(1);
  assert.equal(player.live.textContent, "");
  // A newer message gets its own time: the older one's clearing does not cut it short.
  player.announce("First");
  t.mock.timers.tick(50);
  t.mock.timers.tick(6000);
  player.announce("Second");
  t.mock.timers.tick(50);
  t.mock.timers.tick(1000);
  assert.equal(player.live.textContent, "Second");
  t.mock.timers.tick(6000);
  assert.equal(player.live.textContent, "");
});

test("blur takes the focus off its own view only; the root's off any", () => {
  const { player } = fakePlayer();
  const focusable = (children = []) => {
    const el = {
      children,
      blurred: 0,
      contains(other) { return other === this || this.children.some((c) => c.contains(other)); },
      blur() { this.blurred += 1; if (globalThis.document.activeElement === this) globalThis.document.activeElement = null; },
    };
    return el;
  };
  const field = focusable();
  const input = { _field: field, contains: (other) => other === field };
  const label = focusable();
  const item = focusable([label]);
  const root = focusable([item]);
  const views = new Map([[1, root], [2, item], [3, input]]);
  player.view = (id) => views.get(id);
  const blur = (id) => player.op_cmd([0, id, "blur"]);
  try {
    // A field edits (a dialog's that took the focus as it opened): an item
    // that no longer has the focus, or a view gone, blurs nothing.
    globalThis.document = { activeElement: field };
    blur(2);
    blur(9);
    assert.equal(document.activeElement, field);
    assert.equal(field.blurred, 0);
    // The item, or a view inside it, has the focus: it goes.
    document.activeElement = item;
    blur(2);
    assert.equal(item.blurred, 1);
    document.activeElement = label;
    blur(2);
    assert.equal(label.blurred, 1);
    // An input blurs its field; the root (`dismiss_keyboard`) any focus.
    document.activeElement = field;
    blur(3);
    assert.equal(field.blurred, 1);
    document.activeElement = field;
    blur(1);
    assert.equal(field.blurred, 2);
  } finally {
    delete globalThis.document;
  }
});

for (const exitMotion of [false, true]) {
  test(`a keyboard opening focuses a menu's reused first item${exitMotion ? " after its exit motion" : ""}`, () => {
    const saved = [globalThis.document, globalThis.Animation];
    globalThis.Animation = class {};
    const page = {};
    const element = (id) => {
      const el = {
        _id: id,
        _kind: "view",
        children: [],
        parentNode: null,
        tabIndex: 0,
        style: {},
        focusCalls: [],
        get isConnected() {
          let at = this;
          while (at.parentNode) at = at.parentNode;
          return at === page;
        },
        insertBefore(child, ref) {
          child.remove();
          const at = ref ? this.children.indexOf(ref) : this.children.length;
          this.children.splice(at < 0 ? this.children.length : at, 0, child);
          child.parentNode = this;
        },
        remove() {
          if (!this.parentNode) return;
          if (this.contains(document.activeElement)) document.activeElement = page;
          const siblings = this.parentNode.children;
          siblings.splice(siblings.indexOf(this), 1);
          this.parentNode = null;
        },
        contains(other) {
          return other === this || this.children.some((child) => child.contains(other));
        },
        querySelectorAll() {
          return this.children.flatMap((child) => [child, ...child.querySelectorAll()]);
        },
        focus() {
          this.focusCalls.push({ connected: this.isConnected, leftWith: !!this._leftWith, tabIndex: this.tabIndex });
          if (this.isConnected) document.activeElement = this;
        },
      };
      return el;
    };
    Object.assign(page, element(1), { isConnected: true });
    const popup = element(2);
    const item = element(3);
    const trigger = element(4);
    page.insertBefore(trigger, null);
    globalThis.document = { activeElement: trigger, body: page };
    try {
      const { player } = fakePlayer();
      Object.assign(player, {
        root: page,
        views: new Map([[1, page], [2, popup], [3, item], [4, trigger]]),
        mouseTracked: new Set(),
        wheelTracked: new Set(),
        removals: [],
        disappearing: [],
        changedStacks: new Set(),
        endLayoutAnimation() {},
        screenGone() {},
      });
      player.op_x = () => (player.layoutAnimation = null);
      const open = (reinsertItem) => player.apply([
        ...(exitMotion && reinsertItem ? [["cmd", 3, "focus"]] : []),
        ["i", 1, 2],
        ...(reinsertItem ? [] : [["i", 2, 3]]),
        ...(!exitMotion || !reinsertItem ? [["cmd", 3, "focus"]] : []),
        ...(reinsertItem ? [["i", 2, 3]] : []),
      ]);
      const close = (withItem) => player.apply([
        ...(exitMotion ? [["la", true, true, true]] : []),
        ["r", 2],
        ...(exitMotion ? [["x"]] : []),
        ...(withItem ? [["r", 3]] : []),
        ["cmd", 4, "focus"],
      ]);

      open(false);
      assert.equal(document.activeElement, item, "the first opening");
      close(exitMotion);
      open(exitMotion);
      if (!exitMotion) {
        assert.equal(document.activeElement, item, "the second opening");
        close(true);
        open(true);
      }
      assert.equal(item.tabIndex, 0, "the reused item is still a Tab stop");
      assert.equal(document.activeElement, item, "every later keyboard opening");
      assert.deepEqual(item.focusCalls.at(-1), { connected: true, leftWith: false, tabIndex: 0 });
    } finally {
      [globalThis.document, globalThis.Animation] = saved;
    }
  });
}

test("a touch whose press focused a field leaves the focus there", () => {
  const { player } = fakePlayer();
  player.editable = (target) => target.field === true;
  const field = { focus() {} };
  const pressable = {};
  player.view = () => ({ _field: field });
  globalThis.window = { focus() {} };
  // Whether the mouse events of a press of `pointer` leave the focus alone.
  const kept = (pointer, target, focused, focuses) => {
    globalThis.document = { activeElement: focused, hasFocus: () => true };
    player.lastPointer = pointer;
    player.pressFocus = null;
    if (focuses) player.op_cmd([0, 1, "focus"]);
    let prevented = false;
    player.mouseDown({ target, preventDefault: () => (prevented = true) });
    return prevented;
  };
  assert.equal(kept("mouse", pressable, field, false), true, "a click moves no focus");
  assert.equal(kept("mouse", { field: true }, null, false), false, "a click in a field is the field's");
  // A tap outside a field leaves it, and the keyboard closes.
  assert.equal(kept("touch", pressable, field, false), false, "a tap elsewhere");
  // The app focused the field for this press (an editor's text): it stays.
  assert.equal(kept("touch", pressable, field, true), true, "a tap that focused the field");
  // The focus moved on since (the app focused something else).
  assert.equal(kept("touch", pressable, {}, true), false, "the field no longer has the focus");
  delete globalThis.document;
  delete globalThis.window;
});

test("a click outside a field ends its editing, unless in an input or a focusable={false} view", () => {
  const { player } = fakePlayer();
  player.editable = () => false;
  globalThis.window = { focus() {} };
  // Whether a left click on a view in `chain` (innermost first) blurs a
  // focused field.
  const blurs = (chain) => {
    let blurred = false;
    const field = { classList: { contains: (c) => c === "nsh-field" }, blur: () => (blurred = true) };
    const target = {};
    globalThis.document = { activeElement: field, hasFocus: () => true };
    player.lastPointer = "mouse";
    player.pressFocus = null;
    player.viewOf = (el) => (el === target ? chain[0] : el === field ? { _kind: "input" } : null);
    player.ancestors = () => chain;
    player.mouseDown({ target, button: 0, preventDefault() {} });
    return blurred;
  };
  try {
    assert.equal(blurs([{ _props: {} }, { _props: {} }]), true, "a row");
    assert.equal(blurs([{ _props: {} }, { _kind: "input", _props: {} }]), false, "the input's own view");
    assert.equal(blurs([{ _props: {} }, { _props: { focusable: false } }]), false, "a completion list");
  } finally {
    delete globalThis.document;
    delete globalThis.window;
  }
});

test("an alert's text field counts as a text field for keys and mouse presses", () => {
  const { player } = keyPlayer();
  const field = keyFocus(player);
  field.closest = (selector) => (selector.split(",").some((s) => s.trim() === ".nsh-dialog-input") ? field : null);
  let focusFlags = null;
  player.wasm.nsh_key = (_code, _mods, focus) => {
    focusFlags = focus;
    return -1;
  };
  globalThis.document.hasFocus = () => true;
  player.lastPointer = "mouse";
  player.pressFocus = null;
  try {
    player.keyDown(keyEvent({ key: "j", code: "KeyJ", preventDefault() {}, stopPropagation() {} }));
    let prevented = false;
    player.mouseDown({ target: field, button: 0, preventDefault() { prevented = true; } });
    assert.notEqual(focusFlags, null, "nsh_key is asked for the pressed key");
    assert.deepEqual(
      { editing: Boolean(focusFlags & 1), prevented },
      { editing: true, prevented: false },
    );
  } finally {
    delete globalThis.document;
  }
});

test("an autoFocus input is focused as the batch that shows it is applied, not after it", () => {
  const { player } = fakePlayer();
  Object.assign(player, {
    views: new Map(),
    changedStacks: new Set(),
    removals: [],
    endLayoutAnimation() {},
  });
  const focused = [];
  const input = (id) => {
    const field = {
      tagName: "INPUT",
      classList: { toggle() {} },
      getAttribute: () => null,
      setAttribute() {},
      removeAttribute() {},
      focus: () => focused.push(id),
    };
    const el = { _id: id, _field: field, isConnected: false, getAttribute: () => null };
    player.views.set(id, el);
    return el;
  };
  // Shown by this batch: focused when it is applied, in the same turn (an
  // event's handler: iOS Safari raises the keyboard only there), and the
  // press's, so the mouse events of a touch leave it there.
  const shown = input(1);
  player.op_x = () => (shown.isConnected = true);
  player.apply([["in", 1, { multiline: false, autoFocus: true }, null], ["x"]]);
  assert.deepEqual(focused, [1]);
  assert.equal(player.pressFocus, shown._field);
  // Shown again: focused once only, as it appeared.
  player.apply([["in", 1, { multiline: false, autoFocus: true }, null]]);
  assert.deepEqual(focused, [1]);
  // Not in the page yet: it waits for the batch that puts it there.
  const later = input(2);
  player.apply([["in", 2, { multiline: false, autoFocus: true }, null]]);
  assert.deepEqual(focused, [1]);
  later.isConnected = true;
  player.apply([]);
  assert.deepEqual(focused, [1, 2]);
  // Removed before it was shown: forgotten.
  input(3);
  player.apply([["in", 3, { multiline: false, autoFocus: true }, null]]);
  player.views.delete(3);
  player.apply([]);
  assert.deepEqual(focused, [1, 2]);
  assert.equal(player.autoFocusing.size, 0);
});

test("an autoFocus input that cannot take the keyboard focus is not focused as it appears", () => {
  const { player } = fakePlayer();
  Object.assign(player, {
    views: new Map(),
    changedStacks: new Set(),
    removals: [],
    endLayoutAnimation() {},
  });
  const focused = [];
  const input = (id) => {
    const field = {
      tagName: "INPUT",
      classList: { toggle() {} },
      getAttribute: () => null,
      setAttribute() {},
      removeAttribute() {},
      focus: () => focused.push(id),
    };
    const el = {
      _id: id,
      _field: field,
      _props: {},
      parentElement: null,
      isConnected: false,
      getAttribute: () => null,
    };
    player.views.set(id, el);
    return el;
  };
  // The input asks before it is in the page, then appears disabled itself
  // or in a disabled view, or no keyboard stop: appearing does not focus it
  // (a one-shot autoFocus is forgotten, not deferred).
  for (const [id, props, parent] of [
    [1, { disabled: true }, null],
    [2, {}, { _props: { disabled: true } }],
    [3, { focusable: false }, null],
  ]) {
    const el = input(id);
    player.apply([["in", id, { multiline: false, autoFocus: true }, null]]);
    el._props = props;
    el.parentElement = parent;
    el.isConnected = true;
    player.apply([]);
  }
  assert.deepEqual(focused, []);
  assert.equal(player.autoFocusing.size, 0);
  // Enabled and focusable, it focuses as before.
  const enabled = input(4);
  enabled.isConnected = true;
  player.apply([["in", 4, { multiline: false, autoFocus: true }, null]]);
  assert.deepEqual(focused, [4]);
  // Inert content cannot take the browser's focus; its no-op call is not
  // remembered as the press's focus.
  const inert = input(5);
  inert.isConnected = true;
  inert.closest = (selector) => (selector === "[inert]" ? inert : null);
  player.apply([["in", 5, { multiline: false, autoFocus: true }, null]]);
  assert.deepEqual(focused, [4]);
  assert.equal(player.pressFocus, enabled._field);
});

test("autoFocus is read only from an input's first configuration", () => {
  const { player } = fakePlayer();
  Object.assign(player, {
    views: new Map(),
    changedStacks: new Set(),
    removals: [],
    endLayoutAnimation() {},
  });
  const focused = [];
  const field = {
    tagName: "INPUT",
    classList: { toggle() {} },
    getAttribute: () => null,
    setAttribute() {},
    removeAttribute() {},
    focus: () => focused.push(1),
  };
  const el = { _id: 1, _field: field, isConnected: true, getAttribute: () => null };
  player.views.set(1, el);
  // Masked as the input mounted (disabled then), the prop's later true
  // value is no new autoFocus: only the first configuration is one.
  player.apply([["in", 1, { multiline: false, autoFocus: false }, null]]);
  player.apply([["in", 1, { multiline: false, autoFocus: true }, null]]);
  assert.deepEqual(focused, []);
  assert.equal(player.autoFocusing?.size ?? 0, 0);
});

test("Return presses a focused pressable, not a focused stop that takes no presses", () => {
  const { player } = fakePlayer();
  player.wasm.nsh_key = () => -1;
  player.modifiersChanged = () => {};
  player.takesKeys = () => true;
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  player.ancestors = () => [];
  const pressed = [];
  player.pressIn = (p) => pressed.push(p.press);
  player.pressOut = () => {};
  player.root = { contains: () => true };
  const key = (focus) => {
    globalThis.document = { activeElement: focus };
    let prevented = false;
    player.keyDown({ key: "Enter", composedPath: () => [], preventDefault: () => (prevented = true), stopPropagation() {} });
    delete globalThis.document;
    return prevented;
  };
  const button = focusView(true, {});
  const chart = focusView(false, { focusable: true });
  assert.equal(key(button), true);
  assert.deepEqual(pressed, [button]);
  assert.equal(key(chart), false);
  assert.deepEqual(pressed, [button]);
});

test("Return and Space press the focused control unless the focus binds them", () => {
  const { player } = fakePlayer();
  // The app binds Return, Space and Mod+Return everywhere but text fields
  // (binding 7), as the native match answers: on a control (focus bit 2)
  // plain Return and Space fire only the focus' own bindings (binding 9,
  // while `own`).
  let own = false;
  player.wasm.nsh_key = (code, mods, focus) => {
    const pressing = (code === keyCode({ key: "Enter" }) || code === keyCode({ key: " " })) && !(mods & 11);
    if (focus & 2 && pressing) return own ? 9 : -1;
    return 7;
  };
  const fired = [];
  player.call = (f) => f({ nsh_key_command: (id) => fired.push(id) });
  player.modifiersChanged = () => {};
  player.takesKeys = () => true;
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  player.ancestors = () => [];
  const pressed = [];
  player.pressIn = (p) => pressed.push(p.press);
  player.pressOut = () => {};
  player.root = { contains: () => true };
  const key = (focus, e) => {
    globalThis.document = { activeElement: focus };
    player.keyDown({ composedPath: () => [], preventDefault() {}, stopPropagation() {}, ...e });
    if (e.key === " ") player.keyUp({ key: " " });
    delete globalThis.document;
  };
  const button = focusView(true, {});
  const chart = focusView(false, { focusable: true });
  // On a button: the button takes them, the app's binding never fires.
  key(button, { key: "Enter" });
  key(button, { key: " " });
  key(button, { key: "Enter", shiftKey: true });
  assert.deepEqual(pressed, [button, button, button]);
  assert.deepEqual(fired, []);
  // With Control or Command held the binding fires, as it does with the
  // focus on no control or on a stop that takes no presses.
  key(button, { key: "Enter", ctrlKey: true });
  key(button, { key: "Enter", metaKey: true });
  key(null, { key: "Enter" });
  key(chart, { key: "Enter" });
  assert.deepEqual(pressed, [button, button, button]);
  assert.deepEqual(fired, [7, 7, 7, 7]);
  // The focus' own binding (a menu button opening its menu) takes them
  // before the press.
  own = true;
  key(button, { key: "Enter" });
  assert.deepEqual(pressed, [button, button, button]);
  assert.deepEqual(fired, [7, 7, 7, 7, 9]);
});

test("Space and the arrow keys stay with a focused video inside a scroll view", () => {
  const { player } = keyPlayer({ interest: () => false });
  const video = keyFocus(player);
  player.scrollKey = () => true;
  try {
    video.closest = (selector) => (selector.includes("video") ? video : null);
    let prevented = false;
    player.keyDown(keyEvent({ key: " ", code: "Space", preventDefault() { prevented = true; }, stopPropagation() {} }));
    assert.equal(prevented, false);
    prevented = false;
    player.keyDown(keyEvent({ key: "ArrowRight", code: "ArrowRight", preventDefault() { prevented = true; }, stopPropagation() {} }));
    assert.equal(prevented, false);
    // The same key on the page still scrolls the view as before.
    video.closest = () => null;
    prevented = false;
    player.keyDown(keyEvent({ key: " ", code: "Space", preventDefault() { prevented = true; }, stopPropagation() {} }));
    assert.equal(prevented, true);
  } finally {
    delete globalThis.document;
  }
});

test("a key a field's own handler took is not the page's shortcut as well", () => {
  const { player } = fakePlayer();
  // The app binds Return and Escape everywhere but text fields (binding 7),
  // as the native match answers.
  player.wasm.nsh_key = (_code, _mods, focus) => (focus & 1 ? -1 : 7);
  const fired = [];
  player.call = (f) => f({ nsh_key_command: (id) => fired.push(id) });
  player.modifiersChanged = () => {};
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  player.ancestors = () => [];
  // A field in the root; once its handler has closed it, the root no longer
  // holds it and the focus is on the body.
  let mounted = true;
  const body = { closest: () => null };
  const field = { ...focusView(false, {}), classList: { contains: () => true }, closest: (selector) => (selector.includes(".nsh-field") ? field : null) };
  const root = { children: [], contains: (el) => mounted && el === field };
  player.root = root;
  globalThis.document = { activeElement: field, body };
  Player.active = player;
  const press = (key, path) => {
    const e = { key, composedPath: () => path, preventDefault() {}, stopPropagation() {} };
    player.keyDown(e);
  };
  try {
    // The key bubbles to the window after the field's handler ran.
    mounted = false;
    document.activeElement = body;
    press("Enter", [field, root, body]);
    press("Escape", [field, root, body]);
    assert.deepEqual(fired, [], "the field's key is not a shortcut too");
    // The same key on the page itself fires it.
    press("Enter", [body]);
    assert.deepEqual(fired, [7]);
  } finally {
    delete globalThis.document;
    Player.active = null;
  }
});

test("Return a shortcut takes does not submit the field as well", () => {
  const { player, sent } = fakePlayer();
  player.modifiersChanged = () => {};
  // The app binds Return in text fields (binding 3, an autocomplete list's)
  // while `bound` says so; otherwise nothing takes it.
  let bound = true;
  player.wasm.nsh_key = (code, _mods, focus) => (bound && code === 256 && focus & 1 ? 3 : -1);
  const listeners = {};
  const field = {
    tagName: "TEXTAREA",
    value: "/rev",
    _count: 4,
    addEventListener: (type, listener) => (listeners[type] = listener),
    blur() {},
  };
  const el = { _id: 9, _events: new Set(["onSubmitEditing"]), _config: { submit: "submit" } };
  player.wireInput(el, field);
  const press = (key, extra = {}) => {
    let prevented = false;
    listeners.keydown({ key, keyCode: 13, isComposing: false, shiftKey: false, altKey: false, preventDefault: () => (prevented = true), ...extra });
    return prevented;
  };
  const submits = () => sent.filter(([name]) => name === "onSubmitEditing").length;
  // Taken: the shortcut's alone (`keyDown` fires it), as on the native platforms.
  assert.equal(press("Enter"), false);
  assert.equal(submits(), 0);
  // Not taken: the field submits as before.
  bound = false;
  assert.equal(press("Enter"), true);
  assert.equal(submits(), 1);
  assert.deepEqual(sent.find(([name]) => name === "onSubmitEditing")[1], { text: "/rev", count: 4 });
});

test("a letter a binding of typed characters takes in a field is not the field's key press", () => {
  const { player, sent } = fakePlayer();
  player.wasm.nsh_key = () => -1;
  // A binding that fires in text (a menu the pointer opened over the
  // field, binding 4) takes letters while `open` says so.
  let open = true;
  const asked = [];
  const text = (ptr, len) => new TextDecoder().decode(new Uint8Array(player.wasm.memory.buffer, ptr, len));
  player.wasm.nsh_key_takes_typed = () => 1;
  player.wasm.nsh_key_typed = (ptr, len, _mods, focus) => {
    asked.push({ text: text(ptr, len), focus });
    return open ? 4 : -1;
  };
  const fired = [];
  player.call = (f) => f({ ...player.wasm, nsh_key_typed_command: (id, ptr, len) => fired.push([id, text(ptr, len)]) });
  player.modifiersChanged = () => {};
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  player.keyFocusView = () => null;
  const body = { closest: () => null };
  const listeners = {};
  const field = {
    tagName: "INPUT",
    value: "ab",
    _count: 2,
    classList: { contains: () => true },
    closest: (selector) => (selector.includes(".nsh-field") ? field : null),
    addEventListener: (type, listener) => (listeners[type] = listener),
  };
  const root = { children: [], contains: (el) => el === field };
  player.root = root;
  player.wireInput({ _id: 9, _events: new Set(["onKeyPress"]), _config: {} }, field);
  globalThis.document = { activeElement: field, body };
  Player.active = player;
  const press = (key) => {
    const e = {
      key,
      code: "KeyS",
      defaultPrevented: false,
      composedPath: () => [field, root, body],
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {},
    };
    listeners.keydown(e);
    player.keyDown(e);
    return e.defaultPrevented;
  };
  const keyPresses = () => sent.filter(([name]) => name === "onKeyPress").length;
  try {
    // Taken: the binding's alone, matched once, while the field edits.
    assert.equal(press("s"), true);
    assert.deepEqual(fired, [[4, "s"]]);
    assert.deepEqual(asked, [{ text: "s", focus: 1 }]);
    assert.equal(keyPresses(), 0);
    // Not taken: the field types it and reports its key press.
    open = false;
    assert.equal(press("t"), false);
    assert.deepEqual(fired, [[4, "s"]]);
    assert.equal(keyPresses(), 1);
  } finally {
    delete globalThis.document;
    Player.active = null;
  }
});

test("a submit that rebinds Return does not fire the new binding on the same key", () => {
  const { player, sent } = fakePlayer();
  // The app binds Return outside text fields (binding 7) until the field
  // submits, then everywhere: the submit rebinds the key it handles.
  let everywhere = false;
  player.wasm.nsh_key = (code, _mods, focus) => (code === keyCode({ key: "Enter" }) && (everywhere || !(focus & 1)) ? 7 : -1);
  const event = player.event.bind(player);
  player.event = (id, name, payload) => {
    event(id, name, payload);
    if (name === "onSubmitEditing") everywhere = true;
  };
  const fired = [];
  player.call = (f) => f({ ...player.wasm, nsh_key_command: (id) => fired.push(id) });
  player.modifiersChanged = () => {};
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  const body = { closest: () => null };
  const listeners = {};
  const field = {
    tagName: "INPUT",
    value: "hello",
    _count: 5,
    classList: { contains: () => true },
    closest: (selector) => (selector.includes(".nsh-field") ? field : null),
    addEventListener: (type, listener) => (listeners[type] = listener),
    // Submitting leaves the field (`blurAndSubmit`).
    blur: () => (document.activeElement = body),
  };
  const root = { children: [], contains: (el) => el === field };
  player.root = root;
  player.wireInput({ _id: 9, _events: new Set(["onSubmitEditing"]), _config: {} }, field);
  globalThis.document = { activeElement: field, body };
  Player.active = player;
  try {
    // One Return in the field: its own handler, then the window's.
    const e = {
      key: "Enter",
      keyCode: 13,
      defaultPrevented: false,
      composedPath: () => [field, root, body],
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {},
    };
    listeners.keydown(e);
    player.keyDown(e);
    assert.equal(sent.filter(([name]) => name === "onSubmitEditing").length, 1);
    assert.deepEqual(fired, [], "the submitted key is not the new binding's too");
    // The next Return, on the page, fires the new binding.
    const next = { key: "Enter", composedPath: () => [body], preventDefault() {}, stopPropagation() {} };
    player.keyDown(next);
    assert.deepEqual(fired, [7]);
  } finally {
    delete globalThis.document;
    Player.active = null;
  }
});

test("selectTextOnFocus selects the text on focus and keeps a press's own selection", () => {
  const { player } = fakePlayer();
  player.setState = () => {};
  player.caretMoved = () => {};
  const reported = [];
  player.event = (_, name, value) => name === "onSelectionChange" && reported.push([value.start, value.end]);
  globalThis.document = { activeElement: null };
  try {
    for (const tagName of ["INPUT", "TEXTAREA"]) {
      reported.length = 0;
      const listeners = {};
      const field = {
        tagName,
        value: "Hello",
        selectionStart: 0,
        selectionEnd: 0,
        addEventListener: (type, listener) => (listeners[type] = listener),
        setSelectionRange(start, end) {
          this.selectionStart = start;
          this.selectionEnd = end;
        },
      };
      const el = { _id: 4, _events: new Set(["onSelectionChange"]), _config: { selectTextOnFocus: true } };
      player.wireInput(el, field);
      const focus = () => {
        listeners.focus();
        document.activeElement = field;
      };
      const blur = () => {
        listeners.blur();
        document.activeElement = null;
      };
      // A press: its pointerdown focuses an unfocused field, the browser
      // places the caret (or the drag's range), then its mouseup.
      const press = ({ shiftKey = false, caret = [2, 2] } = {}) => {
        const focused = document.activeElement === field;
        listeners.pointerdown({ shiftKey });
        if (!focused) focus();
        field.setSelectionRange(...caret);
        listeners.pointerup();
        let prevented = false;
        listeners.mouseup({ preventDefault: () => (prevented = true) });
        return prevented;
      };
      const selection = () => [field.selectionStart, field.selectionEnd];

      // Focus without a press (Tab, `ref.focus()`, `autoFocus`) selects all, reported.
      focus();
      assert.deepEqual(selection(), [0, 5]);
      assert.deepEqual(reported.at(-1), [0, 5]);
      // A click on the focused field places the caret.
      assert.equal(press(), false);
      assert.deepEqual(selection(), [2, 2]);
      blur();
      // A click that focuses selects all over the caret its mouseup would place.
      assert.equal(press(), true);
      assert.deepEqual(selection(), [0, 5]);
      assert.deepEqual(reported.at(-1), [0, 5]);
      blur();
      // A drag's range is kept.
      assert.equal(press({ caret: [1, 3] }), false);
      assert.deepEqual(selection(), [1, 3]);
      blur();
      // A Shift-click's selection is kept.
      assert.equal(press({ shiftKey: true, caret: [0, 2] }), false);
      assert.deepEqual(selection(), [0, 2]);
      blur();
      // Without the prop, focus leaves the selection alone.
      el._config = { selectTextOnFocus: false };
      field.setSelectionRange(1, 1);
      focus();
      assert.deepEqual(selection(), [1, 1]);
      blur();
      assert.equal(press(), false);
      assert.deepEqual(selection(), [2, 2]);
      blur();
    }
  } finally {
    delete globalThis.document;
  }
});

test("an email field selects its text on focus and from setSelection", () => {
  const { player } = fakePlayer();
  Object.assign(player, { setState() {}, caretMoved() {}, event() {} });
  globalThis.document = { activeElement: null };
  try {
    const listeners = {};
    let selected = 0;
    const field = {
      tagName: "INPUT",
      type: "email",
      value: "a@b.c",
      addEventListener: (type, listener) => (listeners[type] = listener),
      setSelectionRange() { throw new Error("an email field has no ranges"); },
      select: () => selected++,
    };
    const el = { _id: 4, _events: new Set(), _config: { selectTextOnFocus: true }, _field: field };
    player.views = new Map([[4, el]]);
    player.wireInput(el, field);
    listeners.focus();
    player.op_cmd(["cmd", 4, "setSelection", 0, 5]);
    player.op_cmd(["cmd", 4, "setSelection", 1, 2]);
    assert.equal(selected, 2);
  } finally {
    delete globalThis.document;
  }
});

/** A player whose core answers are `interest` — whether the focused view's
 * logical ancestry hears or captures keys — and `capture` — whether this
 * transition is taken. `calls` keeps the canonical stroke, direction, raw
 * logical key and DOM code of the transitions that reached the engine;
 * `asked` counts interest queries. */
function keyPlayer({ interest = () => true, capture = () => false } = {}) {
  const { player } = fakePlayer();
  const calls = [];
  let asked = 0;
  let last = false;
  player.wasm.nsh_key = () => -1;
  player.wasm.nsh_key_interest = () => {
    asked++;
    return interest() ? 1 : 0;
  };
  player.wasm.nsh_key_event = (id, down, stroke, key, keyLen, code, codeLen, modifiers, repeat, time) => {
    calls.push({ id, down, stroke, modifiers, key: key.slice(0, keyLen), code: code.slice(0, codeLen), repeat, time });
    last = capture(calls[calls.length - 1]);
    return -1;
  };
  player.wasm.nsh_key_captured = () => (last ? 1 : 0);
  player.call = (f) => f(player.wasm);
  player.withStrings = (strings, f) => f(...strings.flatMap((s) => [s, s.length]));
  player.modifiersChanged = () => {};
  player.takesKeys = () => true;
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  player.pressIn = (p) => {
    p.pressed = true;
  };
  player.pressOut = () => {};
  player.setState = () => {};
  return { player, calls, asked: () => asked };
}

/** A focused view of `events` under the player's root. */
function keyFocus(player, events = []) {
  const view = {
    _id: 7,
    _events: new Set(events),
    _props: {},
    closest: () => null,
  };
  const root = { _id: 1, _events: new Set(), parentNode: null, contains: (el) => el === view };
  view.parentNode = root;
  player.root = root;
  player.viewOf = () => view;
  player.ancestors = (el) => (el === root ? [root] : [el, root]);
  globalThis.document = { activeElement: view, body: {} };
  return view;
}

function keyEvent(fields) {
  const path = [];
  for (let node = document.activeElement; node; node = node.parentNode) path.push(node);
  return { ...fields, composedPath: () => path };
}

test("the core's logical interest decides whether a key becomes an event", () => {
  const { player, calls, asked } = keyPlayer({ interest: () => false });
  // A DOM listener is not the logical tree's answer: an overlay's ancestors
  // are not its DOM ones.
  keyFocus(player, ["onKeyDown"]);
  try {
    player.keyDown(keyEvent({ key: "a", code: "KeyA", preventDefault() {}, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: "a", code: "KeyA", preventDefault() {}, stopPropagation() {} }));
    assert.equal(asked(), 2, "each transition asks the core once");
    assert.deepEqual(calls, [], "nothing interested builds no KeyEvent");
  } finally {
    delete globalThis.document;
  }
});

test("an interested view hears each transition once, an uncaptured key leaving the default", () => {
  const { player, calls } = keyPlayer();
  keyFocus(player, []);
  try {
    let prevented = false;
    player.keyDown(keyEvent({ key: "End", code: "Numpad1", preventDefault() { prevented = true; }, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: "End", code: "Numpad1", preventDefault() {}, stopPropagation() {} }));
    assert.equal(prevented, false);
    // One transition, not one call per DOM ancestor.
    assert.deepEqual(calls.map((c) => [c.id, c.down]), [[7, 1], [7, 0]]);
    assert.deepEqual(calls.map((c) => [c.key, c.code]), [["End", "Numpad1"], ["End", "Numpad1"]]);
  } finally {
    delete globalThis.document;
  }
});

test("the raw key event carries the time the browser saw the key", () => {
  const { player, calls } = keyPlayer();
  keyFocus(player, []);
  try {
    player.keyDown(keyEvent({ key: "a", code: "KeyA", timeStamp: 1000.25, preventDefault() {}, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: "a", code: "KeyA", timeStamp: 1480.75, preventDefault() {}, stopPropagation() {} }));
    // `timeStamp` is on `performance.now()`'s clock, as the touches' time.
    assert.deepEqual(calls.map((c) => c.time), [1000.25, 1480.75]);
  } finally {
    delete globalThis.document;
  }
});

test("the raw key event carries AltGraph in the modifier bits it hands the engine", () => {
  const { player, calls } = keyPlayer();
  keyFocus(player, []);
  try {
    const altGraph = { getModifierState: (m) => m === "AltGraph" };
    // AltGr is Ctrl and Alt with AltGraph (bits 1, 2 and 16).
    player.keyDown(keyEvent({ key: "@", code: "KeyQ", ctrlKey: true, altKey: true, ...altGraph, preventDefault() {}, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: "@", code: "KeyQ", ctrlKey: true, altKey: true, ...altGraph, preventDefault() {}, stopPropagation() {} }));
    // A plain Alt, and an event without `getModifierState`, leave it out.
    player.keyDown(keyEvent({ key: "a", code: "KeyA", altKey: true, getModifierState: () => false, preventDefault() {}, stopPropagation() {} }));
    player.keyDown(keyEvent({ key: "a", code: "KeyA", shiftKey: true, preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(calls.map((c) => c.modifiers), [1 | 2 | 16, 1 | 2 | 16, 2, 4]);
  } finally {
    delete globalThis.document;
  }
});

test("the raw key event reports the browser's own key and code, empty when it names none", () => {
  const { player, calls } = keyPlayer();
  keyFocus(player, []);
  try {
    // The layout's own character and its repeat mark, with a code the page
    // does not name.
    player.keyDown(keyEvent({ key: "é", repeat: true, preventDefault() {}, stopPropagation() {} }));
    // A key the browser does not name at all.
    player.keyDown(keyEvent({ key: "", preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(calls.map((c) => [c.key, c.code, c.repeat]), [
      ["é", "", 1],
      ["Unidentified", "", 0],
    ]);
  } finally {
    delete globalThis.document;
  }
});

test("capture matches the shortcut key the page reports, not the DOM code's US character", () => {
  const { player, calls } = keyPlayer();
  keyFocus(player, []);
  try {
    // AZERTY: `z` types z on the KeyW position.
    player.keyDown(keyEvent({ key: "z", code: "KeyW", preventDefault() {}, stopPropagation() {} }));
    // A named key with an unrelated code stays that named key.
    player.keyDown(keyEvent({ key: "End", code: "Numpad1", preventDefault() {}, stopPropagation() {} }));
    // Shift+/ still names `/` (with Shift), as the keymap does.
    player.keyDown(keyEvent({ key: "?", code: "Slash", shiftKey: true, preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(calls.map((c) => [c.stroke, c.modifiers, c.key, c.code]), [
      [keyCode({ key: "z", code: "KeyW" }), 0, "z", "KeyW"],
      [keyCode({ key: "End", code: "Numpad1" }), 0, "End", "Numpad1"],
      [keyCode({ key: "?", code: "Slash", shiftKey: true }), 4, "?", "Slash"],
    ]);
  } finally {
    delete globalThis.document;
  }
});

test("a captured key takes the default and never presses the focused control", () => {
  const { player, calls } = keyPlayer({ capture: () => true });
  const view = keyFocus(player, []);
  view._pressable = true;
  const pressed = [];
  player.pressIn = (p) => {
    p.pressed = true;
    pressed.push(p.press);
  };
  try {
    let prevented = false, stopped = false;
    player.keyDown(keyEvent({ key: " ", code: "Space", preventDefault() { prevented = true; }, stopPropagation() { stopped = true; } }));
    assert.equal(calls.length, 1);
    assert.deepEqual(pressed, [], "a captured Space arms nothing");
    assert.equal(player.keyPress, undefined);
    assert.equal(prevented, true);
    assert.equal(stopped, true);
  } finally {
    delete globalThis.document;
  }
});

test("a captured release cancels the press an uncaptured Space armed", () => {
  // Space with no Shift is not captured; the release with Shift is.
  const { player, calls } = keyPlayer({ capture: (c) => c.down === 0 && (c.modifiers & 4) !== 0 });
  const view = keyFocus(player, []);
  view._pressable = true;
  view._tracked = 1;
  const pressed = [];
  const states = [];
  player.pressIn = (p) => {
    p.pressed = true;
    pressed.push("in");
  };
  player.pressOut = (p, inside) => pressed.push(inside ? "out" : "cancel");
  player.setState = (el, bit, on) => states.push(on);
  try {
    player.keyDown(keyEvent({ key: " ", code: "Space", preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(pressed, ["in"]);
    assert.notEqual(player.keyPress, undefined);
    let prevented = false;
    player.keyUp(keyEvent({ key: " ", code: "Space", shiftKey: true, preventDefault() { prevented = true; }, stopPropagation() {} }));
    assert.equal(prevented, true, "the captured release is consumed");
    assert.equal(player.keyPress, null);
    assert.deepEqual(pressed, ["in", "cancel"], "no onPress");
    assert.deepEqual(states, [true, false], "the pressed state clears");
    // A plain release still activates.
    player.keyDown(keyEvent({ key: " ", code: "Space", preventDefault() {}, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: " ", code: "Space", preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(pressed, ["in", "cancel", "in", "out"]);
    assert.deepEqual(calls.map((c) => c.down), [1, 0, 1, 0]);
  } finally {
    delete globalThis.document;
  }
});

test("a key no binding took types its text for the bindings of typed characters", () => {
  const { player, calls } = keyPlayer();
  try {
    keyFocus(player, ["keyDown"]);
    const asked = [];
    const fired = [];
    player.wasm.nsh_key_takes_typed = () => 1;
    player.wasm.nsh_key_typed = (text, len, mods, focus, repeat, apple) => {
      asked.push({ text: text.slice(0, len), mods, focus });
      return text === "ö" ? -1 : 4;
    };
    player.wasm.nsh_key_typed_command = (id, text, len) => fired.push([id, text.slice(0, len)]);
    const press = (fields) => {
      let prevented = false;
      player.keyDown(keyEvent({ preventDefault() { prevented = true; }, stopPropagation() {}, ...fields }));
      return prevented;
    };
    // Shift's capital and another layout's letter, in their case.
    assert.equal(press({ key: "A", code: "KeyA", shiftKey: true }), true);
    assert.equal(press({ key: "ж", code: "KeyF" }), true);
    assert.deepEqual(fired, [[4, "A"], [4, "ж"]]);
    assert.equal(asked[0].mods, 4);
    // AltGr is reported as such.
    press({ key: "@", code: "KeyQ", ctrlKey: true, altKey: true, getModifierState: (m) => m === "AltGraph" });
    assert.equal(asked[asked.length - 1].mods, 1 | 2 | 16);
    // Named keys, composing keys and IME's 229 never ask.
    const before = asked.length;
    press({ key: "Enter", code: "Enter" });
    press({ key: "a", code: "KeyA", isComposing: true });
    press({ key: "Process", code: "KeyA", keyCode: 229 });
    press({ key: "Dead", code: "Quote" });
    assert.equal(asked.length, before);
    // Text no binding takes goes on as a raw key.
    const raw = calls.length;
    assert.equal(press({ key: "ö", code: "Semicolon" }), false);
    assert.equal(calls.length, raw + 1);
    // Without bindings of typed characters, nothing is asked.
    player.wasm.nsh_key_takes_typed = () => 0;
    press({ key: "b", code: "KeyB" });
    assert.equal(asked.length, before + 1);
  } finally {
    delete globalThis.document;
  }
});

test("native editors keep their keys, and shortcuts come before raw events", () => {
  const { player, calls, asked } = keyPlayer({ capture: () => true });
  const view = keyFocus(player, ["onKeyDown"]);
  try {
    view.closest = (selector) => (selector.includes("nsh-field") ? view : null);
    player.keyDown(keyEvent({ key: "a", code: "KeyA", preventDefault() {}, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: "a", code: "KeyA", preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(calls, []);
    assert.equal(asked(), 0);
    // A contenteditable element is an editor's too.
    view.closest = () => null;
    view.isContentEditable = true;
    player.keyDown(keyEvent({ key: "a", code: "KeyA", preventDefault() {}, stopPropagation() {} }));
    player.keyUp(keyEvent({ key: "a", code: "KeyA", preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(calls, []);
    delete view.isContentEditable;
    // A composing key is the input method's, not a raw transition.
    player.keyDown(keyEvent({ key: "a", isComposing: true, preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(calls, []);
    // The app's shortcut takes the key before the raw notification.
    const fired = [];
    player.wasm.nsh_key = () => 5;
    player.wasm.nsh_key_command = (id) => fired.push(id);
    let prevented = false;
    player.keyDown(keyEvent({ key: "s", code: "KeyS", metaKey: true, preventDefault() { prevented = true; }, stopPropagation() {} }));
    assert.deepEqual(calls, []);
    assert.equal(asked(), 0);
    assert.deepEqual(fired, [5]);
    assert.equal(prevented, true);
  } finally {
    delete globalThis.document;
  }
});

test("a Return that ends an input method's composition fires no shortcut", () => {
  const { player } = keyPlayer();
  keyFocus(player);
  const fired = [];
  player.wasm.nsh_key = () => 5;
  player.wasm.nsh_key_command = (id) => fired.push(id);
  try {
    player.keyDown(keyEvent({ key: "Enter", code: "Enter", keyCode: 229, isComposing: false, preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(fired, []);
    player.keyDown(keyEvent({ key: "Enter", code: "Enter", keyCode: 13, isComposing: false, preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(fired, [5]);
  } finally {
    delete globalThis.document;
  }
});

test("an Escape that ends an input method's composition leaves the open dialog alone", () => {
  const { player } = keyPlayer();
  keyFocus(player);
  let cancelled = 0;
  player.dialogs = [{ _cancel: () => cancelled++ }];
  try {
    player.keyDown(keyEvent({ key: "Escape", code: "Escape", keyCode: 229, isComposing: false, preventDefault() {}, stopPropagation() {} }));
    assert.equal(cancelled, 0);
    player.keyDown(keyEvent({ key: "Escape", code: "Escape", keyCode: 27, isComposing: false, preventDefault() {}, stopPropagation() {} }));
    assert.equal(cancelled, 1);
  } finally {
    delete globalThis.document;
  }
});

test("a replaced app's open alert does not take the next app's keys", () => {
  // `stop` cancels the frame it asked for; node has no frames.
  globalThis.cancelAnimationFrame ??= () => {};
  const { player } = keyPlayer();
  const view = keyFocus(player);
  view._pressable = true;
  let cancelled = 0;
  player.dialogs = [{ _cancel: () => cancelled++ }];
  const pressed = [];
  player.pressIn = (p) => pressed.push(p.press);
  player.pressOut = () => {};
  try {
    // The app is replaced while its alert is open, as `reset` does.
    player.stop();
    assert.deepEqual(player.dialogs ?? [], [], "the replaced app's alert is forgotten");
    player.keyDown(keyEvent({ key: "Escape", code: "Escape", keyCode: 27, isComposing: false, preventDefault() {}, stopPropagation() {} }));
    assert.equal(cancelled, 0, "Escape no longer cancels the replaced app's alert");
    player.keyDown(keyEvent({ key: "Enter", code: "Enter", keyCode: 13, isComposing: false, preventDefault() {}, stopPropagation() {} }));
    assert.deepEqual(pressed, [view], "Return presses the next app's focused control");
  } finally {
    delete globalThis.document;
  }
});

test("on a Mac, Cmd+Left goes back in the app when it keeps no history entries", async () => {
  // `APPLE` is read from `navigator` as nsh.js imports, so this copy sees a
  // Mac wherever the test itself runs.
  const mac = `const navigator = { platform: "MacIntel", userAgentData: undefined };\n`;
  const { Player: MacPlayer } = await import(
    `data:text/javascript,${encodeURIComponent(`${mac}${source}\nexport { Player, keyCode, runtimeSheet, charLength, clipChars, webNetwork, imageDensity };`)}`
  );
  const { player } = keyPlayer();
  // The same player, its methods from the copy that sees a Mac.
  Object.setPrototypeOf(player, MacPlayer.prototype);
  player.history = false;
  const backs = [];
  player.back = () => {
    backs.push("back");
    return true;
  };
  keyFocus(player);
  const press = (fields) => {
    let prevented = false;
    player.keyDown(keyEvent({ preventDefault() { prevented = true; }, stopPropagation() {}, ...fields }));
    return prevented;
  };
  try {
    assert.equal(press({ key: "ArrowLeft", code: "ArrowLeft", metaKey: true }), true);
    assert.deepEqual(backs, ["back"], "Cmd+Left goes back in the app");
    assert.equal(press({ key: "[", code: "BracketLeft", metaKey: true }), true);
    assert.deepEqual(backs, ["back", "back"], "Cmd+[ still goes back");
    // These stay the browser's: no app back, no default taken.
    for (const fields of [
      { key: "ArrowLeft", code: "ArrowLeft", metaKey: true, shiftKey: true },
      { key: "ArrowLeft", code: "ArrowLeft", ctrlKey: true },
    ]) {
      assert.equal(press(fields), false);
    }
    assert.deepEqual(backs, ["back", "back"], "the other combinations are the browser's");
  } finally {
    delete globalThis.document;
  }
});

/**
 * Runs `f` in a page with a window of 1280 × 720 whose system UI covers 44
 * points at the top and 34 at the bottom; `f` gets the `ResizeObserver`s
 * made meanwhile.
 */
function inPage(f) {
  const observers = [];
  const page = {
    innerWidth: 1280,
    innerHeight: 720,
    getComputedStyle: () => ({ paddingTop: "44px", paddingRight: "0px", paddingBottom: "34px", paddingLeft: "0px" }),
    getSelection: () => null,
    document: { activeElement: null, body: {} },
    requestAnimationFrame: () => 0,
    ResizeObserver: class {
      constructor(callback) {
        this.callback = callback;
        observers.push(this);
      }
      observe() {}
      unobserve() {}
    },
  };
  Object.assign(globalThis, page);
  try {
    f(observers);
  } finally {
    for (const name of Object.keys(page)) delete globalThis[name];
  }
}

/**
 * A player presenting dialogs over the window (`viewportDialogs`) or over
 * its container: 320 × 240 at (100, 400) in the window. `reported` holds
 * what `nsh_root_size` got.
 */
function dialogPlayer(viewportDialogs) {
  const { player, sent } = fakePlayer();
  const reported = [];
  player.wasm.nsh_root_size = (...args) => {
    reported.push(args);
    return -1;
  };
  Object.assign(player, {
    viewportDialogs,
    size: [320, 240],
    safeProbe: {},
    pointers: new Map(),
    root: {
      getBoundingClientRect: () => ({ left: 100, top: 400, right: 420, bottom: 640 }),
      // Moving a popover in the DOM takes it out of the top layer.
      append: (el) => el.hidePopover(),
      contains: () => false,
    },
    scopeFocus() {},
    syncHistorySoon() {},
    dropLeftWith() {},
  });
  return { player, sent, reported };
}

/**
 * A modal's (or an alert's) element, `width` × `height` while it is in the
 * top layer, where the CSS sizes it; `shown` logs each time it goes there.
 */
function dialogView(id, width, height, shown = []) {
  const classes = new Set();
  let open = false;
  return {
    _id: id,
    _kind: "modal",
    style: {},
    isConnected: true,
    listeners: [],
    classList: { add: (name) => classes.add(name), contains: (name) => classes.has(name) },
    setAttribute() {},
    addEventListener(type, _listener, options) {
      this.listeners.push([type, options]);
    },
    get clientWidth() {
      return open ? width : 0;
    },
    get clientHeight() {
      return open ? height : 0;
    },
    matches: (selector) => selector === ":popover-open" && open,
    showPopover() {
      open = true;
      shown.push(id);
    },
    hidePopover() {
      open = false;
    },
    resize(w, h) {
      [width, height] = [w, h];
    },
  };
}

test("a dialog over the window lays out at the window's size and safe area, wherever the container is", () => {
  inPage(() => {
    const { player, reported } = dialogPlayer(true);
    const dialog = dialogView(7, 1280, 720);
    player.present(dialog);
    assert.deepEqual(reported, [[7, 1280, 720, 44, 0, 34, 0]]);
    assert.equal(dialog.popover, "manual");
    assert.ok(dialog.classList.contains("nsh-viewport"));
    // The browser waits for blocking wheel listeners only over the boxes of
    // the elements that have them: the layer needs one of its own.
    assert.deepEqual(dialog.listeners, [["wheel", { passive: false }]]);
    // The CSS places it: no frame of the container's.
    assert.equal(dialog.style.width, undefined);
    assert.equal(dialog.style.transform, "translateY(720px)", "it slides in from the window's bottom edge");
  });
});

test("a dialog over the container keeps the container's size, place and safe area", () => {
  inPage(() => {
    const { player, reported } = dialogPlayer(false);
    const dialog = dialogView(7, 1280, 720);
    player.present(dialog);
    assert.deepEqual(reported, [[7, 320, 240, 0, 0, 0, 0]]);
    assert.equal(dialog.popover, undefined);
    const s = dialog.style;
    assert.deepEqual([s.left, s.top, s.width, s.height], ["0px", "0px", "320px", "240px"]);
    assert.equal(s.transform, "translateY(240px)");
  });
});

test("a dialog over the window follows the window's size, scroll bars included", () => {
  inPage((observers) => {
    const { player, reported } = dialogPlayer(true);
    const dialog = dialogView(7, 1280, 720);
    player.present(dialog);
    const [observer] = observers;
    // The page grew a scroll bar: no `resize`, a narrower top layer.
    dialog.resize(1265, 720);
    observer.callback([{ target: dialog }]);
    assert.deepEqual(reported.at(-1), [7, 1265, 720, 44, 0, 34, 0]);
    observer.callback([{ target: dialog }]);
    assert.equal(reported.length, 2, "an unchanged size is not reported again");
    dialog._leaving = true;
    dialog.resize(800, 600);
    observer.callback([{ target: dialog }]);
    assert.equal(reported.length, 2, "nor is a leaving dialog's");
  });
});

test("alerts stay above a dialog presented over the window after them", () => {
  inPage(() => {
    const shown = [];
    const { player } = dialogPlayer(true);
    const alert = dialogView(2, 1280, 720, shown);
    player.raise(alert);
    player.dialogs = [alert];
    player.present(dialogView(7, 1280, 720, shown));
    assert.deepEqual(shown, [2, 7, 2]);
  });
});

test("an alert describes its message, unless the message is its title", () => {
  const saved = globalThis.document;
  globalThis.document = {
    activeElement: null,
    body: {},
    createElement: (tag) => {
      const el = Object.assign(fakeElement(tag), { focus() {} });
      el.classList.add = () => {};
      Object.defineProperty(el, "firstChild", { get() { return this.childNodes[0] ?? null; } });
      return el;
    },
  };
  try {
    const { player } = fakePlayer();
    Object.assign(player, {
      root: { contains: () => false, append() {} },
      scopeFocus() {},
      viewportDialogs: false,
      dialogs: [],
    });
    const open = (title, message, sheet = false) => {
      player.dialog(7, title, message, ["Cancel"], ["cancel"], true, sheet);
      return player.dialogs.at(-1).childNodes[0];
    };
    const alert = open("Delete the project?", "This cannot be undone.");
    const text = alert.childNodes.find((el) => el.localName === "p");
    assert.equal(text.textContent, "This cannot be undone.");
    assert.ok(alert.getAttribute("aria-describedby"));
    assert.equal(alert.getAttribute("aria-describedby"), text.getAttribute("id"));

    const untitled = open(null, "This cannot be undone.");
    assert.equal(untitled.getAttribute("aria-describedby"), null);
    assert.equal(untitled.getAttribute("aria-label"), "This cannot be undone.");

    const sheet = open("Delete the project?", "This cannot be undone.", true);
    const head = sheet.childNodes[0].childNodes[0];
    const span = head.childNodes.find((el) => el.localName === "span");
    assert.equal(span.textContent, "This cannot be undone.");
    assert.ok(sheet.getAttribute("aria-describedby"));
    assert.equal(sheet.getAttribute("aria-describedby"), span.getAttribute("id"));

    const untitledSheet = open(null, "This cannot be undone.", true);
    assert.equal(untitledSheet.getAttribute("aria-describedby"), null);
    assert.equal(untitledSheet.getAttribute("aria-label"), "This cannot be undone.");
  } finally {
    globalThis.document = saved;
  }
});

test("a press in a dialog over the window reports its place in the window", () => {
  inPage(() => {
    for (const [viewport, pagePosition] of [[true, { x: 642, y: 321 }], [false, { x: 542, y: -79 }]]) {
      const { player, sent } = dialogPlayer(viewport);
      const dialog = dialogView(7, 1280, 720);
      const button = {
        _id: 9,
        _events: new Set(["onPress"]),
        _props: {},
        _tracked: 0,
        getBoundingClientRect: () => ({ left: 600, top: 300, right: 700, bottom: 340 }),
        closest: (selector) => (selector === ".nsh-modal.nsh-viewport" ? dialog : null),
      };
      player.editable = () => false;
      player.viewOf = () => button;
      player.ancestors = () => [button];
      player.pointerDown({ pointerId: 1, pointerType: "touch", button: 0, clientX: 640, clientY: 320, target: button });
      // Released elsewhere on the page: still in the dialog's coordinates.
      player.pointerUp({ pointerId: 1, clientX: 642, clientY: 321, target: {} }, false);
      const [, payload] = sent.find(([name]) => name === "onPress");
      assert.deepEqual(payload.position, { x: 42, y: 21 });
      assert.deepEqual(payload.pagePosition, pagePosition);
    }
  });
});

test("a press on a text field is its input's, after the focus it gives", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  inPage(() => {
    globalThis.document.elementFromPoint = () => null;
    globalThis.document.hasFocus = () => true;
    const { player, sent } = dialogPlayer(false);
    const focused = [];
    const field = {
      classList: { contains: (name) => name === "nsh-field" },
      closest: () => null,
      focus: () => focused.push("field"),
    };
    player.editable = (target) => target === field;
    const view = (id, events, input) => ({
      _id: id,
      _events: new Set(events),
      _props: {},
      _tracked: 0,
      _field: input ? field : undefined,
      getBoundingClientRect: () => ({ left: 600, top: 300, right: 700, bottom: 340 }),
      closest: () => null,
    });
    const row = view(8, ["onPress"], false);
    const listening = view(9, ["onPress"], true);
    const quiet = view(10, [], true);
    /** Presses `input` (in a pressable row) with `pointerType`, on its
     * field or on the padding around it (`at` the input itself). */
    const press = (input, pointerType, at = field) => {
      sent.length = 0;
      player.viewOf = (target) => (target === field || target === input ? input : null);
      player.ancestors = () => [input, row];
      const e = { pointerId: 1, pointerType, button: 0, buttons: 1, clientX: 640, clientY: 320, target: at };
      player.pointerDown(e);
      player.pointerUp({ ...e, buttons: 0 }, false);
      return sent.map(([name]) => name);
    };
    // A click focuses the field as it goes down: the input hears the press
    // as it ends, the row around it nothing; so on the padding around the
    // field.
    globalThis.document.activeElement = field;
    assert.deepEqual(press(listening, "mouse"), ["onPress"]);
    assert.deepEqual(press(listening, "mouse", listening), ["onPress"]);
    // A click whose focus went elsewhere (the app moved it) is pressed all
    // the same: it waits for nothing.
    globalThis.document.activeElement = null;
    assert.deepEqual(press(listening, "mouse"), ["onPress"]);
    assert.equal(player.fieldPress, null);
    // An input that does not listen leaves the press to no one, on its
    // field or around it.
    assert.deepEqual(press(quiet, "mouse"), []);
    assert.deepEqual(press(quiet, "mouse", quiet), []);
    assert.deepEqual(press(quiet, "touch"), []);
    assert.deepEqual(press(quiet, "touch", quiet), []);
    // A tap on an unfocused field: the browser focuses it after the finger
    // lifts, and the press follows that focus, once.
    assert.deepEqual(press(listening, "touch"), []);
    player.fieldPressed(field);
    player.fieldPressed(field);
    assert.deepEqual(sent.map(([name]) => name), ["onPress"]);
    // So does one on the padding around the field.
    assert.deepEqual(press(listening, "touch", listening), []);
    player.fieldPressed(field);
    assert.deepEqual(sent.map(([name]) => name), ["onPress"]);
    // A tap whose focus did not come is pressed by its click on the input.
    assert.deepEqual(press(listening, "touch"), []);
    player.fieldClicked({ target: listening });
    assert.deepEqual(sent.map(([name]) => name), ["onPress"]);
    // One whose focus never came is dropped by the next press, by a click
    // elsewhere, or once the mouse events of its tap are over: a focus
    // that comes later reports none.
    assert.deepEqual(press(listening, "touch"), []);
    player.pointerDown({ pointerId: 2, pointerType: "touch", button: 0, clientX: 10, clientY: 10, target: {} });
    player.fieldPressed(field);
    assert.deepEqual(press(listening, "touch"), []);
    player.fieldClicked({ target: {} });
    player.fieldPressed(field);
    assert.deepEqual(press(listening, "touch"), []);
    t.mock.timers.tick(999);
    assert.notEqual(player.fieldPress, null);
    t.mock.timers.tick(1);
    player.fieldPressed(field);
    assert.deepEqual(sent, []);
    // The mouse down of a press on the padding around a field gives the
    // field the focus, and no view around it does.
    let prevented = false;
    player.mouseDown({ target: listening, button: 0, preventDefault: () => (prevented = true) });
    assert.ok(prevented);
    assert.deepEqual(focused, ["field"]);
  });
});

test("a click with no pointer presses the view it lands on, once", () => {
  inPage(() => {
    globalThis.document.elementFromPoint = () => null;
    globalThis.document.hasFocus = () => true;
    const { player, sent } = dialogPlayer(false);
    const view = (id, events, props = {}, up = null) => ({
      _id: id,
      _events: new Set(events),
      _props: props,
      _tracked: 0,
      up,
      getBoundingClientRect: () => ({ left: 600, top: 300, right: 700, bottom: 340 }),
      closest: () => null,
    });
    player.editable = () => false;
    player.viewOf = (target) => target;
    player.ancestors = (v) => (v.up ? [v, v.up] : [v]);
    const button = view(9, ["onPressIn", "onPressOut", "onPress"]);
    const click = (target, detail = 0, keys = {}) => player.clickPress({ detail, button: 0, target, ...keys });
    const presses = () => sent.splice(0).filter(([name]) => name === "onPress").length;
    const pointer = { pointerId: 1, pointerType: "mouse", button: 0, buttons: 1, clientX: 640, clientY: 320, target: button };
    const pointerPress = () => {
      player.pointerDown(pointer);
      player.pointerUp({ ...pointer, buttons: 0 }, false);
    };
    // `element.click()` presses as Return does, with no position; each call
    // is a press.
    click(button);
    assert.deepEqual(sent.splice(0), [["onPressIn", null], ["onPressOut", null], ["onPress", null]]);
    click(button);
    click(button);
    assert.equal(presses(), 2);
    // The click of a pointer's press counts its clicks: the pointer pressed.
    pointerPress();
    click(button, 1);
    assert.equal(presses(), 1);
    // A plain click on a link stays in the app, as its press.
    const link = { ...button, closest: (selector) => (selector.startsWith("a.") ? {} : null) };
    click(link);
    assert.equal(presses(), 1);
    // What a pointer cannot press, a click does not either: a disabled view
    // (its press goes to the pressable around it), an inert one, a field, a
    // link clicked with a modifier key (the browser opens it).
    const card = view(10, ["onPress"]);
    click(view(11, ["onPress"], { disabled: true }, card));
    assert.deepEqual(sent.splice(0), [["onPress", null]]);
    click(view(12, ["onPress"], { disabled: true }));
    click({ ...button, closest: (selector) => (selector === "[inert], .nsh-inert" ? {} : null) });
    click({ ...button, _field: {} });
    click(link, 0, { ctrlKey: true });
    assert.deepEqual(sent, []);
  });
});

/** A player whose only scroll view snaps at 0, 300, 600 and 900, with
 * `snapTo` recording where it goes instead of scrolling. */
function snapScrollPlayer(scrollTop) {
  const { player } = fakePlayer();
  const el = {
    _kind: "scroll",
    _snapPoints: [0, 300, 600, 900],
    scrollTop,
    scrollHeight: 1200,
    clientHeight: 300,
  };
  const targets = [];
  player.scrollChain = () => [el];
  player.snapTo = (_el, target) => {
    targets.push(target);
    return true;
  };
  player.call = () => {};
  return { player, targets };
}

test("End takes a snapping scroll view to its last snap point", () => {
  const { player, targets } = snapScrollPlayer(300);
  assert.equal(player.scrollKey({ key: "End", shiftKey: false }, {}), true);
  assert.deepEqual(targets, [900]);
});

test("Home takes a snapping scroll view to its first snap point", () => {
  const { player, targets } = snapScrollPlayer(600);
  assert.equal(player.scrollKey({ key: "Home", shiftKey: false }, {}), true);
  assert.deepEqual(targets, [0]);
});

test("Page Down and the down arrow still take a snapping scroll view one point on", () => {
  for (const key of ["PageDown", "ArrowDown"]) {
    const { player, targets } = snapScrollPlayer(300);
    assert.equal(player.scrollKey({ key, shiftKey: false }, {}), true);
    assert.deepEqual(targets, [600], key);
  }
});

test("the page does not scroll under a dialog or an alert over the window", () => {
  const cases = [
    [true, true, true],
    [true, false, false],
    [false, true, false],
  ];
  for (const [viewport, onDialog, prevented] of cases) {
    const { player } = dialogPlayer(viewport);
    player.scrollChain = () => [];
    const target = { closest: (selector) => (onDialog && selector === ".nsh-viewport" ? {} : null) };
    let wasPrevented = false;
    const e = { deltaX: 0, deltaY: 120, deltaMode: 0, ctrlKey: false, shiftKey: false, target };
    player.wheel({ ...e, preventDefault: () => (wasPrevented = true) });
    assert.equal(wasPrevented, prevented, `viewport ${viewport}, on a dialog ${onDialog}`);
  }
});

/** A fake engine's `nsh_data`: what was handed over, as `[name, bytes, ok]`. */
function dataSink(player) {
  const handed = [];
  player.wasm.nsh_data = (np, nl, dp, dl, ok) => {
    handed.push([player.str(np, nl), [...player.bytes(dp, dl)], ok]);
    return -1;
  };
  return handed;
}

/** Runs `f` with `fetch` answering `respond(url)`; the URLs it was asked for. */
async function withFetch(respond, f) {
  const fetched = [];
  const saved = globalThis.fetch;
  globalThis.fetch = async (url) => {
    fetched.push(String(url));
    return respond(url);
  };
  try {
    await f();
  } finally {
    globalThis.fetch = saved;
  }
  return fetched;
}

test("the runtime's data comes from the URL the page names and reaches the engine", async () => {
  const { player } = fakePlayer({ data: { syntaxes: "https://example.test/nsh-syntaxes.0123456789.bin" } });
  const handed = dataSink(player);
  const fetched = await withFetch(
    () => ({ ok: true, arrayBuffer: async () => new Uint8Array([1, 2, 3]).buffer }),
    () => player.loadData("syntaxes"),
  );
  assert.deepEqual(fetched, ["https://example.test/nsh-syntaxes.0123456789.bin"]);
  assert.deepEqual(handed, [["syntaxes", [1, 2, 3], 1]]);
});

test("relative URLs are the page's as the player started", () => {
  const { player } = fakePlayer({ assets: { "logo.png": "https://cdn.test/logo.0123456789.png" } });
  // The address has moved to another directory since (`history.pushState`).
  assert.equal(player.asset("photos/a.jpg"), "https://example.test/app/photos/a.jpg");
  assert.equal(player.asset("/photos/a.jpg"), "https://example.test/photos/a.jpg");
  assert.equal(player.asset("https://photos.test/a.jpg"), "https://photos.test/a.jpg");
  assert.equal(player.asset("blob:https://example.test/1"), "blob:https://example.test/1");
  assert.equal(player.asset("asset:/logo.png"), "https://cdn.test/logo.0123456789.png");
  assert.equal(player.asset("asset:/icons/x.png"), "https://example.test/app/icons/x.png");
});

test("data that does not load reaches the engine as none", async () => {
  const { player } = fakePlayer({ data: { syntaxes: "https://example.test/missing.bin" } });
  const handed = dataSink(player);
  const warn = console.warn;
  console.warn = () => {};
  try {
    await withFetch(() => ({ ok: false, status: 404, statusText: "Not Found" }), () => player.loadData("syntaxes"));
  } finally {
    console.warn = warn;
  }
  assert.deepEqual(handed, [["syntaxes", [], 0]]);
});

test("fs exists is false for a missing path or one through a file, and true for a file", async () => {
  const { player } = fakePlayer();
  const failure = (name) => Object.assign(new Error(name), { name });
  const directory = (entries = new Map()) => ({
    kind: "directory",
    async getDirectoryHandle(name, { create = false } = {}) {
      const entry = entries.get(name);
      if (entry?.kind === "file") throw failure("TypeMismatchError");
      if (entry) return entry;
      if (!create) throw failure("NotFoundError");
      const created = directory();
      entries.set(name, created);
      return created;
    },
    async getFileHandle(name, { create = false } = {}) {
      const entry = entries.get(name);
      if (entry?.kind === "directory") throw failure("TypeMismatchError");
      if (entry) return entry;
      if (!create) throw failure("NotFoundError");
      const created = { kind: "file" };
      entries.set(name, created);
      return created;
    },
  });
  const root = directory(new Map([["cache", { kind: "file" }]]));
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode("app"));
  const namespace = Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, "0")).join("");
  const apps = directory(new Map([[namespace, root]]));
  const origin = directory(new Map([["nsh-files", apps]]));
  const saved = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { storage: { getDirectory: async () => origin } },
  });
  let answer;
  player.wasm.nsh_filesystem_reply = (_id, p, l) => {
    answer(JSON.parse(player.str(p, l)));
    return -1;
  };
  player.call = (f) => f(player.wasm);
  const exists = async (id, path) => {
    const reply = new Promise((resolve) => { answer = resolve; });
    player.filesystemStart(id, { op: "exists", path, namespace: "app" }, new Uint8Array());
    return reply;
  };
  try {
    assert.deepEqual(await exists(1, "cache/index.json"), { kind: "exists", value: false });
    assert.deepEqual(await exists(2, "missing/x"), { kind: "exists", value: false });
    assert.deepEqual(await exists(3, "cache"), { kind: "exists", value: true });
  } finally {
    Object.defineProperty(globalThis, "navigator", saved);
  }
});

test("a paused WebSocket holds its events, in order, until the engine resumes it", async () => {
  const { player } = fakePlayer();
  const sockets = [];
  const saved = globalThis.WebSocket;
  globalThis.WebSocket = class {
    constructor(url) {
      this.url = url;
      this.protocol = "";
      sockets.push(this);
    }
    close() {}
  };
  const got = [];
  // As the engine does: it pauses the socket from inside the event that
  // fills its queue (after "a", and again after "b").
  player.wasm.nsh_websocket_event = (id, kind, p, l) => {
    got.push(`${kind}:${new TextDecoder().decode(new Uint8Array(player.wasm.memory.buffer, p, l))}`);
    if (got.length === 2 || got.length === 3) player.websocketPause(id, true);
    return -1;
  };
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  try {
    player.websocketStart(1, { url: "ws://example.test/", protocols: [] });
    const [socket] = sockets;
    socket.onopen();
    for (const data of ["a", "b", "c"]) socket.onmessage({ data });
    socket.onclose({ reason: "done", code: 4000, wasClean: true });
    assert.deepEqual(got, ["0:", "1:a"]);
    player.websocketPause(1, false);
    assert.deepEqual(got, ["0:", "1:a"], "held events enter the engine in a task of their own");
    await settle();
    assert.deepEqual(got, ["0:", "1:a", "1:b"]);
    player.websocketPause(1, false);
    await settle();
    assert.deepEqual(got, ["0:", "1:a", "1:b", "1:c", "4:done"]);
  } finally {
    clearTimeout(player.timer);
    globalThis.WebSocket = saved;
  }
});

test("an AudioPlayer the user resumes outside the app reports playing", async (t) => {
  const original = globalThis.Audio;
  t.after(() => { globalThis.Audio = original; });
  globalThis.Audio = class extends EventTarget {
    ended = false;
    play() { return Promise.resolve(); }
    pause() {}
    load() {}
    getAttribute(name) { return name === "src" ? this.src : null; }
    removeAttribute(name) { if (name === "src") this.src = ""; }
  };
  const { player } = fakePlayer();
  const emitted = [];
  player.audioEvent = (_id, event) => {
    if (event === "playing" || event === "paused") emitted.push(event);
  };
  player.playerOpen(1, "https://example.test/sound.mp3", { volume: 1, rate: 1, loop: false });
  player.playerResume(1);
  const el = player.audioState().players.get(1).el;
  el.dispatchEvent(new Event("playing"));
  await Promise.resolve();
  assert.deepEqual(emitted, ["playing"]);
  el.dispatchEvent(new Event("pause"));
  assert.deepEqual(emitted, ["playing", "paused"]);
  el.dispatchEvent(new Event("playing"));
  player.playerClose(1);
  assert.deepEqual(emitted, ["playing", "paused", "playing"]);
});

test("another tab's changes to the app's storage reach the engine as this tab now reads them", () => {
  const { player } = fakePlayer();
  const text = (p, l) => new TextDecoder().decode(new Uint8Array(player.wasm.memory.buffer, p, l));
  const got = [];
  player.wasm.nsh_storage_changed = (pp, pl, kp, kl, vp, vl, kind) => {
    got.push([text(pp, pl), text(kp, kl), text(vp, vl), kind]);
    return -1;
  };
  const listeners = new Set();
  const kept = new Map();
  const area = { getItem: (key) => kept.get(key) ?? null };
  const saved = { window: globalThis.window, localStorage: globalThis.localStorage };
  globalThis.window = {
    addEventListener: (type, f) => type === "storage" && listeners.add(f),
    removeEventListener: (type, f) => type === "storage" && listeners.delete(f),
  };
  globalThis.localStorage = area;
  const dispatch = (event) => listeners.forEach((f) => f({ storageArea: area, ...event }));
  try {
    player.followStorage("nsh:app:");
    player.followStorage("nsh:app:");
    assert.equal(listeners.size, 1, "one listener however many loads");
    // This tab wrote "mine" after the other tab's "theirs": it keeps its own.
    kept.set("nsh:app:draft", "mine");
    dispatch({ key: "nsh:app:draft", newValue: "theirs" });
    kept.delete("nsh:app:gone");
    dispatch({ key: "nsh:app:gone", newValue: null });
    // Other apps' keys, the page's own and `sessionStorage` are not the app's.
    dispatch({ key: "nsh:other:draft", newValue: "x" });
    dispatch({ key: "draft", newValue: "x" });
    dispatch({ key: "nsh:app:draft", newValue: "x", storageArea: {} });
    dispatch({ key: null, newValue: null });
    assert.deepEqual(got, [
      ["nsh:app:", "draft", "mine", 1],
      ["nsh:app:", "gone", "", 0],
      ["nsh:app:", "", "", 2],
    ]);
    // A stopped app follows nothing until the next one loads its storage.
    globalThis.cancelAnimationFrame ??= () => {};
    player.stop();
    assert.equal(listeners.size, 0);
    assert.equal(player.storagePrefixes.size, 0);
  } finally {
    clearTimeout(player.timer);
    Object.assign(globalThis, saved);
  }
});

test("a plain Shader uploads the whole built-ins block, progress and overflow at 0", () => {
  const { player } = fakePlayer();
  const uploads = [];
  const gl = new Proxy(
    {
      UNIFORM_BUFFER: "uniform",
      canvas: { width: 0, height: 0 },
      bufferData: (target, data) => uploads.push([target, Array.from(data)]),
    },
    { get: (gl, name) => (name in gl ? gl[name] : () => {}) },
  );
  Object.assign(player, {
    shaderGl: () => gl,
    shaderProgram: () => ({ program: {}, builtins: {}, uniforms: null, vao: {}, samplers: [] }),
    zoomOf: () => 1,
  });
  const el = {
    _frame: [0, 0, 100, 50],
    _shader: { layer: { role: 0, overflow: 0 }, words: new Uint32Array(0), kept: 1500, since: null, progress: 0 },
    _shaderCanvas: { width: 0, height: 0, getContext: () => ({ drawImage() {} }) },
  };
  const saved = globalThis.devicePixelRatio;
  globalThis.devicePixelRatio = 2;
  try {
    player.renderShader(el, 0);
  } finally {
    globalThis.devicePixelRatio = saved;
  }
  // `struct Nsh`, 32 bytes as core's `shader::builtins` lays it out: size,
  // time, scale, progress, overflow and padding.
  assert.deepEqual(uploads, [["uniform", [100, 50, 1.5, 2, 0, 0, 0, 0]]]);
});

/** A player whose shaders draw with `gl` and `program(layer)` (`null`: none), and the view they go on. */
function shaderPlayer({ gl = { isContextLost: () => false }, program = () => ({}) } = {}) {
  const { player } = fakePlayer();
  const classes = () => {
    const names = new Set();
    return {
      add: (name) => names.add(name),
      remove: (name) => names.delete(name),
      contains: (name) => names.has(name),
      toggle: (name, on) => (on ? names.add(name) : names.delete(name)),
    };
  };
  const el = { _frame: [0, 0, 100, 50], classList: classes(), append() {}, insertBefore() {}, getBoundingClientRect() {} };
  Object.assign(player, {
    root: { classList: classes(), append() {} },
    shaderViews: new Set(),
    view: () => el,
    watchInputs() {},
    shaderDirty() {},
    pictureCanvas: () => ({ canvas: {}, cx: {} }),
    paintHost() {},
    watchPaint() {},
    turned: () => false,
    zoomOf: () => 1,
    shaderGl: () => gl,
    shaderProgram: (_gl, layer) => program(layer),
  });
  return { player, el };
}

const shaderLayer = (role, key = 1) => ({ role, key, words: [], slots: [], pictures: [["content", 0]], progress: 0 });

/** Runs `f` with a `document` whose canvases have been drawn on. */
function withCanvases(f) {
  const document = globalThis.document;
  globalThis.document = { createElement: () => ({ width: 300, height: 150 }) };
  try {
    return f();
  } finally {
    globalThis.document = document;
  }
}

test("two players can mount GPU canvases with the same view id", (t) => {
  const { document, ResizeObserver } = globalThis;
  t.after(() => Object.assign(globalThis, { document, ResizeObserver }));
  globalThis.document = { createElement: () => ({ dataset: {}, remove() {} }) };
  globalThis.ResizeObserver = class { observe() {} disconnect() {} };
  const mount = () => {
    const { player } = fakePlayer();
    const el = { _id: 2, insertBefore() {} };
    player.views = new Map([[2, el]]);
    player.op_gpu(["gpu", 2, true]);
    return { player, canvas: el._gpuCanvas };
  };
  const a = mount(), b = mount();
  // The renderer can ask for its canvas after the other player mounts.
  const lookup = p => p.wasm.memory.__nshGpuCanvases?.get(2);
  assert.equal(lookup(a.player), a.canvas);
  assert.equal(lookup(b.player), b.canvas);
  b.player.op_gpu(["gpu", 2, false]);
  assert.equal(lookup(b.player), undefined);
  assert.equal(lookup(a.player), a.canvas);
  a.player.op_gpu(["gpu", 2, false]);
});

test("an effect hides its children under its canvas once its shader draws", () => {
  const { player, el } = shaderPlayer();
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1)]));
  assert.ok(el.classList.contains("nsh-fx"));
});

test("animated uniform values sent before the shader mounts are written once it does (#6235)", (t) => {
  const { requestAnimationFrame } = globalThis;
  t.after(() => Object.assign(globalThis, { requestAnimationFrame }));
  globalThis.requestAnimationFrame = () => 0;
  const { player, el } = shaderPlayer();
  el.isConnected = true;
  // The animator writes the uniform before the lazy shader feature loads.
  assert.doesNotThrow(() => player.op_a(["a", 2, "canvas:0", "0.75"]));
  const layer = { ...shaderLayer(0), words: [0, 0], slots: [[1, 0]], progressSlot: -1 };
  withCanvases(() => player.op_sh(["sh", 2, layer]));
  assert.equal(new Float32Array(el._shader.words.buffer)[1], 0.75);
  assert.equal(el._slots, undefined);
});

test("one shader update patches constant words and keeps live slots and pictures", () => {
  const { player, el } = shaderPlayer();
  // A program the backend could not translate mounted as a null layer.
  player.op_sh(["sh", 2, 0, 1]);
  assert.equal(el._shader, undefined);
  const layer = { ...shaderLayer(1), words: [0, 0, 9, 0], slots: [[1, 0]], progressSlot: -1 };
  withCanvases(() => player.op_sh(["sh", 2, layer]));
  player.shaderSlot(el, 0, "0.75");
  const s = el._shader;
  const live = s.words;
  s.stale = 3;
  let dirty = 0;
  player.shaderDirty = () => dirty++;
  player.op_sh(["sh", 2, 0, 0xffffffff, 3, 42]);
  assert.equal(el._shader, s);
  assert.equal(s.words, live);
  assert.equal(s.stale, 3);
  assert.equal(s.words[0], 0xffffffff);
  assert.equal(s.f32[1], 0.75);
  assert.deepEqual([...s.words.slice(2)], [9, 42]);
  assert.equal(dirty, 1);
  s.failed = true;
  player.op_sh(["sh", 2, 0, 1]);
  assert.ok(!el._shader.failed);
  assert.equal(el._shader.words[0], 1);
  assert.equal(new Float32Array(el._shader.words.buffer)[1], 0.75);
  assert.equal(el._shader.words[3], 42);
});

test("an effect without WebGL 2 shows its children as they are", () => {
  const { player, el } = shaderPlayer({ gl: null });
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1)]));
  assert.ok(!el.classList.contains("nsh-fx"));
});

test("an effect whose program the driver refuses shows its children, without the last picture", () => {
  const { player, el } = shaderPlayer({ program: (layer) => (layer.key === 1 ? {} : null) });
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1)]));
  assert.ok(el.classList.contains("nsh-fx"));
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1, 2)]));
  assert.ok(!el.classList.contains("nsh-fx"));
  assert.equal(el._shaderCanvas.width, 0);
});

test("Shader reports a GL compile or link refusal once for the current mount", async (t) => {
  const { gl } = sizedGl();
  let compiled = false, linked = true;
  Object.assign(gl, {
    createShader: () => ({}), getShaderParameter: () => compiled,
    createProgram: () => ({}), getProgramParameter: () => linked,
  });
  const { player, el } = shaderPlayer({ gl });
  delete player.shaderProgram;
  player._shaderPrograms = new Map();
  el._id = 2;
  el._events = new Set();
  const notices = [];
  player.wasm.nsh_shader_pipeline_refused = (id, rev) => { notices.push([id, rev]); return -1; };
  t.mock.method(console, "warn", () => {});
  const mount = (key, revision, words = []) => withCanvases(() =>
    player.op_sh(["sh", 2, { ...shaderLayer(0, key), sourceRevision: String(revision), words }]));
  const first = 9007199254740993n;
  mount(1, first);
  el.isConnected = false;
  mount(1, first, [1]);
  await Promise.resolve();
  assert.deepEqual(notices, [[2, first]], "the core receives the refusal even while the view is detached");
  el.isConnected = true;
  el._events.add("onError");
  mount(1, first, [2]);
  compiled = true;
  linked = false;
  mount(2, first + 1n);
  mount(1, first + 2n);
  mount(2, first + 3n);
  await Promise.resolve();
  assert.deepEqual(notices, [[2, first], [2, first + 3n]], "only the current mount of the refused link");
  compiled = null;
  mount(3, first + 4n);
  await Promise.resolve();
  compiled = linked = true;
  mount(4, first + 5n);
  await Promise.resolve();
  let lost = false;
  gl.isContextLost = () => lost;
  gl.getProgramParameter = () => { lost = true; return false; };
  mount(5, first + 6n);
  await Promise.resolve();
  assert.deepEqual(notices, [[2, first], [2, first + 3n]]);
});

test("a screen effect that cannot draw leaves the surface showing", () => {
  const { player } = shaderPlayer({ program: () => null });
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(3)]));
  assert.ok(!player.root.classList.contains("nsh-fx"));
  assert.equal(player.screenShader ?? null, null);
});

test("a transition that cannot draw starts no run and hides nothing", () => {
  const { player, el } = shaderPlayer({ program: () => null });
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(2)]));
  player.op_sht(["sht", 2, 300]);
  assert.equal(el._shader.running, null);
  assert.ok(!el.classList.contains("nsh-fx"));
});

test("a page shader that cannot draw leaves the change to the page's own transition", () => {
  const { player } = shaderPlayer({ program: () => null });
  const stack = { getBoundingClientRect: () => ({ width: 390, height: 844 }) };
  assert.equal(player.shaderNav(stack, {}, { layer: shaderLayer(2), ms: 350 }, false, () => {}), false);
});

/**
 * Runs `f` with the player's real `shaderGl` on a context `f` can lose
 * (`context.lost`) and the listeners its canvas got, warnings kept apart.
 */
function withLosableContext(player, f) {
  const context = { lost: false, listeners: {} };
  const gl = new Proxy({ isContextLost: () => context.lost }, { get: (gl, name) => (name in gl ? gl[name] : () => {}) });
  const { warn } = console;
  const { OffscreenCanvas } = globalThis;
  console.warn = () => {};
  // Firefox reads one back for each copy to a view.
  globalThis.OffscreenCanvas = class {
    constructor() {
      assert.fail("the shared context is on an OffscreenCanvas");
    }
  };
  delete player.shaderGl;
  const { shaderGl } = player;
  // Its canvas is the first element it makes.
  player.shaderGl = function () {
    if (this._shaderGl !== undefined) return this._shaderGl;
    const { document } = globalThis;
    globalThis.document = {
      createElement: () => ({
        getContext: () => gl,
        addEventListener: (type, listener) => (context.listeners[type] = listener),
      }),
    };
    try {
      return shaderGl.call(this);
    } finally {
      globalThis.document = document;
    }
  };
  try {
    f(context);
  } finally {
    globalThis.OffscreenCanvas = OffscreenCanvas;
    console.warn = warn;
  }
}

test("a lost WebGL context shows the views' children until it is back", () => {
  const { player, el } = shaderPlayer();
  el.isConnected = true;
  withLosableContext(player, (context) => {
    withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1)]));
    assert.ok(el.classList.contains("nsh-fx"));
    const ended = [];
    const overlay = { _shader: { nav: true, running: { done: () => ended.push("page") }, textures: [null, null, null, null] } };
    player.shaderViews.add(overlay);
    context.lost = true;
    let asked = false;
    context.listeners.webglcontextlost({ preventDefault: () => (asked = true) });
    assert.ok(asked, "asked back");
    assert.ok(!el.classList.contains("nsh-fx"), "children shown");
    assert.equal(el._shaderCanvas.width, 0, "without the last frame over them");
    assert.deepEqual(ended, ["page"], "a running change ends, reported");
    assert.equal(player.shaderDraws(shaderLayer(1)), false);
    context.lost = false;
    context.listeners.webglcontextrestored();
    assert.ok(el.classList.contains("nsh-fx"), "drawn through its shader again");
    assert.equal(player.shaderDraws(shaderLayer(1)), true);
  });
});

test("a lost WebGL context is noticed on the next shader frame without its event", () => {
  const { player, el } = shaderPlayer();
  withLosableContext(player, (context) => {
    withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1)]));
    context.lost = true;
    player.shaderFrame(0);
    assert.ok(!el.classList.contains("nsh-fx"));
  });
});

/** A screen of a stack, with a page's `animation` and maybe a shader. */
function screenOf(stack, id, animation, navShader = null) {
  const screen = { _id: id, _kind: "screen", _screen: { animation }, _navShader: navShader, style: {}, classList: { remove() {}, add() {} }, parentNode: stack };
  stack.children.push(screen);
  return screen;
}

/** A stack and a player whose page shaders are recorded (`calls`), running or not (`runs`). */
function stackPlayer(runs) {
  const { player, sent } = fakePlayer();
  const calls = [];
  const stack = { children: [] };
  Object.assign(player, {
    shaderNav: (host, upper, nav, reverse, done) => {
      calls.push({ host, upper, reverse, done });
      return runs;
    },
    syncHistorySoon() {},
  });
  return { player, sent, stack, calls };
}

test("going back with animation \"none\" goes through the page's shader", () => {
  const { player, stack, calls } = stackPlayer(true);
  const below = screenOf(stack, 2, "default");
  const top = screenOf(stack, 4, "none", { layer: shaderLayer(2), ms: 350 });
  player.goBack(top);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].upper, top);
  assert.equal(calls[0].reverse, true, "a pop runs backwards");
  assert.notEqual(top.style.visibility, "hidden", "it shows under the shader until it ends");
  assert.equal(below.style.transform, "");
});

test("going back with animation \"none\" and no shader that runs leaves at once", () => {
  const { player, sent, stack } = stackPlayer(false);
  screenOf(stack, 2, "default");
  const top = screenOf(stack, 4, "none", { layer: shaderLayer(2), ms: 350 });
  player.goBack(top);
  assert.equal(top.style.visibility, "hidden");
  assert.ok(sent.some(([name]) => name === "onDismiss"), "dismissed at once");
});

test("a page the browser went back from with its own motion leaves at once", (t) => {
  const { player, sent, stack, calls } = stackPlayer(true);
  const clock = { now: 1000 };
  t.mock.method(performance, "now", () => clock.now);
  const still = () => assert.fail("no slide of the player's");
  const below = Object.assign(screenOf(stack, 2, "default"), { animate: still });
  const top = Object.assign(screenOf(stack, 4, "default", { layer: shaderLayer(2), ms: 350 }), { animate: still });
  Object.assign(player, { topModal: () => null, backStack: () => stack });
  // iOS Safari's edge swipe (`hasUAVisualTransition`) has already shown the page below.
  player.browserMoved();
  player.goBack(top);
  assert.equal(calls.length, 0, "nor its shader");
  assert.equal(top.style.visibility, "hidden");
  assert.equal(below.style.transform, "");
  assert.ok(sent.some(([name]) => name === "onDismiss"), "dismissed at once");
});

test("a page the browser went back from slides when the app pops it too late", (t) => {
  const { player, stack } = stackPlayer(false);
  const clock = { now: 1000 };
  t.mock.method(performance, "now", () => clock.now);
  const slid = [];
  const screen = (id) => Object.assign(screenOf(stack, id, "default"), { animate: () => (slid.push(id), {}) });
  screen(2);
  const top = screen(4);
  Object.assign(player, { topModal: () => null, backStack: () => stack });
  player.browserMoved();
  clock.now += 5000;
  player.goBack(top);
  assert.deepEqual(slid, [4, 2], "its slide, and the page below's");
});

test("pages and dialogs take their own motion when the user asks for less motion", () => {
  const { player } = shaderPlayer();
  player.reducedMotion = { matches: true };
  let asked = false;
  player.shaderDraws = () => (asked = true);
  const stack = { getBoundingClientRect: () => ({ width: 390, height: 844 }) };
  assert.equal(player.shaderNav(stack, {}, { layer: shaderLayer(2), ms: 350 }, false, () => {}), false);
  assert.equal(asked, false, "not even tried");
});

test("a change of a stack whose page shader still runs ends that one first", () => {
  const { player, stack } = stackPlayer(false);
  const order = [];
  const overlay = { _shader: { nav: true, running: { done: () => order.push("ended") }, textures: [null, null, null, null] } };
  stack._navOverlay = overlay;
  player.shaderViews = new Set([overlay]);
  const old = screenOf(stack, 2, "none");
  const top = screenOf(stack, 4, "none");
  player.moveScreens(old, top, true, () => order.push("pushed"));
  assert.deepEqual(order, ["ended", "pushed"]);
  assert.equal(overlay._shader.running, null);
  assert.ok(!player.shaderViews.has(overlay));
});

test("a dialog shown or closed while another's shader runs ends that one first", () => {
  const { player } = fakePlayer();
  const order = [];
  const overlay = { _shader: { nav: true, running: { done: () => order.push("ended") }, textures: [null, null, null, null] } };
  player.root = { _navOverlay: overlay };
  player.shaderViews = new Set([overlay]);
  player.endNavShader(player.root);
  assert.deepEqual(order, ["ended"]);
  // Ended already: nothing more.
  player.endNavShader(player.root);
  assert.deepEqual(order, ["ended"]);
});

test("a page's or a dialog's shader deletes its pictures' textures when its change ends", () => {
  const { player } = fakePlayer();
  const deleted = [];
  player._shaderGl = { deleteTexture: (t) => deleted.push(t) };
  player.shaderViews = new Set();
  const overlay = { _shader: { nav: true, running: { done() {} }, textures: [null, null, "from", "to"] } };
  player.shaderViews.add(overlay);
  player.endTransition(overlay);
  assert.deepEqual(deleted, ["from", "to"]);
  assert.deepEqual(overlay._shader.textures, [null, null, null, null]);
});

test("a transition deletes its from and to textures when it ends, and keeps its others", () => {
  const { player, el } = shaderPlayer();
  const deleted = [];
  player._shaderGl = { deleteTexture: (t) => deleted.push(t) };
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(2)]));
  el._shader.textures = ["content", null, "from", "to"];
  player.endTransition(el);
  assert.deepEqual(deleted, ["from", "to"]);
  assert.deepEqual(el._shader.textures, ["content", null, null, null]);
});

test("a dialog closed through its shader stops being watched for the window's size", () => {
  const { player } = fakePlayer();
  const unobserved = [];
  let finish;
  const el = { _id: 6, _navShader: { layer: shaderLayer(2), ms: 350 }, style: {}, remove() {} };
  Object.assign(player, {
    root: {},
    viewportObserver: { unobserve: (target) => unobserved.push(target) },
    shaderNav: (_host, _upper, _nav, _reverse, done) => {
      finish = done;
      return true;
    },
    scopeFocus() {},
    syncHistorySoon() {},
    releaseFrame() {},
    dropLeftWith() {},
    topModal: () => null,
  });
  player.dismiss(el, true);
  assert.deepEqual(unobserved, [], "it shows under the shader until it ends");
  finish();
  assert.deepEqual(unobserved, [el]);
});

/**
 * Runs `f` with a page whose animation frames and timers run when `f`
 * says (`frame()`, `timers()`), and a player presenting dialogs over its
 * container; `names()` are the events it sent.
 */
function presenting(f) {
  const { player, sent } = fakePlayer();
  Object.assign(player, {
    root: { append() {}, contains: () => false },
    size: [320, 240],
    scopeFocus() {},
    syncHistorySoon() {},
    releaseFrame() {},
    dropLeftWith() {},
    placeModal() {},
    topModal: () => null,
  });
  let frames = [];
  const pending = new Map();
  let next = 1;
  const saved = [globalThis.document, globalThis.requestAnimationFrame, globalThis.setTimeout, globalThis.clearTimeout];
  Object.assign(globalThis, {
    document: { activeElement: null, body: {} },
    requestAnimationFrame: (callback) => frames.push(callback),
    setTimeout: (callback) => (pending.set(next, callback), next++),
    clearTimeout: (id) => pending.delete(id),
  });
  const frame = () => {
    const now = frames;
    frames = [];
    for (const callback of now) callback();
  };
  const timers = () => {
    for (const [id, callback] of [...pending]) {
      pending.delete(id);
      callback();
    }
  };
  const dialog = { _id: 6, _modal: { animation: "slide" }, style: {}, setAttribute() {}, remove() {} };
  try {
    f({ player, dialog, frame, timers, names: () => sent.map(([name]) => name) });
  } finally {
    [globalThis.document, globalThis.requestAnimationFrame, globalThis.setTimeout, globalThis.clearTimeout] = saved;
  }
}

test("the test agent's animating answer adds the motion nsh.js drives to the engine's", () => {
  const { player } = fakePlayer();
  Object.assign(player, { views: new Map(), shaderViews: new Set(), root: { getAnimations: () => [] } });
  // A dev build's engine, which answers tests; `native` is its graph's `finishing()` (a sheet sliding in).
  let native = false;
  player.wasm.nsh_test_answer = () => 0;
  player.wasm.nsh_test_answer_ptr = () => 0;
  player.withStrings = (_strings, f) => f(0, 0);
  player.str = () => JSON.stringify({ done: native });
  const animating = () => player.testStep({ query: { query: "animating" } }).value;
  assert.equal(animating(), false);
  native = true;
  assert.equal(animating(), true, "a sheet sliding in, until it lands");
  native = false;
  assert.equal(animating(), false, "landed");
  const scroll = { _smooth: {} };
  player.views.set(4, scroll);
  assert.equal(animating(), true, "a scroll nsh.js animates");
  scroll._smooth = null;
  assert.equal(animating(), false);
  const shader = { isConnected: true, _shader: { running: {} } };
  player.shaderViews.add(shader);
  assert.equal(animating(), true, "a shader transition");
  shader._shader.running = null;
  assert.equal(animating(), false);
  // An endless CSS animation never holds it (an app's own frame loop: scroll.test.mjs).
  const loop = { playState: "running", effect: { getComputedTiming: () => ({ endTime: Infinity }) } };
  player.root.getAnimations = () => [loop];
  assert.equal(animating(), false, "endless");
});

test("a dialog counts as moving from its presentation until it comes in", () => {
  presenting(({ player, dialog, frame, timers }) => {
    Object.assign(player, { views: new Map([[6, dialog]]), shaderViews: new Set() });
    player.root.getAnimations = () => [];
    // The test agent's answer, from a dev build's engine with no native animation running.
    Object.assign(player.wasm, { nsh_test_answer: () => 0, nsh_test_answer_ptr: () => 0 });
    // Its answer only: the dialog's events still go through the fake engine's memory.
    const animating = () => {
      const { withStrings, str } = player;
      Object.assign(player, { withStrings: (_strings, f) => f(0, 0), str: () => '{"done":false}' });
      try {
        return player.testStep({ query: { query: "animating" } }).value;
      } finally {
        Object.assign(player, { withStrings, str });
      }
    };
    player.present(dialog);
    assert.equal(animating(), true, "about to come in");
    frame();
    frame();
    assert.equal(animating(), false, "come in: its own transition is the browser's");
    player.present(dialog);
    player.dismiss(dialog);
    timers();
    assert.equal(animating(), false, "dismissed before it came in");
  });
});

test("a dialog dismissed before it came in reports it shown, then dismissed", () => {
  presenting(({ player, dialog, frame, timers, names }) => {
    player.present(dialog);
    player.dismiss(dialog);
    frame();
    frame();
    timers();
    assert.deepEqual(names(), ["onShow", "onDismiss"]);
    assert.notEqual(dialog.style.transform, "", "it stays out of sight as it leaves");
  });
});

test("a dialog dismissed while it slides in reports it shown at once, then dismissed", () => {
  presenting(({ player, dialog, frame, timers, names }) => {
    player.present(dialog);
    frame();
    frame();
    assert.deepEqual(names(), [], "shown once its slide ends");
    player.dismiss(dialog);
    assert.deepEqual(names(), ["onShow"]);
    timers();
    assert.deepEqual(names(), ["onShow", "onDismiss"]);
  });
});

test("a resized scroll view places its snap points for the new viewport", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { createElement: (tag) => Object.assign(fakeElement(tag), { remove() {} }) };
  try {
    const { player } = fakePlayer();
    const classes = new Set();
    const el = {
      _kind: "scroll",
      _horizontal: true,
      _content: [3000, 200],
      _frame: [0, 0, 400, 200],
      _behavior: { snapInterval: 300, snapAlignment: "center", snapOffsets: [], paging: false },
      classList: {
        add: (...names) => names.forEach((name) => classes.add(name)),
        remove: (...names) => names.forEach((name) => classes.delete(name)),
        toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)),
      },
      append() {},
    };
    Object.assign(player, { view: () => el, placeFrame() {}, readingChanged() {}, seenByKeys: () => null });
    player.snapMarkers(el);
    player.op_f([0, 2, 0, 0, 800, 200]);
    assert.deepEqual(el._snapPoints, [0, 50, 350, 650, 950, 1250, 1550, 1850, 2150, 2200]);
  } finally {
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

test("a zoomable scroll view with centerContent centers smaller content; one that only refreshes does not", () => {
  const { player } = fakePlayer();
  const scroll = (behavior) => ({
    _kind: "scroll",
    _behavior: { minZoom: 1, maxZoom: 1, centerContent: true, ...behavior },
    _frame: [0, 0, 600, 300],
    _content: [200, 200],
    _zoom: 1,
  });
  assert.deepEqual(player.layerOffset(scroll({ maxZoom: 8 })), [200, 50]);
  assert.deepEqual(player.layerOffset(Object.assign(scroll({ maxZoom: 8 }), { _zoom: 2 })), [100, 0]);
  assert.deepEqual(player.layerOffset(scroll({ maxZoom: 8, centerContent: false })), [0, 0]);
  // A layer for a pull to refresh, not a zoom.
  assert.deepEqual(player.layerOffset(scroll({ refreshIndicator: { height: 40 } })), [0, 0]);
});

/** Runs `f` with the page's animation frames under its control: `frame()`
 * runs the ones asked for so far, and `pending()` counts them; a cancelled
 * one never runs. */
function panFrames(f) {
  let due = new Map();
  let next = 0;
  const saved = [globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame];
  globalThis.requestAnimationFrame = (callback) => {
    due.set(++next, callback);
    return next;
  };
  globalThis.cancelAnimationFrame = (id) => due.delete(id);
  const frame = (at) => {
    const now = due;
    due = new Map();
    for (const callback of now.values()) callback(at);
  };
  try {
    f({ frame, pending: () => due.size });
  } finally {
    [globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame] = saved;
  }
}

test("a touch on a zoomable view stops the pan glide it lands on, ending its momentum once", () => {
  inPage(() => panFrames(({ frame, pending }) => {
    const { player, sent } = fakePlayer();
    player.wasm.nsh_scroll_ended = () => -1;
    player.snapMarkers = () => {};
    const view = {
      _id: 5,
      _kind: "scroll",
      _events: new Set(["onMomentumEnd"]),
      _behavior: { pinch: true },
      _tracked: 0,
      scrollLeft: 0,
      scrollTop: 0,
      classList: { add() {}, remove() {} },
    };
    Object.assign(player, {
      pointers: new Map(),
      root: { clientWidth: 600, clientHeight: 400 },
      viewOf: () => view,
      ancestors: () => [view],
      editable: () => false,
      areaSelects: () => false,
      windowLayer: () => null,
      point: (e) => [e.clientX, e.clientY],
      pickPress: () => ({ press: null, longPress: null }),
      startsAt: () => true,
      zooms: () => true,
    });
    // The drag under the finger drove it; the glide's end undoes that.
    player.drive(view, 1);
    player.glide(view, 0, -2000);
    assert.equal(pending(), 1, "the glide's frame");
    assert.equal(player.frameSteps.size, 1);
    player.pointerDown({
      pointerId: 1, pointerType: "touch", button: 0, isPrimary: true,
      clientX: 10, clientY: 10, target: view, preventDefault() {},
    });
    assert.equal(player.frameSteps.size, 0, "the touch stops the glide's frame");
    const top = view.scrollTop;
    frame(performance.now() + 16);
    assert.equal(view.scrollTop, top, "the content does not move on under the finger");
    assert.deepEqual(sent.map(([name]) => name), ["onMomentumEnd"]);
    assert.equal(view._driven, 0, "its drive is undone");
  }));
});

test("a scroll command from the app stops a zoomable view's pan glide before it lands", () => {
  panFrames(({ frame, pending }) => {
    const { player, sent } = fakePlayer();
    player.wasm.nsh_scroll_ended = () => -1;
    player.snapMarkers = () => {};
    const view = {
      _id: 5,
      _kind: "scroll",
      _events: new Set(["onMomentumEnd"]),
      _behavior: {},
      _applied: 0,
      _driven: 0,
      scrollLeft: 0,
      scrollTop: 0,
      classList: { add() {}, remove() {} },
      scrollTo({ left, top }) {
        this.scrollLeft = left;
        this.scrollTop = top;
      },
    };
    player.drive(view, 1);
    player.glide(view, 0, -2000);
    assert.equal(pending(), 1, "the glide's frame");
    player.scrollCommand(view, 0, 100, false);
    frame(performance.now() + 16);
    frame(performance.now() + 32);
    assert.equal(view.scrollTop, 100, "the command lands where the glide would have taken it on");
    assert.equal(pending(), 0, "no glide frame follows the command");
    assert.deepEqual(sent.map(([name]) => name), ["onMomentumEnd"]);
    assert.equal(view._driven, 0, "its drive is undone");
  });
});

test("closing a modal opened from another gives the focus back to what opened it in that one", () => {
  const { player } = fakePlayer();
  const children = [];
  const root = {
    children,
    append: (el) => (children.includes(el) || children.push(el), el.parentNode = root),
    // The page's controls and the modals' are all in the player's root.
    contains: () => true,
  };
  Object.assign(player, {
    root,
    size: [320, 240],
    scopeFocus() {},
    syncHistorySoon() {},
    releaseFrame() {},
    dropLeftWith() {},
    placeModal() {},
  });
  const saved = [globalThis.document, globalThis.requestAnimationFrame, globalThis.setTimeout];
  const body = {};
  globalThis.document = { activeElement: body, body };
  globalThis.requestAnimationFrame = () => {};
  globalThis.setTimeout = () => 0;
  const control = (name) => ({
    name,
    isConnected: true,
    focus() { document.activeElement = this; },
    blur() { if (document.activeElement === this) document.activeElement = body; },
  });
  const modal = (id, ...inside) => ({
    _id: id,
    _kind: "modal",
    _modal: { animation: "none" },
    style: {},
    setAttribute() {},
    remove() {},
    contains: (el) => inside.includes(el),
  });
  try {
    const page = control("page");
    const open = control("open confirm");
    const outer = modal(6, open);
    const inner = modal(7);
    page.focus();
    player.present(outer);
    open.focus();
    player.present(inner);
    assert.equal(document.activeElement, body, "the focus left the outer modal");
    player.dismiss(inner, true);
    assert.equal(document.activeElement, open, "back on the button that opened it");
    player.dismiss(outer, true);
    assert.equal(document.activeElement, page);

    // A modal under another that closes first leaves the focus in the top one.
    open.focus();
    player.present(outer);
    const kept = control("in the top modal");
    const top = modal(8, kept);
    player.present(top);
    kept.focus();
    player.dismiss(outer, true);
    assert.equal(document.activeElement, kept);
  } finally {
    [globalThis.document, globalThis.requestAnimationFrame, globalThis.setTimeout] = saved;
  }
});

test("Tab wraps inside an open alert from its last button to its first and Shift+Tab back", () => {
  const savedDocument = globalThis.document;
  const { player } = fakePlayer();
  const stop = () => {
    const el = {
      tabIndex: 0,
      disabled: false,
      closest: (s) => (s.includes("[tabindex]") ? el : null),
      getClientRects: () => [{}],
      focus() { document.activeElement = el; },
    };
    return el;
  };
  const first = stop();
  const last = stop();
  const dialog = {
    querySelectorAll: () => [first, last],
    contains: (el) => el === first || el === last,
  };
  globalThis.document = { activeElement: last, body: {} };
  try {
    player.root = { contains: () => true };
    player.dialogs = [dialog];
    player.wasm.nsh_key = () => -1;
    player.keyInterest = () => false;
    let prevented = false;
    const pressTab = (target, shiftKey) => {
      prevented = false;
      player.keyDown({
        key: "Tab",
        shiftKey,
        ctrlKey: false,
        altKey: false,
        metaKey: false,
        composedPath: () => [target, player.root],
        preventDefault: () => { prevented = true; },
        stopPropagation() {},
      });
    };
    pressTab(last, false);
    assert.equal(prevented, true, "Tab past the last button stays in the alert");
    assert.equal(document.activeElement, first, "and wraps to the first button");
    pressTab(first, true);
    assert.equal(prevented, true, "Shift+Tab before the first button stays in the alert");
    assert.equal(document.activeElement, last, "and wraps to the last button");
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a picture of an unchanged size draws into its canvas again without reallocating it", () => {
  const { player } = fakePlayer();
  const sizes = [];
  const drawn = [];
  const canvas = {
    _w: 0,
    _h: 0,
    get width() { return this._w; },
    set width(v) { sizes.push(["width", v]); this._w = v; },
    get height() { return this._h; },
    set height(v) { sizes.push(["height", v]); this._h = v; },
    getContext: () => ({ setTransform: () => {}, clearRect: (...r) => drawn.push(r) }),
  };
  const el = { _shader: { layer: {}, pictures: [canvas, null, null, null], fresh: [false, false, false, false] } };
  const saved = globalThis.devicePixelRatio;
  globalThis.devicePixelRatio = 2;
  try {
    player.pictureCanvas(el, 0, [100, 50, 0]);
    assert.deepEqual(sizes, [["width", 200], ["height", 100]]);
    assert.deepEqual(drawn, []);
    player.pictureCanvas(el, 0, [100, 50, 0]);
    assert.equal(sizes.length, 2, "kept");
    assert.deepEqual(drawn, [[0, 0, 200, 100]], "cleared instead");
    player.pictureCanvas(el, 0, [120, 50, 0]);
    assert.deepEqual(sizes.slice(2), [["width", 240], ["height", 100]]);
    // A fill's `renderScale` scales its pictures too (#6236).
    el._shader.layer.renderScale = 0.5;
    player.pictureCanvas(el, 0, [120, 50, 0]);
    assert.deepEqual(sizes.slice(4), [["width", 120], ["height", 50]]);
  } finally {
    globalThis.devicePixelRatio = saved;
  }
});

test("a shader's frames upload the built-ins from one buffer", () => {
  const { player } = fakePlayer();
  const uploads = [];
  const gl = new Proxy(
    {
      UNIFORM_BUFFER: "uniform",
      canvas: { width: 0, height: 0 },
      bufferData: (_target, data) => uploads.push(data),
    },
    { get: (gl, name) => (name in gl ? gl[name] : () => {}) },
  );
  Object.assign(player, {
    shaderGl: () => gl,
    shaderProgram: () => ({ program: {}, builtins: {}, uniforms: null, vao: {}, samplers: [] }),
    zoomOf: () => 1,
  });
  const el = {
    _frame: [0, 0, 100, 50],
    _shader: { layer: { role: 0, overflow: 0 }, words: new Uint32Array(0), kept: 0, since: null, progress: 0 },
    _shaderCanvas: { width: 0, height: 0, getContext: () => ({ drawImage() {} }) },
  };
  player.renderShader(el, 0);
  player.renderShader(el, 16);
  assert.equal(uploads.length, 2);
  assert.equal(uploads[0], uploads[1]);
});

/** A context whose canvas records the sizes it is given (`resized`) and whose viewports go to `viewports`. */
function sizedGl() {
  const resized = [];
  const viewports = [];
  const size = { width: 0, height: 0 };
  const canvas = {};
  for (const side of ["width", "height"]) {
    Object.defineProperty(canvas, side, {
      get: () => size[side],
      set: (v) => {
        resized.push([side, v]);
        size[side] = v;
      },
    });
  }
  const gl = new Proxy(
    { isContextLost: () => false, canvas, viewport: (...rect) => viewports.push(rect) },
    { get: (gl, name) => (name in gl ? gl[name] : () => {}) },
  );
  return { gl, resized, viewports };
}

/** An animated shader view `w` × `h` points of `role`; what its frames copy from the shared canvas goes to `copies`. */
function sizedView(w, h, role, copies = []) {
  return {
    isConnected: true,
    _frame: [0, 0, w, h],
    _shaderVisible: true,
    _shader: { layer: { ...shaderLayer(role), animated: true }, words: new Uint32Array(0), kept: 0, since: 0, progress: 0, dirty: true, stale: 0, pictures: [], textures: [] },
    _shaderCanvas: { width: 0, height: 0, style: {}, getContext: () => ({ clearRect() {}, drawImage: (_canvas, ...rects) => copies.push(rects) }) },
  };
}

const drawingProgram = () => ({ program: {}, vao: {}, samplers: [] });

test("shader views of different sizes draw into one canvas without resizing it on every frame", () => {
  const { gl, resized, viewports } = sizedGl();
  const { player } = shaderPlayer({ gl, program: drawingProgram });
  const copies = [];
  const small = sizedView(100, 50, 0, copies);
  const large = sizedView(300, 200, 0);
  const saved = globalThis.devicePixelRatio;
  globalThis.devicePixelRatio = 1;
  try {
    for (const t of [0, 16, 32]) {
      player.renderShader(small, t);
      player.renderShader(large, t);
      player.fitSharedCanvas(t);
    }
    assert.deepEqual(resized, [["width", 100], ["height", 50], ["width", 300], ["height", 200]], "grown to the largest, once");
    // Each in its top-left corner (GL's y goes up), copied from there.
    assert.deepEqual(viewports.slice(2, 4), [[0, 150, 100, 50], [0, 0, 300, 200]]);
    assert.deepEqual(copies.at(-1), [0, 0, 100, 50, 0, 0, 100, 50]);
    // Only the small one draws now: the canvas keeps its size a second.
    resized.length = 0;
    for (const t of [100, 600]) {
      player.renderShader(small, t);
      player.fitSharedCanvas(t);
    }
    assert.deepEqual(resized, []);
    player.renderShader(small, 1200);
    player.fitSharedCanvas(1200);
    assert.deepEqual(resized, [["width", 100], ["height", 50]], "then fits it");
  } finally {
    globalThis.devicePixelRatio = saved;
  }
});

test("frameRate limits only time-driven shader frames", () => {
  const { gl } = sizedGl();
  const { player } = shaderPlayer({ gl, program: drawingProgram });
  delete player.shaderDirty;
  const copies = [];
  const fill = sizedView(100, 50, 0, copies);
  const s = fill._shader;
  s.layer.frameRate = 60;
  s.layer.slots = [[0, 0]];
  s.words = new Uint32Array(4);
  player.shaderViews = new Set([fill]);
  const frames = [];
  const saved = [globalThis.requestAnimationFrame, globalThis.devicePixelRatio];
  globalThis.requestAnimationFrame = (f) => frames.push(f);
  globalThis.devicePixelRatio = 1;
  try {
    player.shaderFrame(0);
    for (let i = 1; i < 144; i++) {
      assert.equal(frames.length, 1, "keep ticking while skipping draws");
      frames.shift()(i * 1000 / 144);
    }
    assert.equal(copies.length, 60);
    frames.shift()(2000);
    frames.shift()(2001);
    assert.equal(copies.length, 61, "no catch-up after a long gap");
    player.shaderSlot(fill, 0, 0.5);
    frames.shift()(2002);
    assert.equal(copies.length, 62, "an animated uniform draws immediately");
    fill._frame[2] = 150;
    player.shaderDirty(fill);
    frames.shift()(2003);
    assert.equal(copies.length, 63);
    assert.equal(fill._shaderCanvas.width, 150);
    s.since = null;
    frames.shift()(2010);
    assert.equal(frames.length, 0, "a pause stops the clock");
  } finally {
    [globalThis.requestAnimationFrame, globalThis.devicePixelRatio] = saved;
  }
});

/**
 * Runs `f` with a player whose shaders draw: `mount(role, animated)` adds a
 * view with one animated uniform, `drawn` lists each draw as `[view, uniform]`,
 * `frames` the animation frames asked for, and `run(t)` runs those asked for
 * before `t`, to the end of their microtasks.
 */
async function withShaderFrames(f) {
  const { gl } = sizedGl();
  const { player } = shaderPlayer({ gl, program: drawingProgram });
  delete player.shaderDirty;
  player.size = [200, 100];
  const drawn = [];
  const { drawShader } = player;
  player.drawShader = function (el, t) {
    drawn.push([el, new Float32Array(el._shader.words.buffer)[0]]);
    return drawShader.call(this, el, t);
  };
  const mount = (role = 0, animated = false) => {
    const el = sizedView(100, 50, role);
    Object.assign(el, { classList: { add() {}, remove() {}, toggle() {}, contains: () => false }, getBoundingClientRect() {} });
    Object.assign(el._shader, { dirty: false, fresh: [], words: new Uint32Array(1) });
    Object.assign(el._shader.layer, { animated, slots: [[0, 0]] });
    player.shaderViews.add(el);
    return el;
  };
  let frames = [];
  const saved = [globalThis.requestAnimationFrame, globalThis.devicePixelRatio];
  globalThis.requestAnimationFrame = (callback) => frames.push(callback);
  globalThis.devicePixelRatio = 1;
  const run = async (t) => {
    const due = frames;
    frames = [];
    for (const callback of due) callback(t);
    await task();
  };
  try {
    await f({ player, mount, drawn, run, asked: () => frames.length });
  } finally {
    [globalThis.requestAnimationFrame, globalThis.devicePixelRatio] = saved;
  }
}

test("a shader draws what the engine's frame writes in that frame, once", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run, asked }) => {
    const still = mount();
    let value = 0;
    // A spring: it moves a uniform twice in a batch, and wants more frames.
    player.wasm.nsh_frame = () => {
      player.shaderSlot(still, 0, value + 0.5);
      player.shaderSlot(still, 0, ++value);
      if (value < 3) player.requestFrame();
      return -1;
    };
    player.requestFrame();
    for (let i = 1; i <= 3; i++) {
      await run(i * 16);
      assert.deepEqual(drawn.splice(0), [[still, i]], `frame ${i}`);
    }
    assert.equal(asked(), 0, "nothing asks for a frame at rest");
  });
});

test("a shader that runs all the time draws once a frame, after the engine", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run }) => {
    const runs = mount(0, true);
    let value = 0;
    player.wasm.nsh_frame = () => {
      player.shaderSlot(runs, 0, ++value);
      if (value < 3) player.requestFrame();
      return -1;
    };
    // The shader asked for its frame before the animation starts.
    player.shaderDirty(runs);
    await run(0);
    drawn.length = 0;
    player.requestFrame();
    for (let i = 1; i <= 5; i++) await run(i * 16);
    assert.deepEqual(drawn.map(([, v]) => v), [1, 2, 3, 3, 3]);
  });
});

test("what a view's observer marks after the engine's frame draws in that frame", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run, asked }) => {
    const effect = mount();
    player.wasm.nsh_frame = () => {
      // As a `MutationObserver` runs, once the callback is over.
      queueMicrotask(() => player.shaderDirty(effect));
      return -1;
    };
    player.requestFrame();
    await run(16);
    assert.equal(drawn.length, 1);
    assert.equal(asked(), 0);
  });
});

test("the player's own motions step before the engine and the shaders, whichever asked first", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run, asked }) => {
    const view = mount();
    const order = [];
    player.wasm.nsh_frame = () => (order.push("engine"), -1);
    player.requestFrame();
    const el = { scrollLeft: 0, scrollTop: 0 };
    const step = () => {
      order.push("step");
      player.shaderSlot(view, 0, 7);
      if (order.length < 4) player.askStep(el, step);
    };
    player.askStep(el, step);
    player.dropStep(player.askStep(el, () => order.push("dropped")));
    await run(16);
    assert.deepEqual(order, ["step", "engine"]);
    assert.deepEqual(drawn.splice(0), [[view, 7]], "drawn in the frame, once");
    assert.equal(asked(), 1, "a step asked for in a frame runs in the next");
    await run(32);
    await run(48);
    assert.deepEqual(order, ["step", "engine", "step", "step"], "without the engine");
    assert.equal(asked(), 0, "nothing asks for a frame at rest");
  });
});

test("a motion's offsets are read only where a shader may show them", async () => {
  await withShaderFrames(async ({ player, mount, run }) => {
    let reads = 0;
    const el = { get scrollLeft() { return reads++, 0; }, get scrollTop() { return reads++, 0; } };
    player.askStep(el, () => {});
    await run(16);
    assert.equal(reads, 0, "reading them may lay the page out");
    mount();
    player.askStep(el, () => {});
    await run(32);
    assert.equal(reads, 4);
  });
});

test("a motion that throws leaves the others, the engine and the shaders their frame", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run }) => {
    const view = mount();
    const ran = [];
    player.wasm.nsh_frame = () => (ran.push("engine"), -1);
    player.requestFrame();
    player.askStep({}, () => { throw new Error("moved wrong"); });
    player.askStep({}, () => { ran.push("other"); player.shaderSlot(view, 0, 1); });
    await assert.rejects(run(16), /moved wrong/);
    await task();
    assert.deepEqual(ran, ["other", "engine"]);
    assert.equal(drawn.length, 1);
    player.askStep({}, () => ran.push("later"));
    await run(32);
    assert.equal(ran.at(-1), "later");
  });
});

test("an app's motions stop with it", async () => {
  await withShaderFrames(async ({ player, run }) => {
    let steps = 0;
    const el = {};
    const step = () => {
      steps++;
      player.askStep(el, step);
    };
    player.askStep(el, step);
    await run(16);
    player.stop();
    await run(32);
    assert.equal(steps, 1, "none of its steps reaches the next app");
  });
});

test("a shader changed outside a frame waits for the next one", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run, asked }) => {
    const view = mount();
    // Pointer moves: several between two frames.
    for (const v of [1, 2, 3]) player.shaderSlot(view, 0, v);
    await task();
    assert.deepEqual(drawn, []);
    assert.equal(asked(), 1);
    await run(16);
    assert.deepEqual(drawn, [[view, 3]]);
    // One out of sight draws nothing, and asks for nothing more.
    view._shaderVisible = false;
    player.shaderSlot(view, 0, 4);
    await run(32);
    assert.equal(drawn.length, 1);
    assert.equal(asked(), 0);
  });
});

test("a transition the engine's frame starts draws its first frame once", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run }) => {
    const change = mount(2);
    player.view = () => change;
    player.paintInputs = (el) => (el._shader.stale = 0);
    player.wasm.nsh_frame = () => {
      player.op_sht(["sht", 1, 1e6]);
      return -1;
    };
    player.requestFrame();
    await run(16);
    assert.equal(drawn.length, 1, "in the frame it starts");
    await run(32);
    assert.equal(drawn.length, 2, "and it goes on in the next");
  });
});

test("an app that stops leaves the frame its shaders asked for", async () => {
  await withShaderFrames(async ({ player, mount, drawn, run }) => {
    const view = mount();
    let stepped = 0;
    player.wasm.nsh_frame = () => (stepped++, -1);
    player.requestFrame();
    player.shaderDirty(view);
    // What `stop` does with the engine's.
    player.frame = false;
    await run(16);
    assert.equal(stepped, 0);
    assert.equal(drawn.length, 1);
    player.shaderDirty(view);
    await run(32);
    assert.equal(drawn.length, 2, "later changes still draw");
  });
});

test("a screen effect over an animated shader asks for one shader frame at a time", () => {
  const { gl } = sizedGl();
  const { player } = shaderPlayer({ gl, program: drawingProgram });
  // The real one, which the screen effect's marks go through.
  delete player.shaderDirty;
  let pictures = 0;
  player.paintInputs = (el) => {
    el._shader.stale = 0;
    pictures++;
  };
  player.size = [200, 100];
  const fill = sizedView(100, 50, 0);
  const screen = sizedView(0, 0, 3);
  screen._shader.layer.animated = false;
  player.shaderViews = new Set([fill, screen]);
  const frames = [];
  const saved = [globalThis.requestAnimationFrame, globalThis.devicePixelRatio];
  globalThis.requestAnimationFrame = (f) => frames.push(f);
  globalThis.devicePixelRatio = 1;
  try {
    player.shaderFrame(0);
    for (let n = 1; n <= 5; n++) {
      assert.equal(frames.length, 1, `one callback queued after frame ${n}`);
      frames.shift()(n * 16);
    }
    // Each frame after the first, the screen effect pictures what the fill
    // drew.
    assert.equal(pictures, 5);
    assert.equal(frames.length, 1);
  } finally {
    [globalThis.requestAnimationFrame, globalThis.devicePixelRatio] = saved;
  }
});

/**
 * Runs `f(player, view, frames, drawn)` with a canvas view whose draws are
 * counted, and the frames `requestAnimationFrame` was asked for.
 */
async function withCanvasView(f) {
  const { player } = fakePlayer();
  const view = { _id: 7, _kind: "canvas" };
  const drawn = [];
  player.view = (id) => (id === view._id ? view : null);
  player.draw = (el) => drawn.push(el._ops);
  const frames = [];
  const saved = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = (callback) => frames.push(callback);
  try {
    await f(player, view, frames, drawn);
  } finally {
    globalThis.requestAnimationFrame = saved;
  }
}

const task = () => new Promise((resolve) => setTimeout(resolve, 0));

test("a canvas redrawn by several batches before a frame is drawn once, at the frame", async () => {
  await withCanvasView(async (player, view, frames, drawn) => {
    // Each pointer move or socket message is a task with a batch of its own.
    for (const ops of [["a"], ["b"], ["c"]]) {
      player.op_cv(["cv", view._id, ops]);
      await task();
    }
    assert.deepEqual(drawn, [], "nothing is drawn before the frame");
    assert.equal(frames.length, 1, "one frame asked for");
    frames.shift()(16);
    assert.deepEqual(drawn, [["c"]], "the last drawing, once");
    assert.equal(frames.length, 0);
  });
});

test("a canvas an animation frame changes is drawn in that frame", async () => {
  await withCanvasView(async (player, view, frames, drawn) => {
    view._ops = ["path"];
    view._slots = [0];
    // The engine's frame steps a canvas slot (`canvas:0`) in its batch.
    player.wasm.nsh_frame = () => {
      player.op_a(["a", view._id, "canvas:0", "0.5"]);
      return -1;
    };
    player.requestFrame();
    assert.equal(frames.length, 1);
    frames.shift()(16);
    await Promise.resolve();
    assert.deepEqual(drawn, [["path"]], "drawn before the frame's paint");
    assert.equal(frames.length, 0, "not left for the next frame");
  });
});

test("a picture of a canvas draws its pending drawing first", async () => {
  await withCanvasView(async (player, view, frames, drawn) => {
    player.op_cv(["cv", view._id, ["new"]]);
    player.flushDraws();
    assert.deepEqual(drawn, [["new"]]);
    frames.shift()(16);
    assert.deepEqual(drawn, [["new"]], "the frame has nothing left to draw");
  });
});

test("a picture taken again reads the styles of what changed only", () => {
  const { player } = fakePlayer();
  const read = [];
  const node = (name, children = []) => ({
    name,
    children,
    classList: { contains: () => false },
    contains: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 10, height: 10 }),
  });
  const leaf = node("leaf");
  const inner = node("inner", [leaf]);
  const other = node("other");
  const host = node("host", [inner, other]);
  const cx = new Proxy({}, { get: () => () => {} });
  const saved = globalThis.getComputedStyle;
  globalThis.getComputedStyle = (el) => {
    read.push(el.name);
    return { display: "block", opacity: "1", visibility: "visible", backgroundColor: "transparent", borderTopWidth: "0px" };
  };
  player.paintGen = 0;
  player.paintReset = 0;
  try {
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
    assert.deepEqual(read, ["inner", "leaf", "other"]);
    read.length = 0;
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
    assert.deepEqual(read, [], "kept");
    player.touchAll([{ type: "attributes", target: inner }]);
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
    assert.deepEqual(read, ["inner", "leaf"], "it and what it holds");
    read.length = 0;
    player.paintReset = ++player.paintGen;
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
    assert.deepEqual(read, ["inner", "leaf", "other"], "a new color scheme: all");
  } finally {
    globalThis.getComputedStyle = saved;
  }
});

test("paintTree draws CSS outlines and non-uniform per-side borders", () => {
  const { player } = fakePlayer();
  const node = (name, rect) => ({
    name,
    children: [],
    classList: { contains: () => false },
    contains: () => false,
    getBoundingClientRect: () => rect,
  });
  const outlined = node("outlined", { left: 10, top: 20, width: 100, height: 40 });
  const chevron = node("chevron", { left: 200, top: 30, width: 8, height: 8 });
  const host = { children: [outlined, chevron] };
  const ops = [];
  const cx = {
    strokeStyle: "",
    lineWidth: 0,
    globalAlpha: 1,
    save() {},
    restore() {},
    beginPath() {},
    roundRect(x, y, w, h, radii) { ops.push(["roundRect", x, y, w, h, radii]); },
    moveTo(x, y) { ops.push(["moveTo", x, y]); },
    lineTo(x, y) { ops.push(["lineTo", x, y]); },
    stroke() { ops.push(["stroke", this.strokeStyle, this.lineWidth]); },
    fill() {},
    clip() {},
  };
  const saved = globalThis.getComputedStyle;
  globalThis.getComputedStyle = (el) => {
    if (el === outlined) {
      return {
        display: "block", opacity: "1", visibility: "visible", backgroundColor: "transparent",
        overflowX: "visible", overflowY: "visible",
        borderTopLeftRadius: "20px", borderTopRightRadius: "20px", borderBottomRightRadius: "20px", borderBottomLeftRadius: "20px",
        borderTopWidth: "0px", borderRightWidth: "0px", borderBottomWidth: "0px", borderLeftWidth: "0px",
        outlineWidth: "1px", outlineStyle: "solid", outlineColor: "rgb(122, 117, 127)", outlineOffset: "-1px",
      };
    }
    return {
      display: "block", opacity: "1", visibility: "visible", backgroundColor: "transparent",
      overflowX: "visible", overflowY: "visible",
      borderTopWidth: "0px", borderRightWidth: "2px", borderRightStyle: "solid", borderRightColor: "rgb(73, 69, 78)",
      borderBottomWidth: "2px", borderBottomStyle: "solid", borderBottomColor: "rgb(73, 69, 78)", borderLeftWidth: "0px",
      outlineWidth: "0px", outlineStyle: "none",
    };
  };
  player.paintGen = player.paintReset = 0;
  try {
    player.paintTree(cx, host, { left: 0, top: 0 }, 1, null, null, 0);
  } finally {
    globalThis.getComputedStyle = saved;
  }
  assert.deepEqual(ops, [
    ["roundRect", 10.5, 20.5, 99, 39, [19.5, 19.5, 19.5, 19.5]],
    ["stroke", "rgb(122, 117, 127)", 1],
    ["moveTo", 207, 30],
    ["lineTo", 207, 38],
    ["stroke", "rgb(73, 69, 78)", 2],
    ["moveTo", 200, 37],
    ["lineTo", 208, 37],
    ["stroke", "rgb(73, 69, 78)", 2],
  ]);
});

test("canvas icons share a timer and start only a batch per frame", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let now = 0;
  t.mock.method(performance, "now", () => now);
  panFrames(({ frame, pending }) => {
    const { player } = fakePlayer();
    const started = [];
    player.stillCanvas = (el) => started.push(el);
    const icons = Array.from({ length: 80 }, (_, id) => ({ id }));
    for (const icon of icons) player.queueStill(icon);
    const changing = icons[0];
    const removed = icons[1];
    now = 250;
    player.cancelStill(changing);
    player.queueStill(changing);
    player.cancelStill(removed);
    now = 500;
    t.mock.timers.tick(500);
    assert.equal(pending(), 1);
    frame(now);
    assert.ok(started.length > 0 && started.length < 78);
    for (let i = 0; i < icons.length && pending(); i++) frame(now);
    assert.deepEqual(started, icons.slice(2));
    now = 750;
    t.mock.timers.tick(250);
    frame(now);
    assert.equal(started.at(-1), changing, "the redrawn icon gets its full rest");

    player.queueStill(changing);
    t.mock.timers.tick(500);
    assert.equal(pending(), 1);
    player.stop();
    assert.equal(pending(), 0);
  });
});

test("a slow canvas readback leaves the remaining icons for another frame", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let now = 0;
  t.mock.method(performance, "now", () => now);
  panFrames(({ frame, pending }) => {
    const { player } = fakePlayer();
    const started = [];
    player.stillCanvas = (icon) => {
      started.push(icon.id);
      now += icon.cost;
    };
    for (const [id, cost] of [2, 2, 9, 1].entries()) player.queueStill({ id, cost });
    now = 500;
    t.mock.timers.tick(500);
    frame(now);
    assert.deepEqual(started, [0, 1], "yield when the readbacks use up the frame budget");
    frame(now);
    assert.deepEqual(started, [0, 1, 2], "one expensive readback still makes progress");
    frame(now);
    assert.deepEqual(started, [0, 1, 2, 3]);
    assert.equal(pending(), 0);
  });
});

test("a canvas icon ignores a late read or decode and stays live on failure", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const { player } = fakePlayer();
  const { document, devicePixelRatio, FileReader } = globalThis;
  t.after(() => Object.assign(globalThis, { document, devicePixelRatio, FileReader }));
  globalThis.devicePixelRatio = 2;
  const reads = [], decodes = [];
  globalThis.FileReader = class {
    readAsDataURL() {
      this.result = "data:image/png;base64,AAAA";
      reads.push(this);
    }
  };
  globalThis.document = {
    createElement: () => ({ decode: () => new Promise((resolve, reject) => decodes.push({ resolve, reject })) }),
  };
  const cx = new Proxy({}, { get: () => () => {} });
  const icon = { _slots: [], _ops: [["fillRect", 0, 0, 8, 8]], _frame: [0, 0, 16, 16] };
  const canvas = icon._canvas = {
    parentNode: icon, isConnected: true, getContext: () => cx,
    toBlob: (done) => done(new Blob(["icon"])), replaceWith: t.mock.fn(),
  };
  const draw = async (ms = 500) => {
    player.draw(icon);
    now += ms;
    panFrames(({ frame }) => {
      t.mock.timers.tick(ms);
      frame(now);
    });
    await Promise.resolve();
  };
  for (let i = 0; i < 4; i++) await draw(250);
  assert.equal(reads.length, 0);
  await draw();
  await draw();
  reads[0].onload();
  await Promise.resolve();
  assert.equal(decodes.length, 0, "a late read cannot start decoding");
  reads[1].onload();
  await Promise.resolve();
  assert.equal(decodes.length, 1);
  await draw();
  reads[2].onload();
  await Promise.resolve();
  decodes[0].resolve();
  await Promise.resolve();
  assert.ok(icon._settling, "a late decode leaves the newer job alone");
  decodes[1].reject(new Error("blocked image"));
  await Promise.resolve();
  assert.equal(icon._settling, null);
  await draw();
  reads[3].onerror();
  await Promise.resolve();
  assert.equal(icon._settling, null);
  assert.equal(canvas.replaceWith.mock.callCount(), 0);
  assert.equal(canvas.width, 32);

  globalThis.devicePixelRatio = 1.5;
  for (const width of [64, 14.3, 15]) {
    icon._frame[2] = width;
    await draw();
  }
  icon._frame[2] = 16;
  icon._slots = [1];
  await draw();
  icon._slots = [];
  icon._ops = [["fillText", "a", 0, 0]];
  await draw();
  assert.equal(reads.length, 4, "large, fractional, animated and text drawings stay live");

  icon._ops = [["fillRect", 0, 0, 8, 8]];
  await draw();
  player.stop();
  reads[4].onload();
  await Promise.resolve();
  assert.equal(decodes.length, 2, "a stopped player drops an unfinished picture");
});

test("a canvas that drew a cross-origin image is left out of shaders' pictures", () => {
  const { player } = fakePlayer();
  const image = (src, crossOrigin = null) => [src, { img: { src, currentSrc: src, crossOrigin }, ready: true, waiting: new Set() }];
  const cx = new Proxy({}, { get: () => () => {} });
  const canvasOf = (src) => ({
    _frame: [0, 0, 10, 10],
    _slots: [],
    _ops: [["drawImage", src, null, 0, 0, 10, 10]],
    _canvas: { width: 0, height: 0, getContext: () => cx },
  });
  Object.assign(player, {
    asset: (uri) => uri,
    zoomOf: () => 1,
    images: new Map([
      image("https://cdn.example/a.png"),
      image("https://cdn.example/cors.png", "anonymous"),
      image("https://app.example/b.png"),
      image("data:image/png;base64,AAAA"),
    ]),
  });
  const saved = [globalThis.location, globalThis.devicePixelRatio];
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 1;
  try {
    const foreign = canvasOf("https://cdn.example/a.png");
    const cors = canvasOf("https://cdn.example/cors.png");
    const own = canvasOf("https://app.example/b.png");
    const inline = canvasOf("data:image/png;base64,AAAA");
    for (const el of [foreign, cors, own, inline]) player.draw(el);
    assert.equal(foreign._canvas._tainted, true);
    assert.ok(!cors._canvas._tainted);
    assert.ok(!own._canvas._tainted);
    assert.ok(!inline._canvas._tainted);
  } finally {
    [globalThis.location, globalThis.devicePixelRatio] = saved;
  }
  const drawn = [];
  const picture = new Proxy({}, { get: (_, name) => (name === "drawImage" ? (c) => drawn.push(c.name) : () => {}) });
  const canvas = (name, tainted) => ({
    name,
    tagName: "CANVAS",
    width: 10,
    height: 10,
    _tainted: tainted,
    children: [],
    classList: { contains: () => false },
    contains: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 10, height: 10 }),
  });
  const host = { children: [canvas("tainted", true), canvas("clean", false)] };
  const savedStyle = globalThis.getComputedStyle;
  globalThis.getComputedStyle = () => ({ display: "block", opacity: "1", visibility: "visible", backgroundColor: "transparent", borderTopWidth: "0px" });
  player.paintGen = player.paintReset = 0;
  try {
    player.paintTree(picture, host, { left: 0, top: 0 }, 1, null, null, 0);
  } finally {
    globalThis.getComputedStyle = savedStyle;
  }
  assert.deepEqual(drawn, ["clean"]);
});

test("paintTree composites a tinted image through source-in without filling its CSS mask background", () => {
  const { player } = fakePlayer();
  const scratchOps = [];
  const resizes = [];
  let created = 0;
  const scratchCx = {
    globalAlpha: 1,
    globalCompositeOperation: "source-over",
    fillStyle: "",
    imageSmoothingEnabled: true,
    setTransform(...args) { scratchOps.push(["setTransform", ...args]); },
    clearRect(...args) { scratchOps.push(["clearRect", ...args]); },
    drawImage(target, ...args) {
      scratchOps.push(["drawImage", target.name, this.globalCompositeOperation, this.imageSmoothingEnabled, ...args]);
    },
    fillRect(...args) {
      scratchOps.push(["fillRect", this.globalCompositeOperation, this.fillStyle, ...args]);
    },
  };
  let sw = 0, sh = 0;
  const scratchCanvas = {
    name: "scratch",
    get width() { return sw; },
    set width(v) { sw = v; resizes.push(["w", v]); },
    get height() { return sh; },
    set height(v) { sh = v; resizes.push(["h", v]); },
    getContext: (kind) => (kind === "2d" ? scratchCx : null),
  };

  const makeImg = (name, props = {}) => ({
    name,
    tagName: "IMG",
    src: "https://app.example/icon@2x.png",
    currentSrc: "https://app.example/icon@2x.png",
    crossOrigin: null,
    complete: true,
    naturalWidth: 40,
    naturalHeight: 20,
    _density: 2,
    children: [],
    classList: { contains: (c) => c === "nsh-hidden" },
    contains: () => false,
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 50, height: 40 }),
    ...props,
  });

  const img1 = makeImg("icon1");
  const tinted1 = {
    _kind: "image",
    _tint: "rgb(255, 64, 32)",
    _src: img1.src,
    _fit: "none",
    _position: "right 4px bottom 2px",
    _pixelated: true,
    _loaded: true,
    _img: img1,
    children: [img1],
    classList: { contains: () => false },
    contains: (n) => n === img1,
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 50, height: 40 }),
  };
  // An `<Image>` with `tintColor` but no `src` has no `_tintClass`: its own view background still paints.
  const emptyImg = makeImg("empty", { src: "", currentSrc: "", complete: false, naturalWidth: 0, naturalHeight: 0 });
  const emptyTinted = {
    _kind: "image",
    _tint: "rgb(255, 0, 0)",
    _src: "",
    _loaded: false,
    _img: emptyImg,
    children: [emptyImg],
    classList: { contains: () => false },
    contains: (n) => n === emptyImg,
    getBoundingClientRect: () => ({ left: 80, top: 0, width: 20, height: 10 }),
  };

  const destOps = [];
  let path = null;
  let clipped = null;
  const makeDestCx = (withTransform) => {
    const cx = {
      globalAlpha: 1,
      fillStyle: "",
      imageSmoothingEnabled: true,
      ...(withTransform ? { getTransform: () => ({ a: 2, b: 0, c: 0, d: 2, e: 0, f: 0 }) } : {}),
      save() { destOps.push(["save"]); },
      restore() { clipped = null; destOps.push(["restore"]); },
      beginPath() { path = null; },
      roundRect(x, y, w, h, radii) { path = [x, y, w, h, radii]; },
      fill() { destOps.push(["fill", this.fillStyle, path]); },
      clip() { clipped = path; destOps.push(["clip", path]); },
      drawImage(target, ...args) {
        destOps.push(["drawImage", target.name, this.globalAlpha, this.imageSmoothingEnabled, clipped, ...args]);
      },
    };
    return cx;
  };

  const saved = [globalThis.getComputedStyle, globalThis.document, globalThis.location, globalThis.devicePixelRatio];
  globalThis.document = {
    createElement: (tag) => {
      assert.equal(tag, "canvas");
      created += 1;
      return scratchCanvas;
    },
  };
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 2;
  globalThis.getComputedStyle = (el) => ({
    display: "block",
    opacity: el === tinted1 ? "0.5" : "1",
    visibility: el.classList.contains("nsh-hidden") ? "hidden" : "visible",
    // `_tintClass` sets `background-color: el._tint` on `tinted1` in the DOM.
    backgroundColor: el === tinted1 ? tinted1._tint : el === emptyTinted ? "rgb(10, 20, 30)" : "transparent",
    overflowX: "clip",
    overflowY: "clip",
    borderTopLeftRadius: el === tinted1 ? "12px" : "0px",
    borderTopRightRadius: el === tinted1 ? "12px" : "0px",
    borderBottomRightRadius: el === tinted1 ? "12px" : "0px",
    borderBottomLeftRadius: el === tinted1 ? "12px" : "0px",
    borderTopWidth: "0px",
  });
  player.paintGen = player.paintReset = 0;
  try {
    player.paintTree(makeDestCx(true), { children: [tinted1, emptyTinted] }, { left: 0, top: 0 }, 1, null, null, 0);
    assert.equal(created, 1);
    assert.deepEqual(resizes, [["w", 100], ["h", 80]]);
    // `tinted1` never fills its solid `_tintClass` background; `emptyTinted` (no `_src`) keeps its own view background.
    assert.deepEqual(
      destOps.filter((op) => op[0] === "fill"),
      [["fill", "rgb(10, 20, 30)", [80, 0, 20, 10, [0, 0, 0, 0]]]],
    );
    // 40x20 @2x is 20x10 pt; in a 50x40 box at `right 4px bottom 2px`: x = 30 - 4 = 26, y = 30 - 2 = 28.
    assert.deepEqual(scratchOps, [
      ["setTransform", 2, 0, 0, 2, 0, 0],
      ["drawImage", "icon1", "source-over", false, 26, 28, 20, 10],
      ["fillRect", "source-in", "rgb(255, 64, 32)", 0, 0, 50, 40],
    ]);
    assert.deepEqual(
      destOps.filter((op) => op[0] === "drawImage"),
      [["drawImage", "scratch", 0.5, false, [10, 20, 50, 40, [12, 12, 12, 12]], 0, 0, 100, 80, 10, 20, 50, 40]],
    );

    // A second paint with a smaller contain-fitted image and a mock `cx` without `getTransform`
    // reuses and clears the scratch canvas in place at `devicePixelRatio`.
    scratchOps.length = 0;
    destOps.length = 0;
    resizes.length = 0;
    const img2 = makeImg("icon2", { _density: 1, naturalWidth: 40, naturalHeight: 20 });
    const tinted2 = {
      _kind: "image",
      _tint: "rgba(0, 128, 255, 0.75)",
      _src: img2.src,
      _fit: "contain",
      _position: "",
      _pixelated: false,
      _loaded: true,
      _img: img2,
      children: [img2],
      classList: { contains: () => false },
      contains: (n) => n === img2,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 30, height: 30 }),
    };
    player.paintTree(makeDestCx(false), { children: [tinted2] }, { left: 0, top: 0 }, 1, null, null, 0);
    assert.equal(created, 1, "reuses the scratch canvas");
    assert.deepEqual(resizes, [], "cleared in place without reallocating");
    assert.deepEqual(scratchOps, [
      ["setTransform", 1, 0, 0, 1, 0, 0],
      ["clearRect", 0, 0, 100, 80],
      ["setTransform", 2, 0, 0, 2, 0, 0],
      ["drawImage", "icon2", "source-over", true, 0, 7.5, 30, 15],
      ["fillRect", "source-in", "rgba(0, 128, 255, 0.75)", 0, 0, 30, 30],
    ]);
    assert.deepEqual(
      destOps.filter((op) => op[0] === "drawImage"),
      [["drawImage", "scratch", 1, true, [0, 0, 30, 30, [0, 0, 0, 0]], 0, 0, 60, 60, 0, 0, 30, 30]],
    );

    // `scale-down` matches `applyTint` (fits as `contain` even when larger than the natural size).
    scratchOps.length = 0;
    destOps.length = 0;
    const img3 = makeImg("icon3", { _density: 1, naturalWidth: 48, naturalHeight: 24 });
    const tinted3 = {
      _kind: "image",
      _tint: "rgb(10, 20, 30)",
      _src: img3.src,
      _fit: "scale-down",
      _position: "",
      _pixelated: false,
      _loaded: true,
      _img: img3,
      children: [img3],
      classList: { contains: () => false },
      contains: (n) => n === img3,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 60, height: 50 }),
    };
    player.paintTree(makeDestCx(false), { children: [tinted3] }, { left: 0, top: 0 }, 1, null, null, 0);
    assert.deepEqual(scratchOps, [
      ["setTransform", 2, 0, 0, 2, 0, 0],
      ["drawImage", "icon3", "source-over", true, 0, 10, 60, 30],
      ["fillRect", "source-in", "rgb(10, 20, 30)", 0, 0, 60, 50],
    ]);
  } finally {
    [globalThis.getComputedStyle, globalThis.document, globalThis.location, globalThis.devicePixelRatio] = saved;
  }
});

test("paintTree uses a separate main-memory scratch canvas for tinted images in steady pictures", () => {
  const { player } = fakePlayer();
  const created = [];
  const makeCanvas = (label) => {
    const ops = [];
    const cx = {
      globalAlpha: 1,
      globalCompositeOperation: "source-over",
      fillStyle: "",
      imageSmoothingEnabled: true,
      setTransform() {},
      clearRect() {},
      drawImage(target) { ops.push(["drawImage", target.name]); },
      fillRect() {},
      save() {},
      restore() {},
    };
    return {
      name: label,
      width: 0,
      height: 0,
      ops,
      getContext(kind, options) {
        if (kind === "2d" && options) this.options = options;
        return kind === "2d" ? cx : null;
      },
    };
  };
  const img = {
    name: "icon",
    tagName: "IMG",
    src: "https://app.example/icon.png",
    currentSrc: "https://app.example/icon.png",
    crossOrigin: null,
    complete: true,
    naturalWidth: 20,
    naturalHeight: 20,
    _density: 1,
    children: [],
    classList: { contains: (c) => c === "nsh-hidden" },
    contains: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 20, height: 20 }),
  };
  const tinted = {
    _kind: "image",
    _tint: "rgb(255, 0, 0)",
    _src: img.src,
    _fit: "contain",
    _position: "",
    _loaded: true,
    _img: img,
    children: [img],
    classList: { contains: () => false },
    contains: (n) => n === img,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 20, height: 20 }),
  };
  const makeDest = (steady) => {
    const draws = [];
    return {
      draws,
      cx: {
        canvas: { _steady: steady },
        globalAlpha: 1,
        fillStyle: "",
        save() {},
        restore() {},
        beginPath() {},
        roundRect() {},
        clip() {},
        fill() {},
        drawImage(target) { draws.push(target); },
      },
    };
  };
  const saved = [
    globalThis.getComputedStyle,
    globalThis.document,
    globalThis.OffscreenCanvas,
    globalThis.location,
    globalThis.devicePixelRatio,
  ];
  globalThis.OffscreenCanvas = undefined;
  globalThis.document = {
    createElement: () => {
      const c = makeCanvas(`c${created.length}`);
      created.push(c);
      return c;
    },
  };
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 1;
  globalThis.getComputedStyle = (el) => ({
    display: "block",
    opacity: "1",
    visibility: el.classList.contains("nsh-hidden") ? "hidden" : "visible",
    backgroundColor: el === tinted ? tinted._tint : "transparent",
    borderTopWidth: "0px",
  });
  player.paintGen = player.paintReset = 0;
  try {
    const gpuDest = makeDest(false);
    player.paintTree(gpuDest.cx, { children: [tinted] }, { left: 0, top: 0 }, 1, null, null, 0);
    const steadyDest = makeDest(true);
    player.paintTree(steadyDest.cx, { children: [tinted] }, { left: 0, top: 0 }, 1, null, null, 0);
    player.paintTree(steadyDest.cx, { children: [tinted] }, { left: 0, top: 0 }, 1, null, null, 0);

    assert.equal(created.length, 2);
    assert.equal(gpuDest.draws[0], player._tintCanvas);
    assert.equal(steadyDest.draws[0], player._steadyTintCanvas);
    assert.equal(steadyDest.draws[1], player._steadyTintCanvas, "reuses the steady scratch canvas");
    assert.notEqual(player._tintCanvas, player._steadyTintCanvas);
    assert.equal(player._steadyTintCanvas._steady, true);
    assert.deepEqual(player._steadyTintCanvas.options, { willReadFrequently: true });
    assert.equal(player._tintCanvas.options, undefined);
  } finally {
    [
      globalThis.getComputedStyle,
      globalThis.document,
      globalThis.OffscreenCanvas,
      globalThis.location,
      globalThis.devicePixelRatio,
    ] = saved;
  }
});

test("unloaded and cross-origin tinted images neither paint a solid tint block nor taint the picture", () => {
  const { player } = fakePlayer();
  const scratchDraws = [];
  const scratchCanvas = {
    name: "scratch",
    width: 0,
    height: 0,
    getContext: () => ({
      setTransform() {},
      clearRect() {},
      drawImage(img) { scratchDraws.push(img.name); },
      fillRect() {},
    }),
  };
  const makeTinted = (name, src, { loaded, complete, naturalWidth, crossOrigin = null, ph = null }) => {
    const img = {
      name,
      tagName: "IMG",
      src,
      currentSrc: src,
      crossOrigin,
      complete,
      naturalWidth,
      naturalHeight: naturalWidth,
      children: [],
      classList: { contains: (c) => c === "nsh-hidden" },
      contains: () => false,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 24, height: 24 }),
    };
    return {
      _kind: "image",
      _tint: "rgb(255, 0, 128)",
      _src: src,
      _fit: "cover",
      _position: "",
      _loaded: loaded,
      _img: img,
      _ph: ph,
      children: ph ? [ph, img] : [img],
      classList: { contains: () => false },
      contains: (n) => n === img || n === ph,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 24, height: 24 }),
    };
  };
  const placeholder = {
    name: "placeholder",
    tagName: "IMG",
    src: "https://app.example/ph.png",
    currentSrc: "https://app.example/ph.png",
    crossOrigin: null,
    complete: true,
    naturalWidth: 24,
    naturalHeight: 24,
    children: [],
    classList: { contains: () => false },
    contains: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 24, height: 24 }),
  };

  const pending = makeTinted("pending", "https://app.example/pending.png", {
    loaded: false,
    complete: false,
    naturalWidth: 0,
    ph: placeholder,
  });
  const broken = makeTinted("broken", "https://app.example/broken.png", {
    loaded: false,
    complete: true,
    naturalWidth: 0,
  });
  const foreign = makeTinted("foreign", "https://cdn.example/foreign.png", {
    loaded: true,
    complete: true,
    naturalWidth: 24,
  });
  const cors = makeTinted("cors", "https://cdn.example/cors.png", {
    loaded: true,
    complete: true,
    naturalWidth: 24,
    crossOrigin: "anonymous",
  });

  const fills = [];
  const destDraws = [];
  const cx = {
    globalAlpha: 1,
    fillStyle: "",
    save() {},
    restore() {},
    beginPath() {},
    roundRect() {},
    clip() {},
    fill() { fills.push(this.fillStyle); },
    drawImage(target) { destDraws.push(target.name); },
  };

  const saved = [globalThis.getComputedStyle, globalThis.document, globalThis.location, globalThis.devicePixelRatio];
  globalThis.document = { createElement: () => scratchCanvas };
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 1;
  globalThis.getComputedStyle = (el) => ({
    display: "block",
    opacity: "1",
    visibility: el.classList.contains("nsh-hidden") ? "hidden" : "visible",
    backgroundColor: el._tint ?? "transparent",
    objectFit: "cover",
    objectPosition: "50% 50%",
    borderTopWidth: "0px",
  });
  player.paintGen = player.paintReset = 0;
  try {
    player.paintTree(cx, { children: [pending, broken, foreign, cors] }, { left: 0, top: 0 }, 1, null, null, 0);
  } finally {
    [globalThis.getComputedStyle, globalThis.document, globalThis.location, globalThis.devicePixelRatio] = saved;
  }
  assert.deepEqual(fills, [], "no solid tint background is filled");
  assert.deepEqual(scratchDraws, ["cors"], "only the loaded CORS-allowed tinted image touches the scratch canvas");
  assert.deepEqual(destDraws, ["placeholder", "scratch"], "the pending image's placeholder still paints, followed by the CORS tinted image");
});

test("one painting stops at several views and gives each what painting up to it gives", () => {
  const { player } = fakePlayer();
  const node = (name, left, children = []) => ({
    name,
    children,
    classList: { contains: () => false },
    contains(el) {
      return children.some((c) => c === el || c.contains(el));
    },
    getBoundingClientRect: () => ({ left, top: 0, width: 10, height: 10 }),
  });
  const r1 = node("r1", 20);
  const inside = node("inside", 40, [node("deep", 41)]);
  const r2 = node("r2", 60);
  const hidden = node("hidden", 70, [node("r3", 70)]);
  const r3 = hidden.children[0];
  const host = node("host", 0, [node("a", 10), r1, inside, r2, hidden, node("z", 90)]);
  const log = [];
  const cx = new Proxy({}, { get: (_, name) => (name === "roundRect" ? (x) => log.push(x) : () => {}) });
  const savedStyle = globalThis.getComputedStyle;
  globalThis.getComputedStyle = (el) => ({
    display: "block",
    opacity: "1",
    visibility: el === hidden ? "hidden" : "visible",
    backgroundColor: "red",
    borderTopWidth: "0px",
  });
  player.paintGen = player.paintReset = 0;
  try {
    const own = new Map();
    for (const stop of [r1, r2, r3]) {
      log.length = 0;
      player.paintTree(cx, host, { left: 0, top: 0 }, 1, stop, null, 0);
      own.set(stop, [...log]);
    }
    log.length = 0;
    const shared = new Map();
    const stops = new Map([r1, r2, r3].map((el) => [el, () => shared.set(el, [...log])]));
    assert.equal(player.paintTree(cx, host, { left: 0, top: 0 }, 1, stops, null, 0), true);
    assert.equal(stops.size, 0, "every view reached");
    for (const el of [r1, r2, r3]) assert.deepEqual(shared.get(el), own.get(el), el.name);
    assert.deepEqual([...new Set(own.get(r2))], [10, 20, 40, 41], "what draws before it, its own tree not");
    assert.ok(!log.includes(90), "painting stops once the last stop is snapped");
  } finally {
    globalThis.getComputedStyle = savedStyle;
  }
});

test("backdrops close together on whole pixels share one painting", () => {
  const { player } = fakePlayer();
  const d = (x, y, pw = 80, ph = 60, ratio = 2) => ({ x, y, pw, ph, ratio });
  const due = [d(0, 0), d(50, 0), d(0, 500), d(100.25, 0), d(0, 520)];
  const sets = player.backdropSets(due);
  assert.deepEqual(
    sets.map((s) => s.at.map(([m, at]) => [due.indexOf(m), at])),
    [
      [[0, [0, 0]], [1, [100, 0]]],
      [[2, [0, 0]], [4, [0, 40]]],
    ],
  );
  assert.deepEqual([sets[0].x, sets[0].y, sets[0].w, sets[0].h], [0, 0, 180, 60]);
  const rtl = [d(50, 20), d(0, 0)];
  const rtlSets = player.backdropSets(rtl);
  assert.deepEqual(
    rtlSets.map((s) => [s.x, s.y, s.w, s.h, s.at.map(([m, at]) => [rtl.indexOf(m), at])]),
    [[0, 0, 180, 100, [[0, [100, 40]], [1, [0, 0]]]]],
  );
  // A view at another `renderScale` paints at its own scale: never shared.
  const mixed = [d(0, 0), d(50, 0, 40, 30, 1)];
  assert.deepEqual(player.backdropSets(mixed), []);
});

test("a backdrop that meets another shader drawing this frame paints its own", () => {
  const { player } = fakePlayer();
  const reader = (left, top, width, height, stale = 2, dirty = false) => ({
    isConnected: true,
    _shaderVisible: true,
    _frame: [left, top, width, height],
    _shader: { layer: { role: 0, overflow: 0 }, stale, dirty, pictures: [] },
    getBoundingClientRect: () => ({ left, top, width, height, right: left + width, bottom: top + height }),
  });
  const card = reader(0, 0, 100, 60);
  const inCard = reader(10, 10, 40, 40);
  const first = reader(0, 100, 40, 40);
  const second = reader(48, 100, 40, 40);
  const onEffect = reader(96, 100, 40, 40);
  const effect = reader(130, 90, 20, 20, 0, true);
  const inactive = reader(0, 100, 40, 40, 0, true);
  const still = reader(40, 90, 4, 4, 0, false);
  player.shaderViews = new Set([card, inCard, first, second, onEffect, effect, inactive, still]);
  player.shaderDraws = (_, el) => el !== inactive;
  player.pictureCanvas = () => ({ cx: { setTransform() {}, drawImage() {} } });
  const shared = { width: 0, height: 0, getContext: () => ({ setTransform() {}, clearRect() {} }) };
  player._sharedBackdrop = shared;
  let paints = 0;
  player.paintHost = () => {
    paints += 1;
  };
  player.watchPaint = () => {};
  player.turned = () => false;
  const savedRatio = globalThis.devicePixelRatio;
  globalThis.devicePixelRatio = 1;
  try {
    player.shareBackdrops();
  } finally {
    globalThis.devicePixelRatio = savedRatio;
  }
  const own = [card, inCard, first, second, onEffect].map((el) => Boolean(el._shader.stale & 2));
  assert.deepEqual(own, [true, true, false, false, true]);
  assert.equal(paints, 1);
  assert.deepEqual([shared.width, shared.height], [88, 40]);
});

test("an image whose download failed is requested again when the canvas gets a new drawing", () => {
  const { player } = fakePlayer();
  const made = [];
  class StubImage {
    constructor() {
      made.push(this);
      this.naturalWidth = 10;
      this.naturalHeight = 10;
    }
    removeAttribute() {}
    onload() {}
    onerror() {}
  }
  const drawn = [];
  const cx = new Proxy({}, { get: (_, name) => (name === "drawImage" ? (...args) => drawn.push(args[0]) : () => {}) });
  const view = {
    _id: 7,
    _frame: [0, 0, 10, 10],
    _slots: [],
    _canvas: { width: 0, height: 0, getContext: () => cx },
  };
  player.images = new Map();
  player.view = (id) => (id === view._id ? view : null);
  const frames = [];
  const saved = [globalThis.Image, globalThis.requestAnimationFrame, globalThis.location, globalThis.devicePixelRatio];
  globalThis.Image = StubImage;
  globalThis.requestAnimationFrame = (callback) => frames.push(callback);
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 1;
  try {
    const ops = [["drawImage", "https://app.example/a.png", null, 0, 0, 10, 10]];
    player.op_cv(["cv", view._id, ops]);
    frames.shift()(16);
    assert.equal(made.length, 1, "the first drawing asks for it");
    assert.deepEqual(drawn, [], "it draws nothing before it loads");
    made[0].onerror();
    player.op_cv(["cv", view._id, ops]);
    frames.shift()(16);
    assert.equal(made.length, 2, "a new drawing asks again");
    made[1].onload();
    frames.shift()(16);
    assert.deepEqual(drawn, [made[1]], "and it draws once that one loads");
  } finally {
    [globalThis.Image, globalThis.requestAnimationFrame, globalThis.location, globalThis.devicePixelRatio] = saved;
  }
});

test("an image whose download failed is not requested again by a redraw an animated value causes", () => {
  const { player } = fakePlayer();
  const made = [];
  class StubImage {
    constructor() {
      made.push(this);
    }
    removeAttribute() {}
    onload() {}
    onerror() {}
  }
  const view = {
    _id: 7,
    _frame: [0, 0, 10, 10],
    _slots: [],
    _canvas: { width: 0, height: 0, getContext: () => new Proxy({}, { get: () => () => {} }) },
  };
  player.images = new Map();
  player.view = (id) => (id === view._id ? view : null);
  const frames = [];
  const saved = [globalThis.Image, globalThis.requestAnimationFrame, globalThis.location, globalThis.devicePixelRatio];
  globalThis.Image = StubImage;
  globalThis.requestAnimationFrame = (callback) => frames.push(callback);
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 1;
  try {
    const ops = [["drawImage", "https://app.example/a.png", null, 0, 0, 10, 10]];
    player.op_cv(["cv", view._id, ops]);
    frames.shift()(16);
    made[0].onerror();
    player.op_a(["a", view._id, "canvas:0", "0.5"]);
    frames.shift()(16);
    assert.equal(made.length, 1, "an animated redraw does not ask again");
    player.op_cv(["cv", view._id, ops]);
    frames.shift()(16);
    assert.equal(made.length, 2, "a new drawing asks again");
  } finally {
    [globalThis.Image, globalThis.requestAnimationFrame, globalThis.location, globalThis.devicePixelRatio] = saved;
  }
});

test("an image that loaded is not requested again by a new drawing", () => {
  const { player } = fakePlayer();
  const made = [];
  class StubImage {
    constructor() {
      made.push(this);
      this.naturalWidth = 10;
      this.naturalHeight = 10;
    }
    removeAttribute() {}
    onload() {}
    onerror() {}
  }
  const drawn = [];
  const cx = new Proxy({}, { get: (_, name) => (name === "drawImage" ? (...args) => drawn.push(args[0]) : () => {}) });
  const view = {
    _id: 7,
    _frame: [0, 0, 10, 10],
    _slots: [],
    _canvas: { width: 0, height: 0, getContext: () => cx },
  };
  player.images = new Map();
  player.view = (id) => (id === view._id ? view : null);
  const frames = [];
  const saved = [globalThis.Image, globalThis.requestAnimationFrame, globalThis.location, globalThis.devicePixelRatio];
  globalThis.Image = StubImage;
  globalThis.requestAnimationFrame = (callback) => frames.push(callback);
  globalThis.location = { href: "https://app.example/", origin: "https://app.example" };
  globalThis.devicePixelRatio = 1;
  try {
    const ops = [["drawImage", "https://app.example/a.png", null, 0, 0, 10, 10]];
    player.op_cv(["cv", view._id, ops]);
    frames.shift()(16);
    made[0].onload();
    frames.shift()(16);
    assert.deepEqual(drawn, [made[0]], "the drawing draws it");
    player.op_cv(["cv", view._id, ops]);
    frames.shift()(16);
    assert.equal(made.length, 1, "a loaded image is not asked for again");
    assert.deepEqual(drawn, [made[0], made[0]], "and the new drawing draws it");
  } finally {
    [globalThis.Image, globalThis.requestAnimationFrame, globalThis.location, globalThis.devicePixelRatio] = saved;
  }
});

test("a frame the browser refuses shows the view's children, and the frame goes on with the others", () => {
  const refuse = () => {
    throw new Error("SecurityError: the canvas has been tainted by cross-origin data");
  };
  const gl = new Proxy(
    { isContextLost: () => false, canvas: { width: 0, height: 0 }, texImage2D: refuse },
    { get: (gl, name) => (name in gl ? gl[name] : () => {}) },
  );
  const { player, el } = shaderPlayer({ gl, program: (layer) => ({ samplers: layer.key === 1 ? [["content", 0]] : [] }) });
  withCanvases(() => player.op_sh(["sh", 2, shaderLayer(1)]));
  assert.ok(el.classList.contains("nsh-fx"));
  el.isConnected = true;
  el._shader.pictures[0] = {};
  const other = {
    isConnected: true,
    _frame: [0, 0, 10, 10],
    _shaderVisible: true,
    _shader: { layer: shaderLayer(0, 2), words: new Uint32Array(0), kept: 0, since: null, progress: 0, dirty: true, stale: 0, pictures: [], textures: [] },
    _shaderCanvas: { width: 0, height: 0, getContext: () => ({ clearRect() {}, drawImage() {} }) },
  };
  player.shaderViews.add(other);
  const drawn = [];
  const render = player.renderShader;
  player.renderShader = (view, t) => {
    const ok = render.call(player, view, t);
    drawn.push([view === el ? "effect" : "other", ok]);
    return ok;
  };
  const saved = [console.warn, globalThis.devicePixelRatio];
  console.warn = () => {};
  globalThis.devicePixelRatio = 1;
  try {
    player.shaderFrame(0);
    assert.deepEqual(drawn, [["effect", false], ["other", true]]);
    assert.ok(!el.classList.contains("nsh-fx"), "children shown");
    assert.equal(el._shaderCanvas.width, 0, "without a frame over them");
    drawn.length = 0;
    el._shader.dirty = other._shader.dirty = true;
    player.shaderFrame(0);
    assert.deepEqual(drawn, [["other", true]], "not tried again for this layer");
  } finally {
    [console.warn, globalThis.devicePixelRatio] = saved;
  }
});

test("a page's shader whose first frame the browser refuses leaves the change to its own motion", () => {
  const gl = new Proxy(
    { isContextLost: () => false, canvas: { width: 0, height: 0 }, texImage2D: () => { throw new Error("SecurityError"); } },
    { get: (gl, name) => (name in gl ? gl[name] : () => {}) },
  );
  const { player } = shaderPlayer({ gl, program: () => ({ samplers: [["from", 2], ["to", 3]] }) });
  player.pictureCanvas = (view, input) => {
    view._shader.pictures[input] = {};
    return { canvas: {}, cx: {} };
  };
  const stack = { getBoundingClientRect: () => ({ width: 390, height: 844 }), append(o) { o.removed = false; } };
  const saved = [globalThis.document, console.warn, globalThis.devicePixelRatio];
  globalThis.document = { createElement: () => ({ style: {}, append() {}, remove() { this.removed = true; } }) };
  console.warn = () => {};
  globalThis.devicePixelRatio = 1;
  let ended = false;
  try {
    assert.equal(player.shaderNav(stack, {}, { layer: shaderLayer(2), ms: 350 }, false, () => (ended = true)), false);
  } finally {
    [globalThis.document, console.warn, globalThis.devicePixelRatio] = saved;
  }
  assert.equal(stack._navOverlay ?? null, null);
  assert.equal(player.shaderViews.size, 0);
  assert.equal(ended, false, "the caller's own motion calls it");
});

/**
 * A player on an engine with one native animation of 300 ms, started by
 * the first frame after `requestFrame` (as a batch that starts one asks
 * for frames); `ticks` are the times of the frames it got. The page's
 * animation frames run only when the test says (`frame()`); its clock is
 * `clock.now`.
 */
function animating(t) {
  const { player } = fakePlayer();
  const clock = { now: 0 };
  t.mock.method(performance, "now", () => clock.now);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let frames = [];
  const saved = [globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame];
  globalThis.requestAnimationFrame = (f) => frames.push(f);
  globalThis.cancelAnimationFrame = () => {};
  t.after(() => ([globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame] = saved));
  const ticks = [];
  let start = null;
  let ended = false;
  // The graph's: the animation's end, or `now` until a frame starts it.
  player.wasm.nsh_deadline = (now) => (ended ? -1 : (start ?? now) + (start == null ? 0 : 300));
  player.wasm.nsh_frame = (now) => {
    ticks.push(now);
    start ??= now;
    if (now - start >= 300) ended = true;
    else player.requestFrame();
    return -1;
  };
  // The page's animation frame, which began at `at` (now by default).
  const frame = (at = clock.now) => {
    const due = frames;
    frames = [];
    for (const f of due) f(at);
  };
  // Time passes by `ms`: the timers due run, and what the calls into the
  // engine left for after them (`deadlineSoon`).
  const pass = async (ms) => {
    await null;
    clock.now += ms;
    t.mock.timers.tick(ms);
    await null;
  };
  return { player, ticks, frame, pass, clock, ended: () => ended };
}

test("a native animation ends on time while no animation frames come", async (t) => {
  const { player, ticks, pass, ended } = animating(t);
  player.requestFrame();
  // A frame starts it, and one at its end ends it.
  await pass(50);
  assert.deepEqual(ticks, [50]);
  await pass(300);
  assert.deepEqual(ticks, [50], "not before its end and a little more");
  await pass(50);
  assert.deepEqual(ticks, [50, 400]);
  assert.ok(ended());
  await pass(1000);
  assert.deepEqual(ticks, [50, 400], "nothing more once it ended");
});

test("while animation frames come the page runs no frames of its own", async (t) => {
  const { player, ticks, frame, pass, ended } = animating(t);
  player.requestFrame();
  let frames = 0;
  for (let i = 0; i < 30 && !ended(); i++) {
    await pass(16);
    frame();
    frames++;
  }
  assert.ok(ended());
  assert.equal(ticks.length, frames, "every frame the browser's");
  await pass(1000);
  assert.equal(ticks.length, frames);
});

test("a frame a task held steps the animations when its callbacks run", (t) => {
  const { player, ticks, frame, clock } = animating(t);
  player.requestFrame();
  // The frame began at 0; a press handled before its callbacks took
  // 170 ms (it opened a sheet, whose entrance asks for this frame).
  clock.now = 170;
  frame(0);
  assert.deepEqual(ticks, [170], "the entrance starts when it was asked for, not 170 ms in");
  // The next frames are on time: their own times keep the display's pace.
  clock.now = 189;
  frame(186.7);
  clock.now = 205;
  frame(203.3);
  assert.deepEqual(ticks, [170, 186.7, 203.3]);
});

test("an animation frame never steps earlier than the one before", (t) => {
  const { player, ticks, frame, clock } = animating(t);
  player.requestFrame();
  clock.now = 170;
  frame(0);
  // On time by its own measure, but begun before the held one ran.
  clock.now = 172;
  frame(160);
  assert.deepEqual(ticks, [170, 170]);
});

test("a dialog comes in and reports it shown without animation frames", () => {
  presenting(({ player, dialog, timers, names }) => {
    player.present(dialog);
    timers();
    assert.equal(dialog.style.transform, "", "in its place");
    timers();
    assert.deepEqual(names(), ["onShow"]);
  });
});

test("a page slides by default on phones and tablets, and on desktop when it asks to", () => {
  const { player } = fakePlayer();
  let reduce = false;
  player.reduceMotion = () => reduce;
  const motion = (animation) => player.screenMotion({ _screen: { animation } });
  const slide = { duration: 300, fade: false };
  const fade = { duration: 200, fade: true };
  for (const idiom of ["phone", "pad"]) {
    player.idiom = idiom;
    assert.deepEqual(motion("default"), slide, idiom);
    assert.deepEqual(player.screenMotion(undefined), slide, idiom);
  }
  player.idiom = "desktop";
  assert.equal(motion("default"), null);
  assert.equal(player.screenMotion(undefined), null);
  assert.deepEqual(motion("slide"), slide);
  assert.deepEqual(motion("fade"), fade);
  assert.equal(motion("none"), null);
  reduce = true;
  assert.equal(motion("default"), null);
  assert.deepEqual(motion("slide"), fade);
});

test("a page pushed without a motion covers the one below at once", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { player } = fakePlayer();
  Object.assign(player, { reduceMotion: () => false, placeHeader() {}, syncHistorySoon() {} });
  const saved = globalThis.document;
  globalThis.document = { activeElement: null, body: {} };
  try {
    for (const [idiom, hiddenAtOnce] of [["desktop", true], ["phone", false]]) {
      player.idiom = idiom;
      const stack = { _kind: "stack", children: [] };
      const screens = [1, 2, 3].map((id) => {
        const classes = new Set();
        return {
          _id: id,
          _kind: "screen",
          _screen: { animation: "default" },
          parentNode: stack,
          style: {},
          classList: {
            add: (c) => classes.add(c),
            toggle: (c, on) => (on ? classes.add(c) : classes.delete(c)),
            contains: (c) => classes.has(c),
          },
          animate: () => ({}),
        };
      });
      stack.children = screens;
      const hidden = () => screens.map((s) => s.classList.contains("nsh-hidden"));
      player.stackChanged(stack, screens[2]);
      assert.deepEqual(hidden(), [true, false, false], idiom);
      player.moveScreens(screens[1], screens[2], true);
      assert.deepEqual(hidden(), [true, hiddenAtOnce, false], idiom);
      t.mock.timers.tick(400);
      assert.deepEqual(hidden(), [true, true, false], idiom);
    }
  } finally {
    globalThis.document = saved;
  }
});

test("a page's slide ends on time without animation frames, and once", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { player } = fakePlayer();
  const animations = [];
  const screen = (id) => ({
    _id: id,
    _screen: { animation: "default" },
    style: {},
    animate() {
      const a = {};
      animations.push(a);
      return a;
    },
  });
  const stack = {};
  const [below, top] = [screen(2), screen(4)];
  below.parentNode = top.parentNode = stack;
  let done = 0;
  player.moveScreens(top, below, false, () => done++);
  t.mock.timers.tick(300);
  assert.equal(done, 0, "not before its end");
  t.mock.timers.tick(100);
  assert.equal(done, 1);
  animations[0].onfinish();
  assert.equal(done, 1, "its animation's end, later, is the same end");
});

test("a page's shader ends on time without animation frames", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { player } = shaderPlayer();
  Object.assign(player, { renderShader: () => true, shaderDraws: () => true, freeTextures() {} });
  const stack = { getBoundingClientRect: () => ({ width: 390, height: 844 }), append() {} };
  const saved = globalThis.document;
  globalThis.document = { createElement: () => ({ style: {}, append() {}, remove() {} }) };
  let ended = 0;
  try {
    assert.equal(player.shaderNav(stack, {}, { layer: shaderLayer(2), ms: 350 }, false, () => ended++), true);
  } finally {
    globalThis.document = saved;
  }
  t.mock.timers.tick(350);
  assert.equal(ended, 0, "not before its end");
  t.mock.timers.tick(100);
  assert.equal(ended, 1);
  assert.equal(stack._navOverlay, null);
  t.mock.timers.tick(1000);
  assert.equal(ended, 1);
});

test("a mouse makes a desktop at any width, a touch screen a tablet or a phone (#1004)", () => {
  const saved = { matchMedia: globalThis.matchMedia, screen: globalThis.screen };
  const measure = (mouse, width, height) => {
    globalThis.matchMedia = () => ({ matches: mouse });
    globalThis.screen = { width, height };
    return Player.prototype.measureIdiom.call({});
  };
  try {
    // A narrow browser window on a desktop still drags to select with the mouse.
    assert.equal(measure(true, 390, 844), "desktop");
    assert.equal(measure(true, 1280, 800), "desktop");
    assert.equal(measure(false, 390, 844), "phone");
    assert.equal(measure(false, 820, 1180), "pad");
  } finally {
    globalThis.matchMedia = saved.matchMedia;
    globalThis.screen = saved.screen;
  }
});

test("UrlScheme.setUrl gives its address to the entry of the page pushed with it, after a traversal lands", () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location, document: globalThis.document };
  globalThis.location = { href: "https://a.test/debugger/", origin: "https://a.test" };
  globalThis.document = { baseURI: "https://a.test/debugger/" };
  const warn = console.warn;
  console.warn = (m) => calls.push(["warn", m]);
  globalThis.history = {
    state: null,
    pushState(state, _title, url) { calls.push(["push", state.nsh, url ?? null]); this.state = state; },
    replaceState(state, _title, url) { calls.push(["replace", state?.nsh, url]); },
    go(n) { calls.push(["go", n]); },
  };
  try {
    let depth = 0;
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyDepth: 0, historyIndex: 0, historyDepths: [0], historyUrls: ["https://a.test/debugger/"], ignoredPops: 0, historySession: "s", pageUrl: null,
      backDepth: () => depth, syncHistorySoon() {}, showError: (m) => calls.push(["error", m]),
    });
    // A page pushed and its address set in one turn: the entry first.
    depth = 1;
    player.setPageUrl("/debugger/logs/3");
    player.syncHistory();
    assert.deepEqual(calls.splice(0), [["push", 1, null], ["replace", 1, "https://a.test/debugger/logs/3"]]);
    // A page popped: the address waits for the traversal's popstate.
    depth = 0;
    player.setPageUrl("/debugger");
    player.syncHistory();
    assert.deepEqual(calls.splice(0), [["go", -1]]);
    player.syncHistorySoon = () => player.syncHistory();
    player.popState({ state: { nsh: 0, nshSession: "s" } });
    assert.deepEqual(calls.splice(0), [["replace", 1, "https://a.test/debugger"]]);
    assert.equal(player.firstUrl, "https://a.test/debugger");
    // Another origin's address (from Rust; TS's `setUrl` throws first) is
    // dropped with a warning.
    player.setPageUrl("https://b.test/x");
    assert.equal(player.pageUrl, null);
    assert.equal(calls.splice(0)[0][0], "warn");
    // Without a history (an iframe) nothing is written.
    const framed = Object.create(Player.prototype);
    Object.assign(framed, { history: false, syncHistorySoon() { calls.push(["sync"]); } });
    framed.setPageUrl("/x");
    assert.deepEqual(calls, []);
  } finally {
    Object.assign(globalThis, saved);
    console.warn = warn;
  }
});

/** A player in a browser with the Navigation API as browsers have it:
 * pushes and replaces are same-document navigations too, the current
 * entry's index moves with a push, and the `navigate` of a traversal the
 * player asks for comes as it starts, before it lands (`land`). `before`:
 * the page's own state-less entries before the app's first (the host
 * page's). `leave()` starts a navigation to another document, `press()`
 * is the user's, `traverse(i)` the user's back or forward to entry `i`.
 * `entries: false`: the API's entries are unavailable (an opaque origin),
 * with no current entry and no `navigate` events. */
function leavingPlayer(t, { before = 0, entries = true } = {}) {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location, document: globalThis.document, window: globalThis.window, navigation: globalThis.navigation };
  t.after(() => Object.assign(globalThis, saved));
  globalThis.location = { href: "https://a.test/app/", origin: "https://a.test" };
  globalThis.document = { baseURI: "https://a.test/app/" };
  globalThis.window = new EventTarget();
  const states = Array(before + 1).fill(null);
  let at = before;
  const navigation = (globalThis.navigation = new EventTarget());
  Object.defineProperty(navigation, "currentEntry", { get: () => (entries ? { index: at } : null) });
  const navigate = (destination, more = {}) => {
    const e = Object.assign(new Event("navigate", { cancelable: true }), { destination, navigationType: "push", downloadRequest: null }, more);
    if (entries) navigation.dispatchEvent(e);
    return e;
  };
  const started = [];
  globalThis.history = {
    get state() {
      return states[at];
    },
    pushState(state) {
      navigate({ sameDocument: true });
      calls.push(["push", state.nsh]);
      states.length = ++at;
      states.push(state);
    },
    replaceState(state) {
      navigate({ sameDocument: true }, { navigationType: "replace" });
      states[at] = state;
    },
    go(n) {
      calls.push(["go", n]);
      started.push(n);
    },
  };
  const app = { depth: 0 };
  const player = Object.create(Player.prototype);
  Object.assign(player, {
    history: true, pageUrl: null, backDepth: () => app.depth, syncHistorySoon() {}, tellAddress() {},
    back: () => app.depth > 0 && (app.depth--, true),
    showError: (m) => calls.push(["error", m]),
  });
  player.installHistory();
  // The browser lands on entry `index`: its popstate reaches the player.
  const land = (index) => {
    for (const n of started.splice(0)) navigate({ sameDocument: true, index: at + n }, { navigationType: "traverse" });
    at = index;
    player.popState({ state: states[index] });
  };
  const traverse = (index) => {
    navigate({ sameDocument: true, index }, { navigationType: "traverse" });
    land(index);
  };
  const leave = () => navigate({ sameDocument: false, url: "https://b.test/" });
  const press = () => window.dispatchEvent(new Event("pointerdown"));
  return { player, calls, app, navigation, navigate, land, traverse, leave, press };
}

test("a page leaving for another document takes no step through the history until it stays", (t) => {
  const { player, calls, app, navigation, navigate, land, traverse, leave, press } = leavingPlayer(t);
  // The app sends the page elsewhere and, in the same turn, closes the
  // dialog over it: the step back over the dialog's entry waits, since it
  // would cancel the navigation.
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1]]);
  leave();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  assert.equal(player.ignoredPops, 1);
  // A page leaving stays so; shown again from the back / forward cache,
  // the step is taken, and its popstate is the one ignored.
  window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted: true }));
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  assert.equal(player.ignoredPops, 0);
  // An address written while the page leaves (a replace, a same-document
  // navigation) keeps the later step waiting.
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  leave();
  history.replaceState(history.state, "");
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  // A navigation that ends without leaving (a 204, a download) tells
  // nothing: the step goes when the user next acts on the page.
  press();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  // The key that closes the dialog (Escape) comes before the step it
  // causes and before a navigation started for it, so it ends no wait of
  // that navigation; nor does a key repeat.
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  window.dispatchEvent(new Event("keydown"));
  leave();
  app.depth = 0;
  player.syncHistory();
  window.dispatchEvent(Object.assign(new Event("keydown"), { repeat: true }));
  assert.deepEqual(calls.splice(0), []);
  // A dialog opened while the step waits gets its entry once the step's
  // traversal lands, not after the entry the step leaves.
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  press();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  player.syncHistorySoon = () => player.syncHistory();
  land(0);
  assert.deepEqual(calls.splice(0), [["push", 1]]);
  player.syncHistorySoon = () => {};
  // A navigation the page cancels, or a download, leaves nothing; nor does
  // a later cancelled navigation hide an earlier one still going.
  leave().preventDefault();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  navigate({ sameDocument: false, url: "https://a.test/report.csv" }, { downloadRequest: "report.csv" });
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  // A link to a scheme another app takes (`tel:`, `mailto:`) leaves the
  // page where it is.
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  navigate({ sameDocument: false, url: "tel:+15550100" });
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  leave();
  leave().preventDefault();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  // The user's back while the step waits cancels the navigation and
  // lands where the step would have gone: its popstate is the step's.
  traverse(0);
  assert.equal(player.ignoredPops, 0);
  press();
  assert.deepEqual(calls.splice(0), []);
  // Two levels closed while the page leaves, and the user's back goes one
  // entry: the rest of the step goes after it lands.
  app.depth = 2;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1], ["push", 2]]);
  leave();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  traverse(1);
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  assert.equal(player.ignoredPops, 0);
  assert.equal(player.historyIndex, 0);
  // A dialog opened afterwards takes the entry after the first, and back
  // closes it.
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1]]);
  assert.equal(navigation.currentEntry.index, 1);
  // A step of the player's asked for before the page started leaving
  // lands meanwhile: the navigation goes on, and a later step waits.
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  leave();
  land(0);
  app.depth = 1;
  player.syncHistory();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1]]);
  press();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  // A dialog closes, the page starts leaving before that step landed,
  // and a second one closes: the press that takes the waiting step goes
  // from where the first lands, not from the entry the page is on.
  app.depth = 2;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1], ["push", 2]]);
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  leave();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  press();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(1);
  land(0);
  assert.equal(player.ignoredPops, 0);
  // A new run going back to the first entry waits the same way.
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  leave();
  player.resetHistory();
  assert.deepEqual(calls.splice(0), []);
  window.dispatchEvent(new Event("keydown"));
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  assert.equal(player.ignoredPops, 0);
  // The user goes forward while a step waits: the navigation is
  // cancelled, the step's popstate comes no more, and the entry is the
  // user's own.
  app.depth = 2;
  player.syncHistory();
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1], ["push", 2], ["go", -1]]);
  land(1);
  leave();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  traverse(2);
  press();
  assert.deepEqual(calls.splice(0), []);
  assert.equal(player.ignoredPops, 0);
  assert.equal(player.historyIndex, 2);
});

test("the user's next press ends a navigation that stayed, with no step waiting, so a later step goes at once", (t) => {
  const { player, calls, app, leave, press } = leavingPlayer(t);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  // A link to a file served as an attachment: a navigation that stays,
  // with no event when it ends.
  leave();
  press();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
});

test("a step waiting while the page leaves goes from where the player's own step on its way lands", (t) => {
  const { player, calls, app, land, leave, press } = leavingPlayer(t);
  app.depth = 2;
  player.syncHistory();
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1], ["push", 2], ["go", -1]]);
  leave();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  // The first step lands while the page leaves; the navigation then ends
  // without leaving, and the user presses.
  land(1);
  press();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  assert.equal(player.ignoredPops, 0);
});

test("steps asked for while the page leaves go as one", (t) => {
  const { player, calls, app, land, leave, press } = leavingPlayer(t);
  app.depth = 2;
  player.syncHistory();
  calls.splice(0);
  leave();
  app.depth = 1;
  player.syncHistory();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  assert.equal(player.ignoredPops, 1);
  press();
  assert.deepEqual(calls.splice(0), [["go", -2]]);
  land(0);
  assert.equal(player.ignoredPops, 0);
});

test("with the Navigation API's entries unavailable the player's steps go at once and none is kept", (t) => {
  const { player, calls, app, land } = leavingPlayer(t, { entries: false });
  for (let i = 0; i < 3; i++) {
    app.depth = 1;
    player.syncHistory();
    app.depth = 0;
    player.syncHistory();
    land(0);
  }
  assert.equal(calls.filter(([kind]) => kind === "go").length, 3);
  assert.equal(player.ownSteps.length, 0);
});

test("a step waiting while the page leaves goes from the browser's entry after a back onto the host page's own", (t) => {
  const { player, calls, app, land, traverse, leave, press } = leavingPlayer(t, { before: 1 });
  app.depth = 1;
  player.syncHistory();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1], ["go", -1]]);
  land(1);
  // Back past the app's first entry, onto the host page's: the app's
  // entries now start at the browser's first.
  traverse(0);
  assert.equal(player.historyIndex, 0);
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1]]);
  leave();
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  press();
  assert.deepEqual(calls.splice(0), [["go", -1]]);
  land(0);
  assert.equal(player.ignoredPops, 0);
});

test("the main window's title titles the page once the turn's entries exist, under a head's title", async () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location, document: globalThis.document };
  globalThis.location = { href: "https://a.test/inbox", origin: "https://a.test" };
  globalThis.document = { title: "Site", baseURI: "https://a.test/" };
  // A browser gives an entry the document's title while it is current.
  globalThis.history = {
    state: null,
    pushState(state) { calls.push(["push", document.title]); this.state = state; },
    replaceState() { calls.push(["replace", document.title]); },
    go(n) { calls.push(["go", n, document.title]); },
  };
  const turn = () => new Promise(resolve => setTimeout(resolve, 0));
  try {
    let depth = 0;
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyDepth: 0, historyIndex: 0, historyDepths: [0], historyUrls: ["https://a.test/inbox"], ignoredPops: 0, historySession: "s", pageUrl: null,
      views: new Map(), backDepth: () => depth, tellAddress() {}, showError: (m) => calls.push(["error", m]),
    });
    // A page pushed and the title set in one turn, the title's command
    // first: the entry left keeps the title it had, the new one gets it.
    depth = 1;
    player.op_cmd(["cmd", 1, "setTitle", "Message"]);
    player.syncHistorySoon();
    await turn();
    assert.deepEqual(calls.splice(0), [["push", "Site"]]);
    assert.equal(document.title, "Message");
    // A page popped: the title waits for the traversal to land.
    depth = 0;
    player.op_cmd(["cmd", 1, "setTitle", "Inbox"]);
    player.syncHistorySoon();
    await turn();
    assert.deepEqual(calls.splice(0), [["go", -1, "Message"]]);
    assert.equal(document.title, "Message");
    player.popState({ state: { nsh: 0, nshSession: "s" } });
    await turn();
    assert.equal(document.title, "Inbox");
    // A head's title wins while one is set; the window's comes back after.
    player.setHeadTitle("Q3 earnings");
    await turn();
    assert.equal(document.title, "Q3 earnings");
    player.op_cmd(["cmd", 1, "setTitle", "Archive"]);
    await turn();
    assert.equal(document.title, "Q3 earnings");
    player.setHeadTitle(null);
    await turn();
    assert.equal(document.title, "Archive");
    // An empty title gives the page its own back.
    player.op_cmd(["cmd", 1, "setTitle", ""]);
    await turn();
    assert.equal(document.title, "Site");
    // Where the app is not the page (an iframe, a page around it), the
    // page's title is the page's.
    const framed = Object.create(Player.prototype);
    Object.assign(framed, { history: false, views: new Map() });
    framed.op_cmd(["cmd", 1, "setTitle", "Framed"]);
    await turn();
    assert.equal(document.title, "Site");
    assert.deepEqual(calls, []);
  } finally {
    Object.assign(globalThis, saved);
  }
});

test("the browser's back that showed its own motion marks the page before it goes", () => {
  const saved = { history: globalThis.history, location: globalThis.location };
  globalThis.location = { href: "https://a.test/inbox?message=a" };
  globalThis.history = { state: null, pushState() {}, replaceState() {}, go() {} };
  try {
    const order = [];
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyIndex: 1, historyDepths: [0, 1], historyUrls: ["https://a.test/inbox", "https://a.test/inbox?message=a"], ignoredPops: 0, historySession: "s", pageUrl: null,
      shownUrl: "https://a.test/inbox?message=a",
      backDepth: () => player.historyDepth, syncHistorySoon() {}, event() {},
      browserMoved: () => order.push("marked"),
      back: () => (order.push("back"), true),
    });
    // The back button: the player's own slide.
    player.historyDepth = 1;
    player.popState({ state: { nsh: 0, nshSession: "s", nshIndex: 0 } });
    assert.deepEqual(order.splice(0), ["back"]);
    // iOS Safari's edge swipe has slid the page itself.
    player.historyIndex = 1;
    player.historyDepth = 1;
    player.popState({ state: { nsh: 0, nshSession: "s", nshIndex: 0 }, hasUAVisualTransition: true });
    assert.deepEqual(order.splice(0), ["marked", "back"]);
  } finally {
    Object.assign(globalThis, saved);
  }
});

test("the browser's back gives the core the entry's address with no open, and a kept page keeps its own", () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location };
  globalThis.location = { href: "https://a.test/inbox" };
  globalThis.history = {
    state: null,
    pushState(state, _title, url) { calls.push(["push", state.nsh, url ?? null]); this.state = state; },
    replaceState(state, _title, url) { calls.push(["replace", state?.nsh, url]); },
    go(n) { calls.push(["go", n]); },
  };
  try {
    let depth = 1;
    let lets = true;
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyDepth: 1, historyIndex: 1, historyDepths: [0, 1], historyUrls: ["https://a.test/inbox", "https://a.test/inbox?message=a"], ignoredPops: 0, historySession: "s", pageUrl: null,
      shownUrl: "https://a.test/inbox?message=a",
      backDepth: () => depth, showError: (m) => calls.push(["error", m]),
      back: () => lets && (depth--, true),
      event: (id, name, payload) => calls.push(["event", name, payload]),
    });
    player.syncHistorySoon = () => player.syncHistory();
    // The app keeps its page: its entry again, at the address it showed.
    lets = false;
    player.popState({ state: { nsh: 0, nshSession: "s" } });
    assert.deepEqual(calls.splice(0), [["push", 1, null], ["replace", 1, "https://a.test/inbox?message=a"]]);
    // The app goes back: the entry's address, quietly, as the stack went
    // back already (a page opened at a deep link is not pushed again).
    lets = true;
    player.popState({ state: { nsh: 0, nshSession: "s" } });
    assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, quiet: true }]]);
    assert.equal(player.firstUrl, "https://a.test/inbox");
    // A forward to a page the stack no longer has: handed to the app as a
    // link (`open`); an app that shows nothing for it goes back where it was,
    // and once that lands the core has that entry's address again.
    location.href = "https://a.test/inbox?message=a";
    player.popState({ state: { nsh: 1, nshSession: "s" } });
    assert.deepEqual(calls.splice(0), [
      ["event", "onUrlScheme", { url: "https://a.test/inbox?message=a", page: true }],
      ["go", -1],
    ]);
    location.href = "https://a.test/inbox";
    player.popState({ state: { nsh: 0, nshSession: "s" } });
    assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, quiet: true }]]);
  } finally {
    Object.assign(globalThis, saved);
  }
});

test("a run starts at its first entry's address, which the core has before the app's code runs", () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location, window: globalThis.window };
  globalThis.location = { href: "https://a.test/inbox?message=a" };
  globalThis.window = { addEventListener() {} };
  globalThis.history = {
    state: null,
    replaceState(state) { this.state = state; },
    go(n) { calls.push(["go", n]); },
  };
  try {
    const player = Object.create(Player.prototype);
    Object.assign(player, { history: true, pageUrl: null });
    player.installHistory();
    assert.equal(player.firstUrl, "https://a.test/inbox?message=a");
    // A new run goes back to the first entry; its address is known at once,
    // with the traversal still on its way.
    player.historyDepth = player.historyIndex = 2;
    player.resetHistory();
    assert.deepEqual(calls.splice(0), [["go", -2]]);
    assert.equal(player.firstUrl, "https://a.test/inbox?message=a");
    // `begin` hands it to the runtime before it starts the app.
    assert.match(source, /withStrings\(\[this\.firstUrl\], \(p, l\) => this\.wasm\.nsh_set_page_url\?\.\(p, l\)\);\n    try \{\n      this\.call\(\(\) => start\(environment\)\);/);
  } finally {
    Object.assign(globalThis, saved);
  }
});

test("a view laid out at no size draws nothing of its own, its border overlay included", () => {
  const { player } = fakePlayer();
  const classes = new Set();
  const el = {
    _kind: "view",
    _animation: {},
    classList: { toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)) },
  };
  Object.assign(player, { view: () => el, placeFrame() {}, readingChanged() {} });
  // `display: none`: the core lays the view out at no size.
  player.op_f(["f", 2, 0, 0, 0, 0]);
  assert.ok(classes.has("nsh-empty"));
  player.op_f(["f", 2, 8, 8, 40, 32]);
  assert.ok(!classes.has("nsh-empty"));
  // One side of no size is no size too.
  player.op_f(["f", 2, 8, 8, 40, 0]);
  assert.ok(classes.has("nsh-empty"));
  // What the class takes away: the border overlay, the outline and the shadow.
  assert.match(source, /\.nsh-empty > \.nsh-border \{ display: none; \}/);
  assert.match(source, /\.nsh-v\.nsh-empty \{ outline: none; box-shadow: none; \}/);
});

test("an address the app sets while the browser's back pops its page wins over the entry's", () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location, document: globalThis.document };
  // Opened at a deep link: the first entry has its address.
  globalThis.location = { href: "https://a.test/inbox?message=42", origin: "https://a.test" };
  globalThis.document = { baseURI: "https://a.test/inbox?message=42" };
  globalThis.history = {
    state: null,
    pushState(state, _title, url) { calls.push(["push", state.nsh, url ?? null]); this.state = state; },
    replaceState(state, _title, url) { calls.push(["replace", state?.nsh, url]); },
    go(n) { calls.push(["go", n]); },
  };
  try {
    let depth = 1;
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyDepth: 1, historyIndex: 1, historyDepths: [0, 1], historyUrls: ["https://a.test/inbox?message=42", "https://a.test/inbox?message=42"], ignoredPops: 0, historySession: "s", pageUrl: null,
      backDepth: () => depth, showError: (m) => calls.push(["error", m]),
      event: (id, name, payload) => calls.push(["event", name, payload]),
    });
    player.syncHistorySoon = () => player.syncHistory();
    // A pop with no motion: the app's `onChange` sets the address at once.
    player.back = () => { depth--; player.setPageUrl("."); return true; };
    player.popState({ state: { nsh: 0, nshSession: "s" } });
    assert.deepEqual(calls.splice(0), [["replace", undefined, "https://a.test/"]]);
  } finally {
    Object.assign(globalThis, saved);
  }
});

test("an earlier load's entry is handed to the app as a link and becomes its first", () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location };
  globalThis.location = { href: "https://a.test/inbox?message=3" };
  globalThis.history = {
    state: null,
    replaceState(state) { calls.push(["replace", state.nsh, state.nshSession]); this.state = state; },
    back() { calls.push(["back"]); },
  };
  try {
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyDepth: 0, ignoredPops: 0, historySession: "now", pageUrl: null,
      event: (id, name, payload) => calls.push(["event", name, payload]),
    });
    player.popState({ state: { nsh: 2, nshSession: "earlier" } });
    // In a session of its own: this load's entries after it are earlier
    // ones too, so a forward to them is a link as well.
    assert.notEqual(player.historySession, "now");
    assert.deepEqual(calls.splice(0), [
      ["replace", 0, player.historySession],
      ["event", "onUrlScheme", { url: "https://a.test/inbox?message=3", page: true }],
    ]);
    assert.equal(player.firstUrl, "https://a.test/inbox?message=3");
    location.href = "https://a.test/inbox";
    player.popState({ state: { nsh: 0, nshSession: "now" } });
    assert.deepEqual(calls.splice(0), [
      ["replace", 0, player.historySession],
      ["event", "onUrlScheme", { url: "https://a.test/inbox", page: true }],
    ]);
    // An entry from before the app's own: the app stays at its start.
    player.popState({ state: null });
    assert.deepEqual(calls, []);
  } finally {
    Object.assign(globalThis, saved);
  }
});

/**
 * A tab's history the page's loads share: `load()` starts a player on the
 * current entry, as a reload or a page come back to from another document
 * does (the entries stay, each with the state a load wrote). `app.depth`
 * is the depth of the pages the app shows; an address the app sets goes on
 * the entry `syncHistory` leaves current.
 */
function reloadingTab(t) {
  const saved = { history: globalThis.history, location: globalThis.location, document: globalThis.document, window: globalThis.window, navigation: globalThis.navigation };
  t.after(() => Object.assign(globalThis, saved));
  const tab = { entries: [{ state: null, url: "https://a.test/" }], at: 0, steps: [] };
  globalThis.location = { get href() { return tab.entries[tab.at].url; }, origin: "https://a.test" };
  globalThis.document = { baseURI: "https://a.test/" };
  globalThis.navigation = undefined;
  const url = (u) => (u == null ? tab.entries[tab.at].url : new URL(u, "https://a.test/").href);
  globalThis.history = {
    get state() { return tab.entries[tab.at].state; },
    get length() { return tab.entries.length; },
    pushState(state, _, u) {
      const entry = { state: structuredClone(state), url: url(u) };
      tab.entries.length = ++tab.at;
      tab.entries.push(entry);
    },
    replaceState(state, _, u) { tab.entries[tab.at] = { state: structuredClone(state), url: url(u) }; },
    go(n) { tab.steps.push(n); },
  };
  const app = { depth: 0, told: [] };
  let player;
  const load = () => {
    globalThis.window = new EventTarget();
    app.depth = 0;
    player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, pageUrl: null, backDepth: () => app.depth, syncHistorySoon() {},
      tellAddress(how) { this.shownUrl = location.href; app.told.push(how); },
      back: () => app.depth > 0 && (app.depth--, true),
      // The answer to a back that popped pages is another test's matter.
      awaitPopAnswer() {},
      showError(m) { throw Error(m); },
    });
    player.installHistory();
    return player;
  };
  // The app shows `depth` pages, at the address `u`.
  const show = (depth, u) => {
    app.depth = depth;
    player.pageUrl = u == null ? null : url(u);
    player.syncHistory();
  };
  // The user's back or forward to entry `index`.
  const traverse = (index) => {
    tab.at = index;
    player.popState({ state: history.state });
  };
  // A step of the player's own lands.
  const land = () => {
    tab.at += tab.steps.shift();
    player.popState({ state: history.state });
  };
  const urls = () => tab.entries.map((e) => e.url.slice("https://a.test".length));
  return { tab, app, load, show, traverse, land, urls };
}

test("a reload on a pushed page keeps the entries after it", (t) => {
  const { tab, app, load, show, traverse, land, urls } = reloadingTab(t);
  load();
  show(1, "/a");
  show(2, "/b");
  traverse(1);
  assert.equal(app.depth, 1);
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  // The reload starts the app again at `/a`, whose page it pushes over its
  // root: the entry it reloaded on is that page's, and `/b` stays ahead.
  load();
  show(1, "/a");
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  assert.equal(tab.at, 1);
  assert.equal(history.state.nsh, 1);
  assert.equal(tab.entries[2].state.nshSession, history.state.nshSession);
  // Forward reaches `/b` again, as a link the app opens.
  app.told.length = 0;
  traverse(2);
  assert.deepEqual(app.told, [true]);
  show(2);
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  // The app's own backs go to the entries under it, the earlier load's.
  show(1);
  assert.deepEqual(tab.steps, [-1]);
  land();
  show(0);
  assert.deepEqual(tab.steps, [-1]);
  land();
  assert.equal(tab.at, 0);
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  // A page the user opens from there is a new navigation: it drops them.
  show(1, "/c");
  assert.deepEqual(urls(), ["/", "/c"]);
});

test("a page come back to through an earlier load's entries keeps the entries after them", (t) => {
  const { tab, app, load, show, traverse, urls } = reloadingTab(t);
  load();
  show(1, "/a");
  show(2, "/b");
  // The user goes back to the first entry, leaves the page and comes back
  // to it: a new load on that entry, whose app shows its root.
  traverse(1);
  traverse(0);
  load();
  show(0);
  // Forward is to an earlier load's entry, which the app opens, and the
  // page it pushes for it takes that entry.
  app.told.length = 0;
  traverse(1);
  assert.deepEqual(app.told, [true]);
  show(1);
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  traverse(2);
  assert.deepEqual(app.told, [true, true]);
  show(2);
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  assert.equal(tab.at, 2);
});

test("a reload whose app shows only its root keeps the entry as its first", (t) => {
  const { tab, app, load, show, traverse, urls } = reloadingTab(t);
  load();
  show(1, "/a");
  show(2, "/b");
  traverse(1);
  // A wide layout shows the page of `/a` beside its root: no page is pushed.
  const earlier = history.state.nshSession;
  load();
  show(0);
  assert.equal(history.state.nsh, 0);
  assert.notEqual(history.state.nshSession, earlier);
  // The entries after it are an earlier load's, which the app opens.
  app.told.length = 0;
  traverse(2);
  assert.deepEqual(app.told, [true]);
  assert.equal(history.state.nsh, 0);
  assert.deepEqual(urls(), ["/", "/a", "/b"]);
  // A press before the app pushes its pages is the user's navigation.
  traverse(1);
  load();
  window.dispatchEvent(new Event("pointerdown"));
  show(1, "/a");
  assert.deepEqual(urls(), ["/", "/a", "/a"]);
  assert.equal(tab.at, 2);
});

test("a forward the app shows goes on from the entry the browser is at", () => {
  const calls = [];
  const saved = { history: globalThis.history, location: globalThis.location };
  globalThis.location = { href: "https://a.test/inbox" };
  globalThis.history = {
    state: null,
    pushState(state) { calls.push(["push", state.nsh]); this.state = state; },
    replaceState(state, _title, url) { calls.push(["replace", state?.nsh, url]); },
    go(n) { calls.push(["go", n]); },
  };
  try {
    let depth = 0;
    const player = Object.create(Player.prototype);
    Object.assign(player, {
      history: true, historyDepth: 0, historyIndex: 0, historyDepths: [0], historyUrls: ["https://a.test/inbox"], ignoredPops: 0, historySession: "s", pageUrl: null,
      backDepth: () => depth, showError: (m) => calls.push(["error", m]),
      // The app takes the link: its stack shows the page again.
      event: (id, name, payload) => { calls.push(["event", name, payload]); if (!payload.quiet) depth = 1; },
    });
    player.syncHistorySoon = () => player.syncHistory();
    location.href = "https://a.test/inbox?message=a";
    player.popState({ state: { nsh: 1, nshSession: "s" } });
    // No traversal and no new entry: the browser is at the page's already.
    assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox?message=a", page: true }]]);
    assert.equal(player.historyDepth, 1);
  } finally {
    Object.assign(globalThis, saved);
  }
});

/** A player over a fake browser history whose entries `popState` gets as
 * the browser gives them: `go(n)` lands at once (the player's own pops are
 * ignored), `user(n)` is the browser's back (-1) or forward (1). `depth` is
 * the app's back depth; `calls` what reaches the history and the core. */
/** `before`: the page's own state-less entries before the app's first (a
 * `#fragment` followed while the app loaded, the host page's `pushState`).
 * `earlier`: entries of another document before those (a page the tab was
 * on before this one); a traversal onto one leaves the page (`left`).
 * `navigation`: whether the browser has the Navigation API. `drop(i)`
 * takes entry `i` out of the history, as a browser whose tab history is
 * full does. */
function historyPlayer(t, { href = "https://a.test/inbox", before = [], earlier = [], navigation = true } = {}) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const calls = [];
  const saved = {
    history: globalThis.history,
    location: globalThis.location,
    window: globalThis.window,
    document: globalThis.document,
    navigation: globalThis.navigation,
  };
  t.after(() => Object.assign(globalThis, saved));
  const entries = [
    ...earlier.map((url) => ({ state: null, url, other: true })),
    ...before.map((url) => ({ state: null, url })),
    { state: null, url: href },
  ];
  globalThis.document = { baseURI: href };
  let at = entries.length - 1;
  globalThis.navigation = navigation
    ? {
        get currentEntry() { return { index: at }; },
        entries: () => entries.map((e, index) => ({ index, url: e.url, sameDocument: !e.other })),
      }
    : undefined;
  globalThis.location = { href, origin: "https://a.test" };
  globalThis.window = { addEventListener() {} };
  const land = () => {
    location.href = entries[at].url;
    player.popState({ state: entries[at].state });
  };
  globalThis.history = {
    get state() { return entries[at].state; },
    pushState(state, _title, url) {
      entries.length = ++at;
      entries.push({ state, url: url ?? location.href });
      if (url != null) location.href = url;
      calls.push(["push", state.nsh, state.nshIndex, ...(url == null ? [] : [url])]);
    },
    replaceState(state, _title, url) {
      entries[at] = { state, url: url ?? location.href };
      if (url != null) location.href = url;
      calls.push(["replace", state?.nsh, state?.nshIndex, ...(url == null ? [] : [url])]);
    },
    go(n) {
      calls.push(["go", n]);
      at += n;
      if (entries[at].other) calls.push(["left", entries[at].url]);
      else land();
    },
  };
  const app = { depth: 0, lets: true };
  const player = Object.create(Player.prototype);
  Object.assign(player, {
    history: true, pageUrl: null,
    backDepth: () => app.depth, showError: (m) => calls.push(["error", m]),
    back: () => app.lets && app.depth > 0 && (app.depth--, true),
    event: (id, name, payload) => calls.push(["event", name, payload]),
  });
  player.syncHistorySoon = () => player.syncHistory();
  player.installHistory();
  calls.length = 0;
  const user = (n) => {
    at += n;
    land();
  };
  // An address the user types: a new entry with no state.
  const type = (url) => {
    entries.length = ++at;
    entries.push({ state: null, url });
    land();
  };
  const drop = (i) => {
    entries.splice(i, 1);
    if (i < at) at--;
  };
  return { player, calls, app, user, type, drop, entries: () => entries, at: () => at };
}

test("the app's own back stops at the page's first entry when the browser dropped some of the page's entries", (t) => {
  // A tab whose history is full drops the oldest entries a page pushed
  // with no user action to make room: the page has fewer entries than the
  // app's pages, and a back by their count would go past its first one.
  const { player, calls, app, drop, entries, at } = historyPlayer(t, {
    earlier: ["https://a.test/elsewhere", "https://a.test/elsewhere#2"],
  });
  app.depth = 3;
  player.syncHistory();
  drop(2);
  drop(2);
  calls.splice(0);
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.filter(([kind]) => kind === "go" || kind === "left"), [["go", -1]]);
  // The entry it lands on takes the place of the app's first.
  assert.equal(at(), 2);
  assert.deepEqual(entries()[at()].state, { nsh: 0, nshSession: player.historySession, nshIndex: 0, nshDepths: [] });
  assert.equal(player.historyIndex, 0);
  assert.equal(player.historyDepth, 0);
});

test("the app's own back stays put when the browser kept only the current entry of the page's", (t) => {
  const { player, calls, app, drop, entries, at } = historyPlayer(t, { earlier: ["https://a.test/elsewhere"] });
  app.depth = 2;
  player.syncHistory();
  drop(1);
  drop(1);
  calls.splice(0);
  app.depth = 0;
  player.syncHistory();
  t.mock.timers.tick(0);
  // No traversal (`history.go(0)` would reload the page).
  assert.deepEqual(calls.filter(([kind]) => kind === "go" || kind === "left"), []);
  assert.equal(at(), 1);
  assert.deepEqual(entries()[at()].state, { nsh: 0, nshSession: player.historySession, nshIndex: 0, nshDepths: [] });
  assert.equal(player.historyIndex, 0);
  assert.equal(player.ignoredPops, 0);
});

test("an address the user types is an entry of the app's, and back and forward between such entries move the app (change)", (t) => {
  const { player, calls, user, type } = historyPlayer(t);
  type("https://a.test/inbox#archive");
  assert.deepEqual(calls.splice(0), [
    ["replace", 0, 1],
    ["event", "onUrlScheme", { url: "https://a.test/inbox#archive", page: true, change: "address" }],
  ]);
  user(-1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, change: "back" }]]);
  assert.equal(player.firstUrl, "https://a.test/inbox");
  user(1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox#archive", page: true, change: "forward" }]]);
  // Its pages stayed: the app's back from a page pushed there goes back to it.
  assert.equal(player.historyDepth, 0);
});

test("a back to the page's own entry before the app's first is a back past the first entry, not a typed address", (t) => {
  const { player, calls, app, user } = historyPlayer(t, { before: ["https://a.test/inbox#intro"] });
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  // Back twice from the page: past the app's first entry, to the page's own.
  user(-2);
  // The app goes back to its start, and hears no change.
  assert.equal(app.depth, 0);
  assert.deepEqual(calls.splice(0), []);
  assert.equal(player.historyIndex, 0);
});

test("a forward from the page's own entry back to the app's first is no back", (t) => {
  const { calls, user } = historyPlayer(t, { before: ["https://a.test/inbox#intro"] });
  user(-1);
  assert.deepEqual(calls.splice(0), []);
  user(1);
  assert.ok(
    calls.every(([kind, , payload]) => kind !== "event" || payload?.change !== "back"),
    JSON.stringify(calls),
  );
});

test("without the Navigation API a state-less entry is an address the user typed", (t) => {
  const { calls, type } = historyPlayer(t, { navigation: false });
  type("https://a.test/inbox#archive");
  assert.deepEqual(calls.splice(0), [
    ["replace", 0, 1],
    ["event", "onUrlScheme", { url: "https://a.test/inbox#archive", page: true, change: "address" }],
  ]);
});

test("an address typed over a pushed page stays at its depth, and the app's own back goes over it", (t) => {
  const { player, calls, app, type, at } = historyPlayer(t);
  app.depth = 1;
  player.syncHistory();
  type("https://a.test/inbox#reply");
  calls.splice(0);
  // The app pops its page itself: back to the first entry, past the typed one.
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["go", -2], ["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, quiet: true }]]);
  assert.equal(at(), 0);
  assert.equal(player.historyIndex, 0);
});

test("an address the app sets on an entry the user typed is not its first entry's", (t) => {
  const { player, type } = historyPlayer(t);
  type("https://a.test/inbox#archive");
  player.setPageUrl("https://a.test/inbox#archive?sort=new");
  assert.equal(player.firstUrl, "https://a.test/inbox");
});

test("a back that pops a page whose address the app does not set moves the app's address once the page is dismissed", (t) => {
  const { player, calls, app, user, type } = historyPlayer(t);
  type("https://a.test/inbox?tab=b");
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  // Back twice at once (the back button's menu): the page pops, and the
  // address below it is another tab's.
  player.dismissing = 1;
  user(-2);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, quiet: true }]]);
  t.mock.timers.tick(0);
  assert.deepEqual(calls, [], "the page is still going");
  player.dismissing = 0;
  player.settlePop();
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, change: "back" }]]);
});

test("a back that pops a page the app gives an address to is the stack's alone, and an app that never answers is not waited for", (t) => {
  const { player, calls, app, user, type } = historyPlayer(t);
  type("https://a.test/inbox?tab=b");
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  player.dismissing = 1;
  user(-2);
  calls.splice(0);
  // `onChange` answers the dismissal with the address.
  player.dismissing = 0;
  player.setPageUrl("https://a.test/inbox?tab=b");
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["replace", 0, 0, "https://a.test/inbox?tab=b"]]);
  // A page whose dismissal never comes: its address is the app's after a while.
  type("https://a.test/inbox?tab=c");
  app.depth = 1;
  player.syncHistory();
  player.dismissing = 1;
  user(-2);
  calls.splice(0);
  t.mock.timers.tick(1499);
  assert.deepEqual(calls, []);
  t.mock.timers.tick(1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox?tab=b", page: true, change: "back" }]]);
});

test("a back a page refuses gives its entry back at once, with its address, and moves nothing", (t) => {
  const { player, calls, app, user, entries, at } = historyPlayer(t);
  app.depth = 1;
  player.setPageUrl("https://a.test/inbox?message=a");
  // A page of `popOnBack={false}`, with one it covers.
  let answer = () => {};
  const asked = [];
  const screen = { _id: 7, _screen: { preventBack: true }, _events: new Set(["onBackRequest"]) };
  player.event = (id, name, payload) => {
    if (name !== "onBackRequest") return calls.push(["event", name, payload]);
    asked.push(id);
    answer();
  };
  player.back = () => (player.goBack(screen), true);
  const top = () => [at(), entries()[at()].url, entries()[at()].state.nsh];
  calls.length = 0;
  // Whatever the app's turn schedules comes after the entry.
  const soon = player.syncHistorySoon;
  player.syncHistorySoon = () => {};
  user(-1);
  assert.deepEqual(asked.splice(0), [7]);
  assert.deepEqual(top(), [1, "https://a.test/inbox?message=a", 1]);
  t.mock.timers.tick(2000);
  assert.equal(calls.filter(([kind]) => kind === "event").length, 0, "the app's address did not move");
  player.syncHistorySoon = soon;
  // The user agrees later: the app's own pop goes back over it.
  app.depth = 0;
  player.syncHistory();
  assert.deepEqual(top(), [0, "https://a.test/inbox", 0]);
  t.mock.timers.tick(2000);
  assert.ok(calls.every(([, , payload]) => !payload?.change));

  // An address the app sets as it refuses is the entry's.
  app.depth = 1;
  player.setPageUrl("https://a.test/inbox?message=a");
  answer = () => player.setPageUrl("https://a.test/inbox?message=a&asked");
  user(-1);
  assert.deepEqual(top(), [1, "https://a.test/inbox?message=a&asked", 1]);
  // Back over two pages asks the top one once.
  app.depth = 2;
  player.syncHistory();
  asked.length = 0;
  answer = () => {};
  user(-2);
  assert.deepEqual(asked.splice(0), [7]);
  assert.equal(top()[2], 2);
  // An app that pops the page as it is asked went back.
  calls.length = 0;
  answer = () => app.depth--;
  user(-1);
  assert.equal(top()[2], 1);
  assert.ok(!calls.some(([kind]) => kind === "push"));
});

test("a page that opens a dialog as it refuses a back keeps its address under the dialog's entry", (t) => {
  const { player, calls, app, user, entries, at } = historyPlayer(t);
  app.depth = 1;
  player.setPageUrl("https://a.test/inbox?message=a");
  const screen = { _id: 7, _screen: { preventBack: true }, _events: new Set() };
  // "Discard your changes?", opened in `onBackPress`.
  player.back = () => (player.goBack(screen), (app.depth = 2), true);
  calls.length = 0;
  user(-1);
  assert.deepEqual(entries().map((e) => [e.url, e.state.nsh]), [
    ["https://a.test/inbox", 0],
    ["https://a.test/inbox?message=a", 1],
    ["https://a.test/inbox?message=a", 2],
  ]);
  // The user keeps editing: the dialog goes.
  app.depth = 1;
  player.syncHistory();
  assert.deepEqual([at(), location.href], [1, "https://a.test/inbox?message=a"]);
  t.mock.timers.tick(2000);
  assert.ok(calls.every(([, , payload]) => !payload?.change));
});

test("a back a dialog only hears gives its entry back with its address", (t) => {
  const { player, calls, app, user, entries, at } = historyPlayer(t);
  app.depth = 1;
  player.setPageUrl("https://a.test/inbox?dialog");
  const modal = { _id: 9, _modal: { closeOnEscape: false } };
  player.back = () => (player.requestClose(modal), true);
  calls.length = 0;
  user(-1);
  assert.equal(entries()[at()].url, "https://a.test/inbox?dialog");
  t.mock.timers.tick(2000);
  assert.deepEqual(calls.filter(([kind]) => kind === "event"), [["event", "onRequestClose", { reason: "cancel" }]]);
});

test("a forward to a page the stack no longer has is still a link (open), not a change", (t) => {
  const { player, calls, app, user } = historyPlayer(t);
  app.depth = 1;
  player.syncHistory();
  app.depth = 0;
  player.syncHistory();
  calls.splice(0);
  // Its entry is still the browser's forward one.
  app.depth = 0;
  user(1);
  assert.equal(calls[0][2].change, undefined);
  assert.deepEqual(calls[0], ["event", "onUrlScheme", { url: "https://a.test/inbox", page: true }]);
});

/** Runs `turn` as one engine turn of the app's: what it sets is synced
 * once, after it. */
function inOneTurn(player, turn) {
  const soon = player.syncHistorySoon;
  player.syncHistorySoon = () => {};
  try {
    turn();
  } finally {
    player.syncHistorySoon = soon;
  }
  player.syncHistory();
}

test("UrlScheme.setUrl with history push makes an entry of its own at the pages shown, which the browser's back goes back from", (t) => {
  const { player, calls, user } = historyPlayer(t);
  player.setPageUrl("?tab=live", true);
  assert.deepEqual(calls.splice(0), [["push", 0, 1, "https://a.test/inbox?tab=live"]]);
  assert.equal(player.historyDepth, 0);
  assert.equal(player.firstUrl, "https://a.test/inbox", "the first entry keeps its address");
  user(-1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, change: "back" }]]);
  user(1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox?tab=live", page: true, change: "forward" }]]);
});

test("in one turn, pushes make one entry with the last address, and a push wins over a replace", (t) => {
  const { player, calls } = historyPlayer(t);
  inOneTurn(player, () => {
    player.setPageUrl("?tab=live", true);
    player.setPageUrl("?tab=all", true);
    player.setPageUrl("?tab=mine");
  });
  assert.deepEqual(calls.splice(0), [["push", 0, 1, "https://a.test/inbox?tab=mine"]]);
  // A replace in a later turn is the pushed entry's.
  player.setPageUrl("?tab=mine&sort=new");
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?tab=mine&sort=new"]]);
});

/** The player's own `syncHistorySoon`: the turn's entries a task later. */
function realSoon(player) {
  player.syncHistorySoon = Player.prototype.syncHistorySoon;
}

test("an address set a frame before a turn that opens a page stays the entry's under that page", async (t) => {
  const { player, calls, app, entries, at } = historyPlayer(t);
  realSoon(player);
  // A turn gives the page shown another address and waits a frame...
  player.setPageUrl("/new");
  // ...which runs before the task that writes the entries: the next turn
  // opens a modal with an address of its own.
  await Promise.resolve();
  app.depth = 1;
  player.setPageUrl("/settings");
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [
    ["replace", 0, 0, "https://a.test/new"],
    ["push", 1, 1],
    ["replace", 1, 1, "https://a.test/settings"],
  ]);
  assert.deepEqual(entries().map((e) => e.url), ["https://a.test/new", "https://a.test/settings"]);
  assert.equal(at(), 1);
  assert.equal(player.firstUrl, "https://a.test/new");
});

test("a turn that opens a page and sets no address leaves the earlier turn's on the entry under it", async (t) => {
  const { player, calls, app, entries } = historyPlayer(t);
  realSoon(player);
  player.setPageUrl("/new");
  await Promise.resolve();
  app.depth = 1;
  player.syncHistorySoon();
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["replace", 0, 0, "https://a.test/new"], ["push", 1, 1]]);
  assert.deepEqual(entries().map((e) => e.url), ["https://a.test/new", "https://a.test/new"]);
});

test("an earlier turn's push stays an entry of its own under the page a later turn opens", async (t) => {
  const { player, calls, app, entries } = historyPlayer(t);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  realSoon(player);
  player.setPageUrl("?item=1", true);
  await Promise.resolve();
  app.depth = 2;
  player.setPageUrl("?item=1&detail=2");
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [
    ["push", 1, 2, "https://a.test/inbox?item=1"],
    ["push", 2, 3],
    ["replace", 2, 3, "https://a.test/inbox?item=1&detail=2"],
  ]);
  assert.deepEqual(entries().map((e) => e.url), [
    "https://a.test/inbox",
    "https://a.test/inbox",
    "https://a.test/inbox?item=1",
    "https://a.test/inbox?item=1&detail=2",
  ]);
});

test("turns that open no page before their entries are written are one: the last address wins, and a push over a replace", async (t) => {
  const { player, calls, app } = historyPlayer(t);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  realSoon(player);
  player.setPageUrl("?tab=live", true);
  await Promise.resolve();
  player.setPageUrl("?tab=mine");
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["push", 1, 2, "https://a.test/inbox?tab=mine"]]);
});

test("a push with no page open writes its entry in the task it came in, before the browser draws", (t) => {
  const { player, calls, user } = historyPlayer(t);
  realSoon(player);
  player.setPageUrl("?item=1", true);
  // No task passes: the entry exists before the next frame.
  assert.deepEqual(calls.splice(0), [["push", 0, 1, "https://a.test/inbox?item=1"]]);
  // More of the turn in the same task: the last address is that entry's, with no entry of its own.
  player.setPageUrl("?item=2", true);
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?item=2"]]);
  // A later task's push makes an entry of its own, at once again.
  player.setPageUrl("?item=3", true);
  assert.deepEqual(calls.splice(0), [["push", 0, 2, "https://a.test/inbox?item=3"]]);
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), []);
  // Back twice and forward twice go through every entry.
  user(-1);
  user(-1);
  user(1);
  user(1);
  assert.deepEqual(calls.splice(0).map((c) => [c[2].url, c[2].change]), [
    ["https://a.test/inbox?item=2", "back"],
    ["https://a.test/inbox", "back"],
    ["https://a.test/inbox?item=2", "forward"],
    ["https://a.test/inbox?item=3", "forward"],
  ]);
});

test("a push from a sheet waits for the turn, so a dismissal a task later takes the sheet's entry over and loses none", (t) => {
  const { player, calls, app, at, entries, user } = historyPlayer(t);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  realSoon(player);
  // The sheet's item pushes a page's address; the sheet goes a task later.
  player.setPageUrl("?item=1", true);
  assert.deepEqual(calls.splice(0), []);
  app.depth = 0;
  player.syncHistorySoon();
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?item=1"]]);
  assert.equal(at(), 1);
  assert.equal(entries().length, 2);
  user(-1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, change: "back" }]]);
});

test("a push waits while a traversal of the player's is waited for or a page is going", (t) => {
  const { player, calls } = historyPlayer(t);
  realSoon(player);
  player.dismissing = 1;
  player.setPageUrl("?item=1", true);
  assert.deepEqual(calls.splice(0), []);
  player.dismissing = 0;
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["push", 0, 1, "https://a.test/inbox?item=1"]]);
});

test("a push in the turn that pushes a page gives the page's entry its address, with no entry of its own", (t) => {
  const { player, calls, app } = historyPlayer(t);
  inOneTurn(player, () => {
    app.depth = 1;
    player.setPageUrl("?message=42", true);
  });
  assert.deepEqual(calls.splice(0), [["push", 1, 1], ["replace", 1, 1, "https://a.test/inbox?message=42"]]);
});

test("a push in the turn that pops a page takes the page's entry over: nothing goes back, no entry of its own", (t) => {
  const { player, calls, app, at, entries, user } = historyPlayer(t);
  app.depth = 1;
  player.syncHistory();
  calls.splice(0);
  inOneTurn(player, () => {
    app.depth = 0;
    player.setPageUrl("?tab=all", true);
  });
  // The entry under it is not left again, so a browser's picture of it is the one taken as the page came.
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?tab=all"]]);
  assert.equal(at(), 1);
  assert.equal(entries().length, 2);
  assert.equal(player.historyDepth, 0);
  assert.deepEqual(player.historyDepths, [0, 0]);
  // Back from it goes to the entry under, as from an entry of its own.
  user(-1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, change: "back" }]]);
  user(1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox?tab=all", page: true, change: "forward" }]]);
});

test("a push in the turn that pops a page with an address of its own takes its entry over, unless the address is the entry under it's", (t) => {
  const { player, calls, app, at, entries } = historyPlayer(t);
  inOneTurn(player, () => {
    app.depth = 1;
    player.setPageUrl("?sheet=1", true);
  });
  calls.splice(0);
  // Back to its opener's address: the back lands on the opener's entry and the push makes nothing.
  inOneTurn(player, () => {
    app.depth = 0;
    player.setPageUrl("/inbox", true);
  });
  assert.deepEqual(calls.splice(0), [["go", -1], ["replace", 0, 0, "https://a.test/inbox"]]);
  assert.equal(at(), 0);
  assert.deepEqual(entries().map((e) => e.url), ["https://a.test/inbox", "https://a.test/inbox?sheet=1"]);
  inOneTurn(player, () => {
    app.depth = 1;
    player.setPageUrl("?sheet=1", true);
  });
  calls.splice(0);
  inOneTurn(player, () => {
    app.depth = 0;
    player.setPageUrl("?tab=all", true);
  });
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?tab=all"]]);
  inOneTurn(player, () => {
    app.depth = 1;
    player.setPageUrl("?sheet=2", true);
  });
  calls.splice(0);
  // To the address of the entry under it, not its opener's first one: the same.
  inOneTurn(player, () => {
    app.depth = 0;
    player.setPageUrl("?tab=all", true);
  });
  assert.deepEqual(calls.splice(0), [["go", -1], ["replace", 0, 1, "https://a.test/inbox?tab=all"]]);
  assert.equal(at(), 1);
  assert.deepEqual(entries().map((e) => e.url), ["https://a.test/inbox", "https://a.test/inbox?tab=all", "https://a.test/inbox?sheet=2"]);
});

/** `historyPlayer` with a sheet shown (a modal that slides in and out
 * itself, `ModalConfig::closing`), its back depth and backs the real ones. */
function sheetPlayer(t) {
  const harness = historyPlayer(t);
  const { player, calls } = harness;
  const root = { _id: 1, _kind: "root", _events: new Set(), children: [] };
  const sheet = { _id: 2, _kind: "modal", parentNode: root, isConnected: true, contains: (el) => el === sheet };
  root.children.push(sheet);
  player.root = root;
  player.views = new Map([[1, root], [2, sheet]]);
  player.placeModal = () => {};
  delete player.backDepth;
  delete player.back;
  const closing = (on) => player.op_mc(["mc", 2, "none", false, on]);
  closing(false);
  player.syncHistory();
  assert.deepEqual(calls.splice(0), [["push", 1, 1]], "the sheet's entry");
  return { ...harness, root, sheet, closing };
}

test("a push in the turn a sheet starts to slide out takes its entry over, and its end takes nothing away", (t) => {
  const { player, calls, sheet, closing, at, entries, user } = sheetPlayer(t);
  inOneTurn(player, () => {
    closing(true);
    player.setPageUrl("?item=1", true);
  });
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?item=1"]]);
  // The slide ended: the dialog goes.
  sheet._leaving = true;
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  assert.equal(at(), 1);
  assert.deepEqual(entries().map((e) => e.url), ["https://a.test/inbox", "https://a.test/inbox?item=1"]);
  user(-1);
  assert.deepEqual(calls.splice(0), [["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, change: "back" }]]);
});

test("a sheet opened again on its way out has an entry again", (t) => {
  const { calls, closing, player } = sheetPlayer(t);
  closing(true);
  assert.deepEqual(calls.filter(([kind]) => kind !== "event"), [["go", -1]]);
  calls.splice(0);
  closing(false);
  assert.deepEqual(calls.splice(0), [["push", 1, 1]]);
  assert.equal(player.historyDepth, 1);
});

test("the browser's back passes over a sheet sliding out, Escape does not", (t) => {
  const { player, calls, root, sheet, closing, user } = sheetPlayer(t);
  // A stack with a page over its first, under the sheet.
  const stack = { _id: 3, _kind: "stack", parentNode: root, children: [], contains: () => false };
  stack.children.push({ _id: 4, _kind: "screen" }, { _id: 5, _kind: "screen" });
  // And one in the sheet, whose page goes with it.
  const inner = { _id: 6, _kind: "stack", parentNode: sheet, children: [], contains: () => false };
  inner.children.push({ _id: 7, _kind: "screen" }, { _id: 8, _kind: "screen" });
  player.views.set(3, stack).set(6, inner);
  player.stackShown = () => true;
  const popped = [];
  player.goBack = (screen) => {
    popped.push(screen._id);
    screen._popping = true;
  };
  assert.equal(player.backDepth(), 3);
  player.syncHistory();
  closing(true);
  assert.equal(player.backDepth(), 1, "the page under it alone");
  calls.splice(0);
  assert.equal(player.back(), true);
  assert.deepEqual(popped, [], "Escape is the sheet's until it is gone");
  assert.deepEqual(calls.splice(0), [["event", "onRequestClose", { reason: "cancel" }]]);
  user(-1);
  assert.deepEqual(popped, [5]);
});

test("a push in the turn that pops two pages, or one the user went back onto, waits for the back over their entries, then makes its own", (t) => {
  const { player, calls, app, at, user } = historyPlayer(t);
  app.depth = 2;
  player.syncHistory();
  calls.splice(0);
  inOneTurn(player, () => {
    app.depth = 0;
    player.setPageUrl("?tab=all", true);
  });
  assert.deepEqual(calls.splice(0), [["go", -2], ["push", 0, 1, "https://a.test/inbox?tab=all"]]);
  assert.equal(at(), 1);
  // A page whose entry has one after it (the user went back onto it): the push drops that one.
  player.setPageUrl("?tab=live", true);
  app.depth = 1;
  player.syncHistory();
  player.setPageUrl("?tab=mine", true);
  user(-1);
  calls.splice(0);
  inOneTurn(player, () => {
    app.depth = 0;
    player.setPageUrl("?tab=new", true);
  });
  assert.deepEqual(calls.splice(0)[0], ["go", -1]);
});

test("a push drops the browser's forward entries, and the address shown makes none", (t) => {
  const { player, calls, user, entries } = historyPlayer(t);
  player.setPageUrl("?tab=live", true);
  player.setPageUrl("?tab=all", true);
  user(-2);
  calls.splice(0);
  player.setPageUrl("?tab=mine", true);
  assert.deepEqual(calls.splice(0), [["push", 0, 1, "https://a.test/inbox?tab=mine"]]);
  assert.equal(entries().length, 2);
  assert.deepEqual(player.historyDepths, [0, 0]);
  // The address the entry has already: no entry.
  player.setPageUrl("?tab=mine", true);
  assert.deepEqual(calls.splice(0), [["replace", 0, 1, "https://a.test/inbox?tab=mine"]]);
});

/** `historyPlayer` whose back depth is the real one (`backDepth`): no
 * pages or dialogs, and a root that hears the back button while `listen`
 * says so (the root's `onBackPress`, through `op_e` as the core sends it).
 * `onBack` is what the app does with a back press. */
function backListenerPlayer(t, onBack) {
  const harness = historyPlayer(t);
  const { player } = harness;
  const root = { _id: 1, _kind: "root", _events: new Set(), children: [] };
  player.root = root;
  player.views = new Map([[1, root]]);
  Object.assign(player, {
    mouseTracked: new Set(),
    wheelTracked: new Set(),
    updateFocusable() {},
    updateTouchAction() {},
  });
  delete player.backDepth;
  player.back = () => {
    harness.calls.push(["back"]);
    onBack(harness);
    return true;
  };
  player.defaultBack = () => false;
  harness.listen = (on) => player.op_e([, 1, on ? ["onBackPress"] : []]);
  globalThis.history.back = () => harness.calls.push(["history.back"]);
  return harness;
}

test("while the app hears the back button it has an entry the browser's back reaches before leaving", (t) => {
  // The app takes the press and stops listening (a drawer that closes).
  const { player, calls, user, listen } = backListenerPlayer(t, ({ listen }) => listen(false));
  listen(true);
  assert.deepEqual(calls.splice(0), [["push", 1, 1]], "an entry of the app's, at the address shown");
  user(-1);
  assert.deepEqual(
    calls.splice(0),
    [["back"], ["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, quiet: true }]],
    "the browser's back reaches the app, and nothing more goes back",
  );
  assert.equal(player.historyDepth, 0);
  // Listening again holds an entry again; one the app gives up itself (Escape
  // closed the drawer) is gone back over.
  listen(true);
  assert.deepEqual(calls.splice(0), [["push", 1, 1]]);
  listen(false);
  assert.deepEqual(calls.splice(0), [
    ["go", -1],
    ["event", "onUrlScheme", { url: "https://a.test/inbox", page: true, quiet: true }],
  ]);
  assert.equal(player.historyDepth, 0);
});

test("an entry the player pushes carries none of the page's own keys of the entry under it", (t) => {
  // An app that keeps entries of its own (`history.pushState` from its Rust
  // or JS, with its keys) and steps back over them with `history.go`: the
  // player's entry above one is not a second copy of it, which the app's
  // step back would land on and read as its page again.
  const { calls, listen, entries, at } = backListenerPlayer(t, () => {});
  history.pushState({ app: "settings" }, "", "https://a.test/inbox?page=settings");
  calls.splice(0);
  listen(true);
  assert.deepEqual(calls.splice(0), [["push", 1, 1]]);
  assert.equal(entries()[at()].state.app, undefined, "the player's entry has its keys only");
  assert.equal(entries()[at() - 1].state.app, "settings", "the page's entry keeps its own");
  // An entry rewritten in place keeps the page's keys.
  history.go(-1);
  assert.equal(entries()[at()].state.app, "settings");
});

test("a back the app does not take lets the browser go on, and the entry waits until it listens again", (t) => {
  // No listener takes the press: the core goes back as without them, and
  // nothing goes back.
  const { player, calls, user, listen } = backListenerPlayer(t, () => player.op_cmd([, 1, "back"]));
  listen(true);
  calls.splice(0);
  user(-1);
  assert.deepEqual(calls.splice(0), [["back"]]);
  t.mock.timers.tick(0);
  assert.deepEqual(calls.splice(0), [["history.back"]], "the browser goes on from the entry under the app's");
  assert.equal(player.holdsBack(), false);
  assert.equal(player.historyDepth, 0);
  // Still listening: no entry again.
  player.syncHistory();
  assert.deepEqual(calls.splice(0), []);
  listen(false);
  listen(true);
  assert.deepEqual(calls.splice(0), [["push", 1, 1]], "listening again holds an entry");
});

test("a page that comes while the app hears the back button keeps its entry when the app stops listening later", (t) => {
  // A menu listening to `onCancel` opens a page from an item, and stops
  // listening a turn later, once it has faded out.
  const { player, calls, user, listen, entries, at } = backListenerPlayer(t, () => {});
  let pages = 0;
  player.backDepth = () => pages + (player.holdsBack() ? 1 : 0);
  listen(true);
  assert.deepEqual(calls.splice(0), [["push", 1, 1]]);
  pages = 1;
  player.setPageUrl("https://a.test/browse", true);
  assert.deepEqual(calls.splice(0), [
    ["replace", 1, 1, "https://a.test/browse"],
    ["push", 2, 2],
    ["replace", 2, 2, "https://a.test/browse"],
  ], "the page takes the app's entry, which moves above it");
  listen(false);
  assert.deepEqual(calls.splice(0), [
    ["go", -1],
    ["event", "onUrlScheme", { url: "https://a.test/browse", page: true, quiet: true }],
  ], "back over the app's entry only, onto the page's");
  assert.equal(player.historyDepth, 1);
  // The browser's back pops the page; its forward gives the app the page's
  // address again.
  player.back = () => (pages--, true);
  user(-1);
  assert.equal(pages, 0);
  assert.equal(entries()[at()].url, "https://a.test/inbox");
  calls.splice(0);
  user(1);
  assert.deepEqual(calls[0], ["event", "onUrlScheme", { url: "https://a.test/browse", page: true }]);
});

test("a new run drops a push waiting for its turn", (t) => {
  const { player, calls } = historyPlayer(t);
  player.syncHistorySoon = () => {};
  player.setPageUrl("?tab=live", true);
  player.resetHistory();
  player.syncHistory();
  assert.deepEqual(calls, []);
  assert.equal(player.pageUrlPush, false);
});

test("a key event without `key` falls back to its code instead of throwing", () => {
  assert.equal(keyCode({ code: "KeyA" }), 97);
  assert.equal(keyCode({ key: null, code: "Digit3" }), 51);
  assert.equal(keyCode({}), -1);
  assert.equal(keyCode({ key: "a", code: "KeyA" }), 97);
});

/** A browser `OffscreenCanvas` whose 2D context records its calls into
 * `log.calls`; `fail` makes `convertToBlob` reject with it (an `Error`, or
 * an error named `failName`); a canvas of more than `limit` pixels draws
 * nothing, as WebKit's past its limit, and one of more than `noContext`
 * pixels makes no context. */
function fakeOffscreen(t, { fail, failName, limit = Infinity, noContext = Infinity } = {}) {
  const log = { calls: [], sizes: [] };
  const saved = globalThis.OffscreenCanvas;
  t.after(() => {
    globalThis.OffscreenCanvas = saved;
  });
  globalThis.OffscreenCanvas = class {
    constructor(width, height) {
      log.sizes.push([width, height]);
      this.pixels = width * height;
    }
    getContext() {
      if (this.pixels > noContext) return null;
      const blank = this.pixels > limit;
      return new Proxy({}, {
        get: (_, name) => (...args) => {
          log.calls.push([name, ...args]);
          if (name === "getImageData") return { data: new Uint8ClampedArray(blank ? [0, 0, 0, 0] : [0, 0, 0, 255]) };
        },
        set: (_, name, value) => (log.calls.push([`=${String(name)}`, value]), true),
      });
    }
    async convertToBlob({ type }) {
      if (fail) throw Object.assign(new Error(fail), failName ? { name: failName } : {});
      return new Blob(["png"], { type });
    }
  };
  return log;
}

/** A player whose engine records `nsh_canvas_image`'s answers. */
function renderingPlayer() {
  const answers = [];
  const { player } = fakePlayer();
  player.images = new Map();
  // `status`: 1 the image's bytes, 0 failed and 2 too large, each with why.
  player.wasm.nsh_canvas_image = (request, status, ptr, len) => {
    const bytes = new Uint8Array(player.wasm.memory.buffer, ptr, len).slice();
    answers.push([request, status, status === 1 ? [...bytes] : new TextDecoder().decode(bytes)]);
    return -1;
  };
  return { player, answers };
}

test("an offscreen canvas replays its drawing at its scale and answers with the PNG's bytes", async (t) => {
  const log = fakeOffscreen(t);
  const { player, answers } = renderingPlayer();
  await player.renderCanvas(7, [["=fillStyle", "#f00"], ["fillRect", 1, 2, 3, ["$", 0]]], 8, 6, 2, "image/png");
  assert.deepEqual(log.sizes, [[8, 6]]);
  assert.deepEqual(log.calls, [
    // The far corner's pixel, drawn and read back: the canvas holds every pixel.
    ["fillRect", 7, 5, 1, 1],
    ["getImageData", 7, 5, 1, 1],
    ["clearRect", 7, 5, 1, 1],
    ["setTransform", 2, 0, 0, 2, 0, 0],
    ["save"],
    ["=fillStyle", "#f00"],
    // Animated values draw at 0.
    ["fillRect", 1, 2, 3, 0],
    ["restore"],
  ]);
  assert.deepEqual(answers, [[7, 1, [..."png"].map((c) => c.charCodeAt(0))]]);
});

test("an offscreen canvas that fails to encode answers with why", async (t) => {
  fakeOffscreen(t, { fail: "too big" });
  const { player, answers } = renderingPlayer();
  await player.renderCanvas(3, [], 1, 1, 1, "image/png");
  assert.deepEqual(answers, [[3, 0, "too big"]]);
});

test("an offscreen canvas over the browser's size limit answers too large and is not made again", async (t) => {
  const log = fakeOffscreen(t, { limit: 16777216 });
  const { player, answers } = renderingPlayer();
  await player.renderCanvas(4, [["fillRect", 0, 0, 1, 1]], 5000, 4000, 1, "image/png");
  assert.equal(answers.length, 1);
  const [request, status, message] = answers[0];
  assert.deepEqual([request, status], [4, 2]);
  assert.match(message, /5000 × 4000 pixel canvas \(20000000 pixels\).*size limit/);
  // Nothing was drawn past the probe.
  assert.ok(!log.calls.some(([name]) => name === "setTransform"));
  // A size at least as large in both sides fails without a canvas; a smaller one renders.
  await player.renderCanvas(5, [], 6000, 4000, 1, "image/png");
  await player.renderCanvas(6, [], 4000, 4000, 1, "image/png");
  assert.deepEqual(log.sizes, [[5000, 4000], [4000, 4000]]);
  assert.deepEqual(answers.slice(1).map(([r, s]) => [r, s]), [[5, 2], [6, 1]]);
});

test("drawImage without a size draws the source's pixels over the file name's density", () => {
  const { player } = fakePlayer();
  const drawn = [];
  const cx = new Proxy({}, { get: (_, name) => (name === "drawImage" ? (...a) => drawn.push(a.slice(1)) : () => {}) });
  const img = { naturalWidth: 60, naturalHeight: 30, width: 60, height: 30 };
  player.replayCanvas(cx, [
    ["drawImage", "asset:/dot.png", null, 1, 2, null, null],
    ["drawImage", "https://x.example/a/dot@3x.png?v=1", null, 1, 2, null, null],
    ["drawImage", "asset:/dot@3x.png", [6, 3, 30, 15], 1, 2, null, null],
    ["drawImage", "asset:/dot@3x.png", null, 1, 2, 7, 8],
  ], null, () => img);
  assert.deepEqual(drawn, [
    [0, 0, 60, 30, 1, 2, 60, 30],
    [0, 0, 60, 30, 1, 2, 20, 10],
    [6, 3, 30, 15, 1, 2, 10, 5],
    [0, 0, 60, 30, 1, 2, 7, 8],
  ]);
});

test("imageDensity ignores query and fragment on remote URLs only", () => {
  assert.equal(imageDensity("https://example.com/logo@2x.png?v=1.2"), 2);
  assert.equal(imageDensity("https://example.com/logo@2x.png?from=/a/b.png"), 2);
  assert.equal(imageDensity("https://example.com/logo.png?src=x@3x.png"), 1);
  assert.equal(imageDensity("http://example.com/logo@2x.png?v=1.2"), 2);
  assert.equal(imageDensity("https://example.com/logo@2x.png#v=1.2"), 2);
  assert.equal(imageDensity("https://example.com/logo@2x.png#from=/a/b.png"), 2);
  assert.equal(imageDensity("https://example.com/logo.png#src=x@3x.png"), 1);
  assert.equal(imageDensity("http://example.com/logo@2x.png#a?b=1.2"), 2);
  // Local paths and asset URIs may contain `?` or `#` in file names.
  assert.equal(imageDensity("/a/b#1@2x.png"), 2);
  assert.equal(imageDensity("asset:/a/b?1@2x.png"), 2);
});

test("imageDensity accepts only strict positive finite decimal suffixes", () => {
  for (const [suffix, want] of [["0.5", 0.5], ["1.5", 1.5], ["2", 2], ["2.5", 2.5], ["3", 3]]) {
    assert.equal(imageDensity(`asset:/logo@${suffix}x.png`), want);
  }
  for (const suffix of [
    "",
    ".",
    ".5",
    "2.",
    "0",
    "-2",
    "+2",
    "nan",
    "inf",
    "infinity",
    "1e40",
    "1e-45",
    "1e-308",
    "0x10",
    " 2 ",
    "1..2",
    "999999999999999999999999999999999999999999",
    "0.000000000000000000000000000001",
  ]) {
    assert.equal(imageDensity(`asset:/logo@${suffix}x.png`), 1, `@${suffix}x`);
  }
});

test("an SVG whose text failed to load gets its color when it is shown again", async (t) => {
  const { player } = fakePlayer();
  player.svgTexts = new Map();
  player.coloredSvgs = new Map();
  const src = "https://example.test/icon.svg";
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><rect fill="currentColor"/></svg>';
  const saved = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = async () => {
    calls += 1;
    if (calls === 1) throw new Error("offline");
    return { ok: true, text: async () => svg };
  };
  t.after(() => {
    globalThis.fetch = saved;
  });
  // A failed download is no text: the first answer is the address itself.
  assert.equal(await player.svgInColor(src, "red"), src);
  await new Promise((resolve) => setTimeout(resolve, 0));
  // It was not kept, so the next view of the icon loads it and colors it.
  assert.equal(calls, 1);
  assert.equal(
    await player.svgInColor(src, "red"),
    `data:image/svg+xml,${encodeURIComponent(svg.replace("currentColor", "red"))}`,
  );
  assert.equal(calls, 2);
});

// #4578: a new blob: URL paints a frame after the view showing it; a data: URL in that frame.
test("an in-memory SVG shows from a data: URL, a raster image or a large SVG from a blob: URL", () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><path d="M0 0h1"/></svg>';
  assert.equal(inlineUrl(svg, "image/svg+xml"), `data:image/svg+xml,${encodeURIComponent(svg)}`);
  assert.match(inlineUrl(new Uint8Array([137, 80, 78, 71]), "image/png"), /^blob:/);
  assert.match(inlineUrl(`<svg>${" ".repeat(20000)}</svg>`, "image/svg+xml"), /^blob:/);
});

test("a released SVG keeps its text while another source shows the same data: URL", () => {
  const { player } = fakePlayer();
  player.svgTexts = new Map();
  player.coloredSvgs = new Map();
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><rect fill="currentColor"/></svg>';
  const url = inlineUrl(svg, "image/svg+xml");
  player.inlineImages.set("data:image/svg+xml;nsh-key=a", url);
  player.inlineImages.set("data:image/svg+xml;nsh-key=b", url);
  player.svgTexts.set(url, svg);
  const red = player.svgInColor(url, "red");
  player.inlineImages.delete("data:image/svg+xml;nsh-key=a");
  player.forgetInlineUrl(url);
  assert.equal(player.svgTexts.get(url), svg);
  assert.equal(player.coloredSvgs.get(`${url}\nred`), red);
  player.inlineImages.delete("data:image/svg+xml;nsh-key=b");
  player.forgetInlineUrl(url);
  assert.equal(player.svgTexts.has(url), false);
  assert.equal(player.coloredSvgs.size, 0);
});

test("recoloring an already-loaded SVG keeps it visible while the new data URL decodes", () => {
  const { player } = fakePlayer();
  player.svgTexts = new Map();
  player.coloredSvgs = new Map();
  player.views = new Map();
  const makeEl = () => {
    const classes = new Set();
    return {
      style: {},
      classList: {
        add: (...names) => names.forEach((n) => classes.add(n)),
        remove: (...names) => names.forEach((n) => classes.delete(n)),
        toggle: (n, force) => {
          const on = force === undefined ? !classes.has(n) : Boolean(force);
          on ? classes.add(n) : classes.delete(n);
          return on;
        },
        contains: (n) => classes.has(n),
      },
      removeAttribute(k) { if (k === "src") this.src = ""; },
      src: "",
      complete: false,
      naturalWidth: 0,
      naturalHeight: 0,
    };
  };
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><path fill="currentColor" d="M0 0h1"/></svg>';
  const uri = inlineUrl(svg, "image/svg+xml");
  player.svgTexts.set(uri, svg);

  const el = makeEl();
  const img = makeEl();
  img.classList.add("nsh-hidden");
  el._img = img;
  el._loaded = false;
  el._events = new Set();
  player.views.set(1, el);
  player.setImageSource = (target, _uri, src) => {
    target.src = src;
    target.complete = false;
    target.naturalWidth = 0;
  };

  // First load stays hidden until decoded.
  player.op_img([, 1, uri, "contain", null, 0, 0, "", "rgb(29, 27, 32)"]);
  assert.equal(img.classList.contains("nsh-hidden"), true, "hidden on initial load");
  img.complete = true;
  img.naturalWidth = 24;
  img.naturalHeight = 24;
  player.imageLoaded(el, img);
  assert.equal(img.classList.contains("nsh-hidden"), false, "visible once loaded");

  // Recoloring the same SVG keeps it visible while the new colored URL decodes.
  player.op_img([, 1, uri, "contain", null, 0, 0, "", "rgb(230, 224, 233)"]);
  assert.equal(img.classList.contains("nsh-hidden"), false, "stays visible while recolored SVG decodes");
  assert.match(img.src, /rgb\(230%2C%20224%2C%20233\)|rgb%28230%2C%20224%2C%20233%29/);

  // Switching to a different SVG URI still hides until loaded.
  const other = inlineUrl('<svg xmlns="http://www.w3.org/2000/svg"><circle fill="currentColor" r="4"/></svg>', "image/svg+xml");
  player.svgTexts.set(other, '<svg xmlns="http://www.w3.org/2000/svg"><circle fill="currentColor" r="4"/></svg>');
  player.op_img([, 1, other, "contain", null, 0, 0, "", "rgb(230, 224, 233)"]);
  assert.equal(img.classList.contains("nsh-hidden"), true, "different SVG hides while loading");
});

test("an offscreen canvas without a context, or the encoder's range error, answers too large", async (t) => {
  fakeOffscreen(t, { noContext: 100 });
  const { player, answers } = renderingPlayer();
  await player.renderCanvas(1, [], 20, 20, 1, "image/png");
  assert.deepEqual(answers.map(([r, s]) => [r, s]), [[1, 2]]);
  fakeOffscreen(t, { fail: "out of memory", failName: "RangeError" });
  await player.renderCanvas(2, [], 2, 2, 1, "image/png");
  assert.deepEqual(answers.map(([r, s]) => [r, s]), [[1, 2], [2, 2]]);
});

test("an offscreen image whose server sends no CORS headers is skipped with a warning naming it", async (t) => {
  const log = fakeOffscreen(t);
  const { player, answers } = renderingPlayer();
  const saved = globalThis.Image;
  const warn = console.warn;
  const warnings = [];
  const loads = [];
  t.after(() => {
    globalThis.Image = saved;
    console.warn = warn;
  });
  console.warn = (...args) => warnings.push(args.join(" "));
  // The server answers, but only requests without CORS load.
  globalThis.Image = class {
    set src(src) {
      loads.push([src, this.crossOrigin ?? null]);
      queueMicrotask(() => (this.crossOrigin ? this.onerror() : this.onload()));
    }
  };
  player.asset = (uri) => uri;
  await player.renderCanvas(8, [["drawImage", "https://photos.example/a.jpg", 0, 0, 1, 1]], 2, 2, 1, "image/png");
  assert.deepEqual(loads, [["https://photos.example/a.jpg", "anonymous"], ["https://photos.example/a.jpg", null]]);
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /https:\/\/photos\.example\/a\.jpg is skipped.*sends no CORS headers/);
  // The render goes on without it.
  assert.ok(!log.calls.some(([name]) => name === "drawImage"));
  assert.deepEqual(answers.map(([r, s]) => [r, s]), [[8, 1]]);
});

test("an offscreen image that fails to load at all is skipped with a warning", async (t) => {
  fakeOffscreen(t);
  const { player, answers } = renderingPlayer();
  const saved = globalThis.Image;
  const warn = console.warn;
  const warnings = [];
  t.after(() => {
    globalThis.Image = saved;
    console.warn = warn;
  });
  console.warn = (...args) => warnings.push(args.join(" "));
  globalThis.Image = class {
    set src(_) {
      queueMicrotask(() => this.onerror());
    }
  };
  player.asset = (uri) => uri;
  await player.renderCanvas(9, [["drawImage", "https://photos.example/gone.jpg", 0, 0, 1, 1]], 2, 2, 1, "image/png");
  assert.deepEqual(warnings.length, 1);
  assert.match(warnings[0], /gone\.jpg could not be loaded and is skipped/);
  assert.deepEqual(answers.map(([r, s]) => [r, s]), [[9, 1]]);
});

test("an offscreen render for an app that was replaced meanwhile is dropped", async (t) => {
  fakeOffscreen(t);
  const { player, answers } = renderingPlayer();
  const done = player.renderCanvas(3, [], 1, 1, 1, "image/png");
  player.app = (player.app ?? 0) + 1;
  await done;
  assert.deepEqual(answers, []);
});

/** A browser clipboard that keeps what is written and image codecs that
 * record their work; `failWrite` makes `navigator.clipboard.write` reject. */
function fakeClipboard(t, { failWrite } = {}) {
  const log = { items: [], decoded: [], closed: 0, warnings: [] };
  const saved = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const { ClipboardItem, createImageBitmap, OffscreenCanvas } = globalThis;
  const warn = console.warn;
  t.after(() => {
    Object.defineProperty(globalThis, "navigator", saved);
    Object.assign(globalThis, { ClipboardItem, createImageBitmap, OffscreenCanvas });
    console.warn = warn;
  });
  console.warn = (m) => log.warnings.push(m);
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        write(items) {
          log.items.push(...items);
          return failWrite ? Promise.reject(new Error(failWrite)) : Promise.resolve();
        },
      },
    },
  });
  globalThis.ClipboardItem = class {
    constructor(data) {
      this.data = data;
    }
  };
  globalThis.createImageBitmap = async (blob) => {
    log.decoded.push(blob.type);
    return { width: 3, height: 2, close: () => log.closed++ };
  };
  globalThis.OffscreenCanvas = class {
    constructor(width, height) {
      Object.assign(this, { width, height });
    }
    getContext() {
      return { drawImage() {} };
    }
    async convertToBlob({ type }) {
      return new Blob([`${this.width}x${this.height}`], { type });
    }
  };
  return log;
}

test("a copy gives attachments' copy texts where the layout put them among the runs", (t) => {
  const saved = ["getComputedStyle", "document"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  // `runOffset`'s range: the boundary's offset in the run's text.
  globalThis.document = {
    createRange: () => ({ setStart() {}, setEnd(_, offset) { this.offset = offset; }, toString() { return "x".repeat(this.offset); } }),
  };
  const { player } = fakePlayer();
  // "Area is <formula> here,\n<formula> next" in two lines: run 0
  // "Area is " (0..8), a formula at 8 after it, run 1 " here," (9..15)
  // with the line's break, a formula at 16 first on the next line, before
  // run 2 " next" (17..22).
  const el = {
    _copyTexts: [[8, "$x^2$", 0, 0], [16, "$y$", 2, 1]],
    getBoundingClientRect: () => ({ top: 0, bottom: 40 }),
  };
  const runs = [[0, "Area is "], [9, " here,", "\n"], [17, " next"]].map(([start, text, after], i) => {
    const run = { _run: i, _start: start, _after: after, textContent: text, parentNode: el };
    run.contains = (node) => node === run;
    return run;
  });
  player.selectableText = () => true;
  player.areaOf = () => el;
  const root = { querySelectorAll: () => runs };
  // The page's runs, where `listMarkers` looks for list markers (none).
  player.root = root;
  const reaching = (first, last, end = null) => ({
    intersectsNode: (run) => runs.indexOf(run) >= first && runs.indexOf(run) <= last,
    startContainer: null,
    endContainer: end?.[0] ?? null,
    endOffset: end?.[1] ?? 0,
  });
  assert.equal(player.selectedText(root, reaching(0, 2)), "Area is $x^2$ here,\n$y$ next");
  // From the second run on: the first formula is before the selection.
  assert.equal(player.selectedText(root, reaching(1, 2)), " here,\n$y$ next");
  // Up to the end of the first run: the formula after it is not selected...
  assert.equal(player.selectedText(root, reaching(0, 0)), "Area is ");
  // ...up to the start of the next run, it is.
  assert.equal(player.selectedText(root, reaching(0, 1, [runs[1], 0])), "Area is $x^2$");
  // A text without copy texts copies its runs.
  el._copyTexts = null;
  assert.equal(player.selectedText(root, reaching(0, 2)), "Area is  here,\n next");
});

test("a copy keeps an attachment-only text's copy text alone and between paragraphs", (t) => {
  const saved = ["getComputedStyle", "document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  const { player } = fakePlayer();
  const makeText = (top, copyTexts = null) => ({
    _copyTexts: copyTexts,
    getBoundingClientRect: () => ({ top, bottom: top + 20 }),
    style: {},
    classList: { contains: () => false },
  });
  const p1 = makeText(0);
  const formula = makeText(30, [[0, "$$\nx^2 + 1\n$$", 0, 0]]);
  const p2 = makeText(60);
  const r1 = { _run: 0, _start: 0, textContent: "First.", parentNode: p1, contains: (n) => n === r1, style: {}, classList: { contains: (c) => c === "nsh-run" } };
  const rm = { _run: 0, _start: 0, _copyOnly: true, textContent: "", parentNode: formula, contains: (n) => n === rm, style: {}, classList: { contains: (c) => c === "nsh-run" } };
  const r2 = { _run: 0, _start: 0, textContent: "Second.", parentNode: p2, contains: (n) => n === r2, style: {}, classList: { contains: (c) => c === "nsh-run" } };
  const runs = [r1, rm, r2];
  const area = {
    contains: (n) => n === area || runs.includes(n) || [p1, formula, p2].includes(n),
    querySelectorAll: () => runs,
    childNodes: [p1, formula, p2],
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 300, height: 100 }),
    offsetWidth: 300,
    offsetHeight: 100,
  };
  p1.parentNode = area;
  formula.parentNode = area;
  p2.parentNode = area;
  player.root = area;
  player.selectableText = () => true;
  player.areaOf = () => area;
  const order = [p1, r1, formula, rm, p2, r2];
  const pos = (n, o) => (n === area ? (o === 0 ? -1 : Infinity) : order.indexOf(n) * 1000 + o);
  class Range {
    setStart(n, o) { [this.startContainer, this.startOffset] = [n, o]; }
    setEnd(n, o) { [this.endContainer, this.endOffset] = [n, o]; }
    intersectsNode(n) {
      const i = order.indexOf(n) * 1000;
      const len = n.textContent?.length ?? 0;
      return i <= pos(this.endContainer, this.endOffset) && i + len >= pos(this.startContainer, this.startOffset);
    }
    toString() { return "x".repeat(this.endOffset); }
  }
  globalThis.document = { createRange: () => new Range() };
  const rangeOf = (sc, so, ec, eo) => {
    const r = new Range();
    r.setStart(sc, so);
    r.setEnd(ec, eo);
    return r;
  };
  // Formula block selected alone.
  const alone = rangeOf(formula, 0, formula, 0);
  assert.equal(player.selectedText(area, alone), "$$\nx^2 + 1\n$$");
  // Formula block between two paragraphs (blank lines preserved).
  const across = rangeOf(r1, 0, r2, 7);
  assert.equal(player.selectedText(area, across), "First.\n\n$$\nx^2 + 1\n$$\n\nSecond.");
  // `selectionStart` for the second paragraph counts the formula block copy.
  const toSecond = rangeOf(r2, 0, r2, 7);
  globalThis.getSelection = () => ({ rangeCount: 1, getRangeAt: () => toSecond });
  assert.equal(player.selectionStart(area), "First.\n\n$$\nx^2 + 1\n$$\n\n".length);
});

test("copyOnlySpan maps multi-line attachment slots to real UTF-16 offsets", (t) => {
  const saved = ["getComputedStyle", "document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  const { player } = fakePlayer();
  const makeChild = (i) => ({ id: i, children: [], classList: { contains: () => false } });
  const c0 = makeChild(0), c1 = makeChild(1), c2 = makeChild(2);
  const el = {
    _copyTexts: [[0, "one", 0, 0, 0], [2, "two", 0, 0, 1], [4, "three", 0, 0, 2]],
    children: [c0, c1, c2],
    getBoundingClientRect: () => ({ top: 0, bottom: 60 }),
    querySelectorAll: () => [rm],
    contains: (n) => n === el || n === rm || slots.includes(n),
    style: {},
    classList: { contains: () => false },
  };
  const rm = { _run: 0, _start: 0, _copyOnly: true, textContent: "", parentNode: el, contains: (n) => n === rm, style: {}, classList: { contains: (c) => c === "nsh-run" } };
  c0.parentNode = el; c1.parentNode = el; c2.parentNode = el;
  el.children.push(rm);
  player.root = el;
  player.selectableText = () => el;
  player.areaOf = () => el;
  const slots = [c0, c1, c2];
  const makeRange = (start, end) => ({
    startContainer: slots[start], startOffset: 0,
    endContainer: slots[end], endOffset: 1,
    intersectsNode: (n) => n === el || (slots.indexOf(n) >= start && slots.indexOf(n) <= end),
    compareBoundaryPoints(how, other) {
      if (how === 0) return start - other.start;
      return end - other.end;
    },
  });
  globalThis.document = {
    createRange: () => ({
      start: 0, end: 0, collapsed: false,
      selectNode(n) { const i = slots.indexOf(n); this.start = i; this.end = i; this.collapsed = false; },
      setStart(n) { this.start = slots.indexOf(n); this.collapsed = this.start > this.end; },
      setEnd(n) { this.end = slots.indexOf(n); this.collapsed = this.start > this.end; },
    }),
  };
  assert.equal(player.selectedText(el, makeRange(0, 1)), "onetwo");
  assert.equal(player.selectedText(el, makeRange(1, 2)), "twothree");
  // The selection starts after the copies of the attachments before it.
  for (const [from, to, start] of [[0, 1, 0], [1, 1, 3], [1, 2, 3], [2, 2, 6]]) {
    const range = makeRange(from, to);
    globalThis.getSelection = () => ({ rangeCount: 1, getRangeAt: () => range });
    assert.equal(player.selectionStart(el), start);
  }
  // When slot 1 has no copyText, explicit 5-tuple slot indexes still map accurately.
  el._copyTexts = [[0, "one", 0, 0, 0], [4, "three", 0, 0, 2]];
  assert.equal(player.selectedText(el, makeRange(0, 1)), "one");
  assert.equal(player.selectedText(el, makeRange(1, 2)), "three");
});

test("mendTextSelection does not scan or measure all runs in a large area gap", (t) => {
  const saved = ["document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  let rectCalls = 0;
  let queryCalls = 0;
  const area = {
    children: [],
    classList: { contains: (c) => c === "nsh-area" },
    contains: (n) => n === area,
    querySelector: () => null,
    querySelectorAll: () => { queryCalls++; throw new Error("must not scan .nsh-area"); },
    getBoundingClientRect: () => { rectCalls++; return { left: 0, top: 0, right: 300, bottom: 30000 }; },
    closest: (sel) => (sel === ".nsh-area" ? area : null),
  };
  const { player } = fakePlayer();
  player.root = area;
  player.areaOf = () => area;
  player.areaGap = () => true;
  player.selectableText = () => null;
  player.textDrag = { from: [10, 500], to: [200, 520], synthetic: false };
  globalThis.document = { elementFromPoint: () => area };
  globalThis.getSelection = () => ({ rangeCount: 1, anchorNode: null, anchorOffset: 0, focusNode: null, focusOffset: 0 });
  assert.equal(player.mendTextSelection(), false);
  assert.equal(queryCalls, 0);
  assert.equal(rectCalls, 0);
});

test("mendTextSelection keeps native text anchor, ignores unmoved scrolls, and cleans up scroll listener", (t) => {
  const saved = ["document", "getSelection", "window"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  let added = 0;
  let removed = 0;
  let onScroll = null;
  globalThis.window = {
    addEventListener: (type, fn) => { if (type === "scroll") { added++; onScroll = fn; } },
    removeEventListener: (type) => { if (type === "scroll") { removed++; onScroll = null; } },
  };
  const p1Text = { nodeType: 3, data: "alpha beta gamma", isConnected: true };
  const p2Text = { nodeType: 3, data: "delta epsilon", isConnected: true };
  const p1 = {
    contains: (n) => n === p1 || n === p1Text,
    querySelector: () => null,
    querySelectorAll: () => [],
    classList: { contains: () => false },
  };
  const p2 = {
    contains: (n) => n === p2 || n === p2Text,
    querySelector: () => null,
    querySelectorAll: () => [],
    classList: { contains: () => false },
  };
  let atFrom = p1Text;
  let selState = { rangeCount: 1, anchorNode: p1Text, anchorOffset: 11, focusNode: p1Text, focusOffset: 16 };
  let setCalls = 0;
  selState.setBaseAndExtent = (a, ao, f, fo) => {
    setCalls++;
    selState.anchorNode = a; selState.anchorOffset = ao;
    selState.focusNode = f; selState.focusOffset = fo;
  };
  globalThis.getSelection = () => selState;
  globalThis.document = {
    elementFromPoint: (x, y) => (y < 50 ? atFrom : p2),
  };
  const { player } = fakePlayer();
  player.root = { contains: (n) => [p1, p2, p1Text, p2Text].includes(n) };
  player.editable = () => true;
  player.selectableText = (el) => (el === p1Text || el === p1 ? p1 : el === p2Text || el === p2 ? p2 : null);
  player.areaOf = () => null;
  player.areaGap = () => false;
  player.areaSelectionChanged = () => {};

  // 1. Native text press stores no anchor and ignores scroll before moving.
  player.textDragPointer({ pointerType: "mouse", type: "pointerdown", button: 0, clientX: 80, clientY: 10, target: p1Text });
  assert.equal(added, 1);
  assert.equal(player.textDrag.anchor, null);
  onScroll?.();
  assert.equal(setCalls, 0);
  assert.equal(selState.anchorOffset, 11);
  assert.equal(selState.focusOffset, 16);

  // Browser moves anchor to the end of the double-clicked word (16) while
  // dragging left; mendTextSelection keeps the browser's anchor.
  selState.anchorOffset = 16;
  selState.focusOffset = 0;
  player.textDragPointer({ pointerType: "mouse", type: "pointermove", button: 0, buttons: 1, clientX: 10, clientY: 10, target: p1Text });
  assert.equal(selState.anchorNode, p1Text);
  assert.equal(selState.anchorOffset, 16);
  assert.equal(selState.focusOffset, 0);

  player.textDragPointer({ pointerType: "mouse", type: "pointerup", button: 0, clientX: 10, clientY: 10, target: p1Text });
  assert.equal(removed, 1);
  assert.equal(player.textDrag, null);
});

test("a click beside a formula in its text's element selects nothing", (t) => {
  const saved = ["document", "getSelection", "window", "getComputedStyle"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  const view = { children: [], classList: { contains: () => false }, isConnected: true,
    getBoundingClientRect: () => ({ left: 0, right: 100, top: 0, bottom: 40 }) };
  const run = { _copyOnly: true, textContent: "", classList: { contains: (c) => c === "nsh-run" } };
  const formula = { nodeType: 1, children: [run, view], childNodes: [run, view], isConnected: true,
    querySelector: () => run, contains: (n) => [formula, run, view].includes(n) };
  view.parentNode = run.parentNode = formula;
  let set = 0;
  globalThis.window = { addEventListener: () => {}, removeEventListener: () => {} };
  globalThis.document = { elementFromPoint: () => formula };
  globalThis.getComputedStyle = () => ({ direction: "ltr" });
  globalThis.getSelection = () => ({ rangeCount: 1, anchorNode: formula, anchorOffset: 0, focusNode: formula, focusOffset: 0, setBaseAndExtent: () => { set++; } });
  const { player } = fakePlayer();
  player.root = formula;
  player.editable = () => true;
  player.selectableText = () => formula;
  player.areaSelectionChanged = () => {};
  const at = { pointerType: "mouse", button: 0, clientX: 200, clientY: 20, target: formula };
  player.textDragPointer({ ...at, type: "pointerdown", buttons: 1 });
  player.mendTextSelection();
  player.textDragPointer({ ...at, type: "pointerup", buttons: 0 });
  assert.equal(set, 0);
  // Dragged over it, the formula is selected.
  player.textDragPointer({ ...at, type: "pointerdown", buttons: 1 });
  player.textDragPointer({ ...at, type: "pointermove", buttons: 1, clientX: 20 });
  assert.equal(set, 1);
  player.clearTextDrag();
});

test("a selection's start counts the copy before it, with the break before its text", (t) => {
  const saved = ["getComputedStyle", "document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  const { player } = fakePlayer();
  // Two paragraphs, one 10pt under the other (a blank line apart, as a
  // gap of `BLOCK_BREAK` or more), then a row of two cells on one line:
  // the area copies as "First para.\n\nSecond para.\nName\tValue".
  const box = (top) => ({ getBoundingClientRect: () => ({ top, bottom: top + 20 }) });
  const texts = [["First para.", box(0)], ["Second para.", box(30)], ["Name", box(60)], ["Value", box(60)]];
  const runs = texts.map(([text, parentNode], i) => {
    const run = { _run: 0, textContent: text, parentNode };
    run.contains = (node) => node === run;
    return run;
  });
  const area = { contains: (node) => node === area || runs.includes(node), querySelectorAll: () => runs, childNodes: runs };
  // The page's runs, where `listMarkers` looks for list markers (none).
  player.root = area;
  // A DOM range over the runs (each its own text node): a boundary in the
  // area itself is before every run, or after them at its end.
  const at = (node, offset) => (node === area ? (offset === 0 ? -1 : Infinity) : runs.indexOf(node) * 1000 + offset);
  class Range {
    setStart(node, offset) {
      [this.startContainer, this.startOffset] = [node, offset];
    }
    setEnd(node, offset) {
      [this.endContainer, this.endOffset] = [node, offset];
    }
    get collapsed() {
      return at(this.startContainer, this.startOffset) === at(this.endContainer, this.endOffset);
    }
    intersectsNode(run) {
      const from = runs.indexOf(run) * 1000;
      return from <= at(this.endContainer, this.endOffset) && from + run.textContent.length >= at(this.startContainer, this.startOffset);
    }
    // `runOffset`'s: from the run's start to the boundary in it.
    toString() {
      return "x".repeat(this.endOffset);
    }
  }
  globalThis.document = { createRange: () => new Range() };
  let selected;
  globalThis.getSelection = () => ({ rangeCount: 1, getRangeAt: () => selected });
  player.selectableText = () => true;
  player.areaOf = () => area;
  const startAt = (run, offset) => {
    selected = new Range();
    selected.setStart(runs[run], offset);
    selected.setEnd(runs[3], 5);
    return player.selectionStart(area);
  };
  assert.equal(player.selectedText(area, (startAt(0, 0), selected)), "First para.\n\nSecond para.\nName\tValue");
  // The first paragraph's start, and a place inside it.
  assert.equal(startAt(0, 0), 0);
  assert.equal(startAt(0, 6), 6);
  // The second paragraph's start: after the first and the blank line.
  assert.equal(startAt(1, 0), 13);
  // The row's second cell: after the first cell and the tab.
  assert.equal(startAt(3, 0), 31);
});

test("a copy puts a blank line between blocks a gap apart, as SelectionModel::text does", (t) => {
  const saved = ["getComputedStyle", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  globalThis.getSelection = () => null;
  const { player } = fakePlayer();
  // Each text 20 high, with its top: two paragraphs 10 apart, a line 4
  // under the second, then a row of two cells 10 under it, and a last
  // paragraph 10 under the row.
  const box = (top) => ({ getBoundingClientRect: () => ({ top, bottom: top + 20 }) });
  const texts = [["First para.", box(0)], ["Second para.", box(30)], ["Its next line.", box(54)], ["Name", box(84)], ["Value", box(84)], ["Last para.", box(114)]];
  const runs = texts.map(([text, parentNode]) => ({ _run: 0, textContent: text, parentNode, contains: () => false }));
  const everything = { intersectsNode: () => true, startContainer: null, endContainer: null };
  const copy = (scale) => {
    const area = { querySelectorAll: () => runs, getBoundingClientRect: () => ({ height: 200 * scale }), offsetHeight: 200 };
    player.selectableText = () => true;
    player.areaOf = () => area;
    player.root = area;
    return player.selectedText(area, everything);
  };
  // A gap of 8 points or more between two single-text rows is a blank
  // line; a smaller one, and one above or below a row of cells, a newline.
  assert.equal(copy(1), "First para.\n\nSecond para.\nIts next line.\nName\tValue\nLast para.");
  // In a player scaled to twice its size, 10 pixels are 5 of its points.
  assert.equal(copy(2), "First para.\nSecond para.\nIts next line.\nName\tValue\nLast para.");
});

test("a selectable view's selection carries the box around it", (t) => {
  const saved = ["getComputedStyle", "document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  // Where the selected part of each run shows on the page.
  const shown = new Map();
  globalThis.document = {
    createRange: () => ({
      selectNodeContents(run) {
        this.run = run;
      },
      setStart() {},
      setEnd() {},
      getClientRects() {
        return shown.get(this.run) ?? [];
      },
    }),
  };
  const { player, sent } = fakePlayer();
  const runs = [{}, {}, {}];
  for (const run of runs) run.contains = () => false;
  // A view 320 by 60 drawn at twice its size (a scaled player), at 100, 200
  // on the page.
  const area = {
    _id: 4,
    _events: new Set(["onSelectionChange"]),
    isConnected: true,
    querySelectorAll: () => runs,
    getBoundingClientRect: () => ({ left: 100, top: 200, width: 640, height: 120 }),
    offsetWidth: 320,
    offsetHeight: 60,
  };
  // From the first run into the second; the third is not reached.
  const range = { intersectsNode: (run) => run !== runs[2], startContainer: null, endContainer: null };
  globalThis.getSelection = () => ({ rangeCount: 1, isCollapsed: false, anchorNode: { nodeType: 1 }, getRangeAt: () => range });
  // The first line's part, and the empty box at its end (its break only).
  shown.set(runs[0], [
    { left: 140, top: 200, right: 300, bottom: 240, width: 160, height: 40 },
    { left: 320, top: 200, right: 320, bottom: 240, width: 0, height: 40 },
  ]);
  shown.set(runs[1], [{ left: 100, top: 256, right: 180, bottom: 296, width: 80, height: 40 }]);
  shown.set(runs[2], [{ left: 100, top: 300, right: 700, bottom: 340, width: 600, height: 40 }]);
  Object.assign(player, {
    root: { contains: () => true },
    areaOf: () => area,
    selectableText: () => true,
    selectedText: () => "beta\nDel",
    selectionStart: () => 6,
  });
  const reports = () => sent.filter(([name]) => name === "onSelectionChange").map(([, p]) => p);
  player.areaSelectionChanged();
  // In the view's own points, from its top left corner.
  assert.deepEqual(reports(), [
    { text: "beta\nDel", start: 6, dragging: false, bounds: { origin: { x: 0, y: 0 }, size: { width: 100, height: 48 } } },
  ]);
  // The same selection where it was: nothing to report.
  player.areaSelectionChanged();
  assert.equal(reports().length, 1);
  // The same text selected elsewhere (the second line's part further on).
  shown.set(runs[1], [{ left: 100, top: 256, right: 400, bottom: 296, width: 300, height: 40 }]);
  player.areaSelectionChanged();
  assert.equal(reports().length, 2);
  assert.deepEqual(reports()[1].bounds, { origin: { x: 0, y: 0 }, size: { width: 150, height: 48 } });
  assert.equal(reports()[1].dragging, false);
  // Active drag via real pointerDown/areaSelects/editable/textAt/areaGap/areaOf:
  // selectable text and area gaps start a drag, while fields, noselect, press
  // targets' non-text padding, and non-primary pointers do not.
  const domNode = (classes, parent = null) => {
    const set = new Set(classes);
    const matches = (sel) =>
      sel.split(",").some((part) => {
        const token = part.trim();
        return token.startsWith(".") ? set.has(token.slice(1)) : set.has(token);
      });
    const node = {
      parentElement: parent,
      closest(sel) {
        for (let cur = this; cur; cur = cur.parentElement) {
          if (cur._matches(sel)) return cur;
        }
        return null;
      },
      contains(other) {
        for (let cur = other; cur; cur = cur.parentElement) {
          if (cur === this) return true;
        }
        return false;
      },
      // No scroll view in it: a press finds no cells to put in order.
      querySelectorAll: () => [],
      matches,
      _matches: matches,
    };
    return node;
  };
  const domArea = domNode(["nsh-area"]);
  const domAutoText = domNode(["nsh-autoselect"], domArea);
  const domSelectableText = domNode(["nsh-selectable"], domArea);
  const domTextChild = { parentElement: domAutoText };
  const domNoSelect = domNode(["nsh-noselect"], domArea);
  const domField = domNode(["nsh-field"], domArea);
  const domPress = domNode(["nsh-press"], domArea);
  const domOutside = domNode(["nsh-autoselect"]);
  const savedAreaOf = player.areaOf;
  delete player.areaOf;
  Object.assign(player, {
    dropFieldPress: () => {},
    viewOf: () => null,
    pointers: new Map(),
  });
  // Targets that must NOT start an area selection drag.
  for (const [id, target, extra] of [
    [5, domAutoText, { isPrimary: false }],
    [6, domField, {}],
    [7, domNoSelect, {}],
    [8, domPress, {}],
    [9, domOutside, {}],
  ]) {
    player.pointerDown({ pointerId: id, pointerType: "touch", button: 0, isPrimary: true, target, ...extra });
    assert.equal(player._selectionDrag ?? null, null, `pointer ${id} should not start selection drag`);
  }
  // Targets inside .nsh-area that MUST start an area selection drag.
  for (const [id, target] of [
    [10, domAutoText],
    [11, domSelectableText],
    [12, domTextChild],
    [13, domArea],
  ]) {
    player._selectionDrag = null;
    player.pointerDown({ pointerId: id, pointerType: "touch", button: 0, isPrimary: true, target });
    assert.deepEqual(player._selectionDrag, { id, area: domArea }, `pointer ${id} should start selection drag`);
  }
  // A second primary pointer of another device type (e.g. touch while mouse is
  // dragging) must not steal ownership or flip dragging to false when it lifts.
  player._selectionDrag = null;
  player.pointerDown({ pointerId: 20, pointerType: "mouse", button: 0, isPrimary: true, target: domAutoText });
  assert.deepEqual(player._selectionDrag, { id: 20, area: domArea });
  player.pointerDown({ pointerId: 21, pointerType: "touch", button: 0, isPrimary: true, target: domAutoText });
  assert.deepEqual(player._selectionDrag, { id: 20, area: domArea });
  // Bind active drag to `area` (used by areaSelectionChanged) and verify dragging lifecycle.
  player._selectionDrag = { id: 20, area };
  player.areaOf = savedAreaOf;
  player.areaSelectionChanged();
  assert.equal(reports().length, 3);
  assert.equal(reports()[2].dragging, true);
  // The concurrent touch ending does not end the active mouse selection drag.
  player.pointerUp({ pointerId: 21, pointerType: "touch", buttons: 0 }, false);
  assert.deepEqual(player._selectionDrag, { id: 20, area });
  assert.equal(reports().length, 3);
  player.pointerUp({ pointerId: 20, pointerType: "mouse", buttons: 0 }, false);
  assert.equal(player._selectionDrag, null);
  assert.equal(reports().length, 4);
  assert.equal(reports()[3].dragging, false);
  // A drag in another area does not mark this area as dragging.
  player._selectionDrag = { id: 22, area: domArea };
  player.areaSelectionChanged();
  assert.equal(reports().length, 4);
  // Nothing selected: no box and dragging stays false even while a pointer is down.
  player._selectionDrag = { id: 23, area };
  player.selectedText = () => "";
  player.areaSelectionChanged();
  assert.deepEqual(reports().slice(4), [{ text: "", start: 0, dragging: false }]);
});

test("text with its HTML goes on the clipboard as one item of both types", async (t) => {
  const log = fakeClipboard(t);
  const { player } = fakePlayer();
  player.writeClipboard("a b", "<p>a <b>b</b></p>");
  assert.equal(log.items.length, 1);
  const { data } = log.items[0];
  assert.deepEqual(Object.keys(data), ["text/plain", "text/html"]);
  assert.equal(await data["text/plain"].text(), "a b");
  assert.equal(await data["text/html"].text(), "<p>a <b>b</b></p>");
});

test("a copy within the user's gesture puts text and HTML on the clipboard through the copy event", async (t) => {
  const log = fakeClipboard(t);
  const saved = Object.getOwnPropertyDescriptor(globalThis, "document");
  t.after(() => (saved ? Object.defineProperty(globalThis, "document", saved) : delete globalThis.document));
  const listeners = new Map();
  const data = {};
  let defaultEnabled = false;
  globalThis.document = {
    addEventListener: (type, f) => listeners.set(type, f),
    removeEventListener: (type, f) => listeners.get(type) === f && listeners.delete(type),
    execCommand(command) {
      assert.equal(command, "copy");
      // Nothing is selected: Copy is enabled only when `beforecopy` is cancelled.
      listeners.get("beforecopy")?.({ preventDefault: () => (defaultEnabled = true) });
      if (!defaultEnabled) return false;
      listeners.get("copy")?.({
        clipboardData: { setData: (type, value) => (data[type] = value) },
        preventDefault() {},
        stopImmediatePropagation() {},
      });
      return true;
    },
  };
  const { player } = fakePlayer();
  player.writeClipboard("a b", "<p>a <b>b</b></p>");
  assert.deepEqual(data, { "text/plain": "a b", "text/html": "<p>a <b>b</b></p>" });
  // Synchronous: the async clipboard is not asked, and nothing is left listening.
  assert.equal(log.items.length, 0);
  assert.equal(listeners.size, 0);
});

test("an image that is not a PNG goes on the clipboard as a PNG", async (t) => {
  const log = fakeClipboard(t);
  const { player } = fakePlayer();
  const done = player.writeClipboardImage("data:image/jpeg;base64,/9j/");
  // Written at once: Safari only writes within the user's gesture.
  assert.equal(log.items.length, 1);
  await done;
  assert.deepEqual(Object.keys(log.items[0].data), ["image/png", "text/html"]);
  const png = await log.items[0].data["image/png"];
  assert.equal(png.type, "image/png");
  assert.equal(await png.text(), "3x2");
  assert.deepEqual(log.decoded, ["image/jpeg"]);
  assert.equal(log.closed, 1);
  assert.deepEqual(log.warnings, []);
});

test("a PNG goes on the clipboard as it is", async (t) => {
  const log = fakeClipboard(t);
  const { player } = fakePlayer();
  await player.writeClipboardImage(`data:image/png;base64,${btoa("png bytes")}`);
  const png = await log.items[0].data["image/png"];
  assert.equal(await png.text(), "png bytes");
  assert.deepEqual(log.decoded, []);
});

test("a data: URI's image is decoded without fetch, which a page's CSP may refuse", async (t) => {
  const log = fakeClipboard(t);
  const { player } = fakePlayer();
  const fetched = await withFetch(() => {
    throw new TypeError("Failed to fetch");
  }, () => player.writeClipboardImage(`data:image/png;base64,${btoa("png bytes")}`));
  assert.deepEqual(fetched, []);
  assert.equal(await (await log.items[0].data["image/png"]).text(), "png bytes");
  assert.deepEqual(log.warnings, []);
});

test("a GIF goes on beside its PNG as it is, as HTML and as Chromium's web format", async (t) => {
  const log = fakeClipboard(t);
  globalThis.ClipboardItem.supports = (type) => type === "web image/gif";
  const { player } = fakePlayer();
  const uri = `data:image/gif;base64,${btoa("GIF89a frames")}`;
  await player.writeClipboardImage(uri);
  const { data } = log.items[0];
  assert.deepEqual(Object.keys(data), ["image/png", "text/html", "web image/gif"]);
  assert.equal(await data["text/html"].text(), `<img src="${uri}">`);
  assert.equal(await (await data["web image/gif"]).text(), "GIF89a frames");
  assert.equal((await data["image/png"]).type, "image/png");
});

test("reading the clipboard's image takes the original kept beside its PNG", async (t) => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const { FileReader, Image } = globalThis;
  t.after(() => {
    Object.defineProperty(globalThis, "navigator", saved);
    Object.assign(globalThis, { FileReader, Image });
  });
  const item = {
    types: ["image/png", "web image/gif"],
    getType: async (type) => new Blob([type === "image/png" ? "png" : "GIF89a"], { type }),
  };
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { read: async () => [item] } } });
  globalThis.FileReader = class {
    async readAsDataURL(blob) {
      this.result = `data:${blob.type};base64,${btoa(await blob.text())}`;
      this.onload();
    }
  };
  globalThis.Image = class {
    naturalWidth = 1;
    naturalHeight = 1;
    set src(_) {
      this.onload();
    }
  };
  const { player, sent } = fakePlayer();
  await player.readClipboardImage(7, false);
  await new Promise((resolve) => setTimeout(resolve));
  assert.deepEqual(sent, [["onClipboard", { id: 7, has: true, uri: `data:image/gif;base64,${btoa("GIF89a")}`, width: 1, height: 1 }]]);
});

test("an image the clipboard does not take is reported with a warning", async (t) => {
  const log = fakeClipboard(t, { failWrite: "Document is not focused." });
  const { player } = fakePlayer();
  await player.writeClipboardImage("data:image/png;base64,");
  assert.deepEqual(log.warnings, ["[nsh] Clipboard.writeImage: Document is not focused."]);
});

test("a page without the async clipboard reports a write with a warning", async (t) => {
  const log = fakeClipboard(t);
  globalThis.navigator.clipboard = undefined;
  const { player } = fakePlayer();
  await player.writeClipboardImage("data:image/png;base64,");
  assert.equal(log.warnings.length, 1);
});

/** A page whose `window` keeps its listeners; a leave of it (the
 * `beforeunload` event its listeners got) and its end (`pagehide`,
 * `persisted` when the page goes into the back / forward cache). */
function leavingPage() {
  const listeners = new Map();
  const saved = { window: globalThis.window };
  globalThis.window = {
    addEventListener(type, listener) {
      listeners.set(type, [...(listeners.get(type) ?? []), listener]);
    },
    removeEventListener(type, listener) {
      listeners.set(type, (listeners.get(type) ?? []).filter((l) => l !== listener));
    },
  };
  const dispatch = (type, event) => {
    for (const listener of listeners.get(type) ?? []) listener(event);
    return event;
  };
  const leave = () =>
    dispatch("beforeunload", {
      defaultPrevented: false,
      returnValue: undefined,
      preventDefault() { this.defaultPrevented = true; },
    });
  const hide = (persisted = false) => dispatch("pagehide", { persisted });
  const show = (persisted = false) => dispatch("pageshow", { persisted });
  const guards = () => (listeners.get("beforeunload") ?? []).length;
  const watchers = () => (listeners.get("pagehide") ?? []).length;
  return { leave, hide, show, guards, watchers, restore: () => Object.assign(globalThis, saved) };
}

/** A running app (it watches the page's end, as `begin` has it) that
 * answers quit requests with `answer()`: true quits, as the app's `quit()`
 * reaches the page, within the engine's call. */
function quittingPlayer(answer) {
  const { player } = fakePlayer();
  player.view = () => null;
  const calls = { requests: 0, quits: 0 };
  player.wasm.nsh_quit_request = () => {
    calls.requests++;
    if (answer()) player.op_cmd(["cmd", 1, "quit"]);
    return -1;
  };
  player.wasm.nsh_quit = () => {
    calls.quits++;
    return -1;
  };
  player.watchPageEnd(true);
  return { player, calls };
}

/** What `reset()` reads, on a fake player. */
function resettable(player) {
  Object.assign(player, {
    stop() {},
    audioDispose() {},
    resetHistory() {},
    live: {},
    views: new Map(),
    mouseTracked: new Set(),
    wheelTracked: new Set(),
    root: { textContent: "", append() {}, clientWidth: 390, clientHeight: 844 },
  });
}

test("nothing listens to quit requests: the page leaves without asking, and its end ends the app", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => false);
    assert.equal(page.guards(), 0, "no listener: the page stays in the back / forward cache");
    assert.equal(page.leave().defaultPrevented, false);
    assert.equal(calls.requests, 0);
    // The last listener stopped: none is left on the page.
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    player.op_cmd(["cmd", 1, "quitOnRequest", true]);
    assert.equal(page.guards(), 0);
    assert.equal(page.leave().defaultPrevented, false);
    assert.equal(calls.requests, 0);
    // Closing the tab still ends the app: its quit listeners start.
    assert.equal(calls.quits, 0);
    page.hide();
    assert.equal(calls.quits, 1);
  } finally {
    page.restore();
  }
});

test("an app that quits on a quit request lets the page leave at once, and its end ends the app once", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => true);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    // Told twice, it listens once.
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    assert.equal(page.guards(), 1);
    const left = page.leave();
    assert.equal(calls.requests, 1, "the app heard the request");
    assert.equal(left.defaultPrevented, false, "no question");
    assert.equal(left.returnValue, undefined);
    // The page may still stay (a download, another listener's question
    // the user cancels): nothing has ended yet.
    assert.equal(calls.quits, 0);
    // A leave that did not happen, then another: the app is asked again.
    assert.equal(page.leave().defaultPrevented, false);
    assert.equal(calls.requests, 2);
    assert.equal(calls.quits, 0);
    page.hide();
    assert.equal(calls.quits, 1, "its quit listeners started as the page went");
    page.hide();
    assert.equal(calls.quits, 1, "an app ends once");
    assert.equal(page.watchers(), 0);
  } finally {
    page.restore();
  }
});

test("a page kept in the back / forward cache keeps its app running", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => true);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    assert.equal(page.leave().defaultPrevented, false);
    page.hide(true);
    assert.equal(calls.quits, 0, "no quit listener ran");
    // Restored, the app still listens; the page's real end ends it.
    assert.equal(page.guards(), 1);
    assert.equal(page.watchers(), 1);
    page.hide();
    assert.equal(calls.quits, 1);
  } finally {
    page.restore();
  }
});

test("a page in the back / forward cache is in the background until it comes back", () => {
  const page = leavingPage();
  const document = globalThis.document;
  // A browser that tells no `visibilitychange` around the cache: the page
  // stays visible and focused throughout.
  globalThis.document = { visibilityState: "visible", hasFocus: () => true };
  try {
    const { player, calls } = quittingPlayer(() => true);
    const reported = [];
    Object.assign(player, { reported: "{}", environment: () => ({ lifecycle: player.lifecycle() }) });
    player.wasm.nsh_environment = (ptr, len) => {
      reported.push(JSON.parse(new TextDecoder().decode(new Uint8Array(player.wasm.memory.buffer, ptr, len))).lifecycle);
      return -1;
    };
    player.watchPageCache(() => player.environmentChanged());
    page.show();
    page.hide(true);
    assert.deepEqual(reported, ["background"], "kept in the cache: the app goes to the background");
    assert.equal(calls.quits, 0, "and runs on");
    page.show(true);
    assert.deepEqual(reported, ["background", "active"], "restored: back in the foreground");
    // Hidden again: the cache and visibility are one background.
    page.hide(true);
    globalThis.document.visibilityState = "hidden";
    page.show(true);
    assert.deepEqual(reported, ["background", "active", "background"]);
    globalThis.document.visibilityState = "visible";
    player.environmentChanged();
    // The page's real end ends the app, once, with no lifecycle edge.
    page.hide();
    page.hide();
    assert.equal(calls.quits, 1);
    assert.deepEqual(reported, ["background", "active", "background", "active"]);
  } finally {
    globalThis.document = document;
    page.restore();
  }
});

test("an app that does not quit on a quit request has the browser ask", () => {
  const page = leavingPage();
  try {
    let dirty = true;
    const { player, calls } = quittingPlayer(() => !dirty);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    const asked = page.leave();
    assert.equal(calls.requests, 1, "the listener ran once");
    assert.equal(asked.defaultPrevented, true);
    assert.equal(asked.returnValue, "");
    assert.equal(calls.quits, 0);
    // The user stayed and the app quits from its own question: a page
    // cannot close its tab, so it stays as it is, and still asks the app.
    player.op_cmd(["cmd", 1, "quit"]);
    assert.equal(page.guards(), 1);
    assert.equal(calls.quits, 0);
    // Saved: the next leave goes at once.
    dirty = false;
    assert.equal(page.leave().defaultPrevented, false);
    assert.equal(calls.requests, 2);
    assert.equal(calls.quits, 0);
    page.hide();
    assert.equal(calls.quits, 1);
  } finally {
    page.restore();
  }
});

test("the user leaving in the browser's question ends the app as the page goes", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => false);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    assert.equal(page.leave().defaultPrevented, true);
    // The user picks Leave: the page goes.
    page.hide();
    assert.equal(calls.quits, 1, "its quit listeners started");
  } finally {
    page.restore();
  }
});

test("a quit request the engine cannot take now leaves the question to the browser", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => true);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    // The page leaves from inside an engine call (the app navigated it).
    player.depth = 1;
    const asked = page.leave();
    player.depth = 0;
    assert.equal(calls.requests, 0);
    assert.equal(asked.defaultPrevented, true);
  } finally {
    page.restore();
  }
});

test("an engine that trapped neither asks nor ends: nothing of the app's can run", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => false);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    player.trap();
    assert.equal(page.guards(), 0);
    assert.equal(page.watchers(), 0);
    assert.equal(page.leave().defaultPrevented, false, "the page leaves without a question");
    page.hide();
    assert.equal(calls.requests, 0);
    assert.equal(calls.quits, 0);
  } finally {
    page.restore();
  }
});

test("a new run starts without the replaced app's quit request listener or end", () => {
  const page = leavingPage();
  try {
    const { player, calls } = quittingPlayer(() => false);
    player.op_cmd(["cmd", 1, "quitOnRequest", false]);
    resettable(player);
    player.reset();
    assert.equal(page.guards(), 0);
    assert.equal(page.watchers(), 0);
    assert.equal(page.leave().defaultPrevented, false);
    page.hide();
    assert.equal(calls.requests, 0);
    assert.equal(calls.quits, 0);
  } finally {
    page.restore();
  }
});

// Side modules -----------------------------------------------------------

// A module that exports one empty function, `g`: a side module whose gate
// is `g`, or (without a gate in its table entry) a shared one.
const SIDE_WASM = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic, version
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type: () -> ()
  0x03, 0x02, 0x01, 0x00, // one function of it
  0x07, 0x05, 0x01, 0x01, 0x67, 0x00, 0x00, // export "g"
  0x0a, 0x04, 0x01, 0x02, 0x00, 0x0b, // its empty body
]);

/**
 * A player that loads side modules from `fail`'s answers: `compileSide`
 * rejects while `fail(url, attempt)` is true, and compiles `SIDE_WASM`
 * otherwise. `compiled` lists the URLs it was asked for, `gates` the gates
 * that ran.
 */
function sidePlayer(fail = () => false) {
  const player = Object.create(Player.prototype);
  const compiled = [];
  const gates = [];
  Object.assign(player, {
    mainExports: {},
    sideLoads: new Map(),
    sideModules: new Map(),
    afterGate: (gate) => gates.push(gate),
    async compileSide(url, init) {
      const attempt = compiled.filter((u) => u === url).length;
      compiled.push(url);
      await Promise.resolve();
      if (fail(url, attempt, init)) throw new Error(`${url}: HTTP 503`);
      return WebAssembly.compile(SIDE_WASM);
    },
  });
  return { player, compiled, gates };
}

test("a side module that failed to load is loaded again by the next load that needs it", async () => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player, compiled, gates } = sidePlayer((url, attempt) => attempt === 0);
  await assert.rejects(player.loadSides(["nsh_part_fields"], table), /HTTP 503/);
  assert.deepEqual(gates, []);
  assert.equal(player.sideLoads.has("nsh_part_fields"), false);
  const [exports] = await player.loadSides(["nsh_part_fields"], table);
  assert.equal(typeof exports.g, "function");
  assert.deepEqual(compiled, ["fields.wasm", "fields.wasm"]);
  assert.deepEqual(gates, ["g"]);
});

test("callers loading a side module at once share one load, and a loaded one is not loaded again", async () => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player, compiled, gates } = sidePlayer();
  const first = player.loadSide("nsh_part_fields", table);
  const second = player.loadSide("nsh_part_fields", table);
  assert.equal(first, second);
  const [a, b] = await Promise.all([first, second]);
  assert.equal(a, b);
  assert.equal(await player.loadSide("nsh_part_fields", table), a);
  assert.deepEqual(compiled, ["fields.wasm"]);
  assert.deepEqual(gates, ["g"]);
});

// A player whose side modules download through a fake `fetch` with the
// real `compileSide`, on a clock the test moves (`performance.now`).
function fetchingSidePlayer(t, answer) {
  const player = Object.create(Player.prototype);
  const gates = [];
  Object.assign(player, {
    options: {},
    mainExports: {},
    sideLoads: new Map(),
    sideModules: new Map(),
    afterGate: (gate) => gates.push(gate),
  });
  const requests = [];
  const clock = { now: 0 };
  t.mock.method(performance, "now", () => clock.now);
  t.mock.method(globalThis, "fetch", (url, init) => {
    const request = { url, signal: init?.signal };
    requests.push(request);
    return answer(request, requests.length - 1);
  });
  return { player, gates, requests, clock };
}

// A request that never answers until it is aborted, as the browser's.
const hung = ({ signal }) => new Promise((_, reject) => signal?.addEventListener("abort", () => reject(signal.reason)));
const wasmResponse = (body = SIDE_WASM) => new Response(body, { headers: { "Content-Type": "application/wasm" } });
const turns = async (n = 10) => {
  for (let i = 0; i < n; i++) await new Promise((resolve) => setImmediate(resolve));
};

test("a side module download that never answers is made again by the next load that needs it", async (t) => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player, gates, requests, clock } = fetchingSidePlayer(t, (request, i) => (i === 0 ? hung(request) : wasmResponse()));
  const first = player.loadSide("nsh_part_fields", table);
  let settled = false;
  first.finally(() => (settled = true)).catch(() => {});
  await turns();
  // Nobody asks again: the download keeps waiting, however long.
  clock.now = 10 * SIDE_STALL_MS;
  await turns();
  assert.equal(requests.length, 1);
  assert.equal(settled, false);
  // Asked again before it stalled for the threshold: the same load.
  clock.now = SIDE_STALL_MS;
  assert.equal(player.loadSide("nsh_part_fields", table), first);
  await turns();
  assert.equal(requests.length, 1);
  // Asked again once it made no progress for longer: the hung request is
  // aborted and made again, and every caller gets the new one.
  clock.now = SIDE_STALL_MS + 1;
  assert.equal(player.loadSide("nsh_part_fields", table), first);
  await turns();
  assert.equal(requests.length, 2);
  assert.equal(requests[0].signal.aborted, true);
  const exports = await first;
  assert.equal(typeof exports.g, "function");
  assert.equal(player.sideLoads.get("nsh_part_fields"), first);
  // The gate runs once, for the request that got the module.
  assert.deepEqual(gates, ["g"]);
});

test("a side module download that keeps receiving bytes is not made again, however long it takes", async (t) => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  let body;
  const { player, gates, requests, clock } = fetchingSidePlayer(t, () =>
    wasmResponse(new ReadableStream({ start: (controller) => { body = controller; } })),
  );
  const load = player.loadSide("nsh_part_fields", table);
  await turns();
  // A byte every half threshold, for many thresholds, asked again each time.
  for (let i = 0; i < SIDE_WASM.length - 1; i++) {
    clock.now += SIDE_STALL_MS / 2;
    body.enqueue(SIDE_WASM.slice(i, i + 1));
    await turns();
    assert.equal(player.loadSide("nsh_part_fields", table), load);
  }
  assert.ok(clock.now > 4 * SIDE_STALL_MS);
  assert.equal(requests.length, 1);
  body.enqueue(SIDE_WASM.slice(SIDE_WASM.length - 1));
  body.close();
  assert.equal(typeof (await load).g, "function");
  assert.deepEqual(gates, ["g"]);
  // Loaded: asked again much later, nothing is requested.
  clock.now += 10 * SIDE_STALL_MS;
  await player.loadSide("nsh_part_fields", table);
  assert.equal(requests.length, 1);
});

test("a side module download whose body stops arriving is made again by the next load that needs it", async (t) => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player, gates, requests, clock } = fetchingSidePlayer(t, (request, i) => {
    if (i > 0) return wasmResponse();
    // The headers and some bytes, then nothing.
    const body = new ReadableStream({
      start: (controller) => {
        controller.enqueue(SIDE_WASM.slice(0, 4));
        request.signal.addEventListener("abort", () => controller.error(request.signal.reason));
      },
    });
    return wasmResponse(body);
  });
  const load = player.loadSide("nsh_part_fields", table);
  clock.now = 1000;
  await turns();
  clock.now = 1000 + SIDE_STALL_MS;
  assert.equal(player.loadSide("nsh_part_fields", table), load);
  await turns();
  assert.equal(requests.length, 1);
  clock.now += 1;
  player.loadSide("nsh_part_fields", table);
  await turns();
  assert.equal(requests.length, 2);
  assert.equal(typeof (await load).g, "function");
  assert.deepEqual(gates, ["g"]);
});

test("a stalled download of a side module another needs is made again when that one is asked for again", async (t) => {
  const table = {
    nsh_part_base: { url: "base.wasm", needs: [] },
    nsh_part_fields: { url: "fields.wasm", gate: "g", needs: ["nsh_part_base"] },
  };
  let baseTries = 0;
  const { player, gates, requests, clock } = fetchingSidePlayer(t, (request) => {
    if (request.url === "base.wasm" && baseTries++ === 0) return hung(request);
    return wasmResponse();
  });
  const load = player.loadSide("nsh_part_fields", table);
  await turns();
  clock.now = SIDE_STALL_MS + 1;
  assert.equal(player.loadSide("nsh_part_fields", table), load);
  await turns();
  assert.deepEqual(requests.map((r) => r.url), ["fields.wasm", "base.wasm", "base.wasm"]);
  assert.equal(typeof (await load).g, "function");
  assert.deepEqual(gates, ["g"]);
});

test("a stalled download made ahead, by prefetching or by the page, is made again by the next load that needs it", async (t) => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  // Prefetched at a low priority, then taken over by the load.
  const prefetching = fetchingSidePlayer(t, (request, i) => (i === 0 ? hung(request) : wasmResponse()));
  prefetching.player.prefetchSides(table);
  const load = prefetching.player.loadSide("nsh_part_fields", table);
  await turns();
  prefetching.clock.now = SIDE_STALL_MS + 1;
  prefetching.player.loadSide("nsh_part_fields", table);
  await turns();
  assert.equal(prefetching.requests.length, 2);
  assert.equal(prefetching.requests[0].signal.aborted, true);
  assert.equal(typeof (await load).g, "function");
  assert.deepEqual(prefetching.gates, ["g"]);
  t.mock.restoreAll();
  // Requested by the page's own script, which this player cannot abort.
  const page = fetchingSidePlayer(t, () => wasmResponse());
  page.player.options = { prefetched: () => new Promise(() => {}) };
  const taken = page.player.loadSide("nsh_part_fields", table);
  await turns();
  page.player.options = {};
  page.clock.now = SIDE_STALL_MS + 1;
  page.player.loadSide("nsh_part_fields", table);
  await turns();
  assert.equal(page.requests.length, 1);
  assert.equal(typeof (await taken).g, "function");
  assert.deepEqual(page.gates, ["g"]);
});

test("a side module download that fails is forgotten at once, and the next load requests it again", async (t) => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player, gates, requests } = fetchingSidePlayer(t, (request, i) =>
    i === 0 ? Promise.reject(new TypeError("Failed to fetch")) : wasmResponse(),
  );
  await assert.rejects(player.loadSide("nsh_part_fields", table), /Failed to fetch/);
  assert.equal(player.sideLoads.has("nsh_part_fields"), false);
  assert.equal(typeof (await player.loadSide("nsh_part_fields", table)).g, "function");
  assert.equal(requests.length, 2);
  assert.deepEqual(gates, ["g"]);
});

test("callers sharing a failed load all see the failure, and the next load tries once more", async () => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player, compiled, gates } = sidePlayer((url, attempt) => attempt === 0);
  const loads = [player.loadSide("nsh_part_fields", table), player.loadSide("nsh_part_fields", table)];
  for (const load of loads) await assert.rejects(load, /HTTP 503/);
  assert.deepEqual(compiled, ["fields.wasm"]);
  const again = [player.loadSide("nsh_part_fields", table), player.loadSide("nsh_part_fields", table)];
  assert.equal(again[0], again[1]);
  await Promise.all(again);
  assert.deepEqual(compiled, ["fields.wasm", "fields.wasm"]);
  assert.deepEqual(gates, ["g"]);
});

test("a side module that failed keeps the modules it needs that loaded, and its retry reuses them", async () => {
  const table = {
    nsh_shared_1: { url: "shared.wasm", needs: [] },
    nsh_part_fields: { url: "fields.wasm", gate: "g", needs: ["nsh_shared_1"] },
  };
  const { player, compiled, gates } = sidePlayer((url, attempt) => url === "fields.wasm" && attempt === 0);
  await assert.rejects(player.loadSide("nsh_part_fields", table), /fields.wasm: HTTP 503/);
  const shared = await player.loadSide("nsh_shared_1", table);
  await player.loadSide("nsh_part_fields", table);
  assert.equal(await player.loadSide("nsh_shared_1", table), shared);
  assert.deepEqual(compiled, ["fields.wasm", "shared.wasm", "fields.wasm"]);
  assert.deepEqual(gates, ["g"]);
});

test("a module that a failed one needs failing is loaded again too, and the one that needs it is not downloaded again", async () => {
  const table = {
    nsh_shared_1: { url: "shared.wasm", needs: [] },
    nsh_part_fields: { url: "fields.wasm", gate: "g", needs: ["nsh_shared_1"] },
  };
  const { player, compiled, gates } = sidePlayer((url, attempt) => url === "shared.wasm" && attempt === 0);
  await assert.rejects(player.loadSide("nsh_part_fields", table), /shared.wasm: HTTP 503/);
  assert.deepEqual(gates, []);
  await player.loadSide("nsh_part_fields", table);
  assert.deepEqual(compiled, ["fields.wasm", "shared.wasm", "shared.wasm"]);
  assert.deepEqual(gates, ["g"]);
});

test("a side module downloads while the side modules it needs load, and runs after them", async () => {
  const table = {
    nsh_shared_1: { url: "shared.wasm", needs: [] },
    nsh_part_fields: { url: "fields.wasm", gate: "g", needs: ["nsh_shared_1"] },
  };
  const { player, compiled, gates } = sidePlayer();
  const module = await WebAssembly.compile(SIDE_WASM);
  const held = new Map();
  player.compileSide = (url) => {
    compiled.push(url);
    return new Promise((resolve) => held.set(url, resolve));
  };
  const turns = async () => {
    for (let i = 0; i < 3; i++) await new Promise((resolve) => setImmediate(resolve));
  };
  const load = player.loadSide("nsh_part_fields", table);
  await turns();
  // Both are requested before the one it needs is in.
  assert.deepEqual(compiled.sort(), ["fields.wasm", "shared.wasm"]);
  // Its own module is in; it waits for the one it needs.
  held.get("fields.wasm")(module);
  await turns();
  assert.deepEqual(gates, []);
  held.get("shared.wasm")(module);
  await load;
  assert.deepEqual(gates, ["g"]);
});

test("a side module is downloaded once per load, whether it fails, or is served with another type", async () => {
  const player = Object.create(Player.prototype);
  player.options = {};
  const requests = [];
  let answer;
  const savedFetch = globalThis.fetch;
  globalThis.fetch = async (url) => {
    requests.push(url);
    return answer();
  };
  const once = async (expect) => {
    requests.length = 0;
    await expect(player.compileSide("fields.wasm"));
    assert.deepEqual(requests, ["fields.wasm"]);
  };
  try {
    // The network: its error, not a second request.
    answer = () => { throw new TypeError("Failed to fetch"); };
    await once((load) => assert.rejects(load, /Failed to fetch/));
    answer = () => new Response("missing", { status: 404 });
    await once((load) => assert.rejects(load, /fields\.wasm: HTTP 404/));
    // Streamed as `application/wasm`, else compiled from its bytes.
    for (const type of ["application/wasm", "application/octet-stream"]) {
      answer = () => new Response(SIDE_WASM, { headers: { "Content-Type": type } });
      await once(async (load) => assert.ok((await load) instanceof WebAssembly.Module));
    }
    // A request the page made ahead that failed is made again, once.
    player.options = { prefetched: () => Promise.reject(new TypeError("Failed to fetch")) };
    await once(async (load) => assert.ok((await load) instanceof WebAssembly.Module));
  } finally {
    globalThis.fetch = savedFetch;
  }
});

test("prefetching skips on-demand side modules, and a failed prefetch leaves the load to fetch it", async () => {
  const table = {
    nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [], onDemand: true },
    nsh_part_editor: { url: "editor.wasm", gate: "g", needs: [] },
  };
  const { player, compiled, gates } = sidePlayer((url, attempt, init) => init?.priority === "low");
  player.prefetchSides(table);
  assert.deepEqual(compiled, ["editor.wasm"]);
  await player.sideModules.get("nsh_part_editor")?.catch(() => {});
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(player.sideModules.has("nsh_part_editor"), false);
  await player.loadSides(["nsh_part_editor", "nsh_part_fields"], table);
  assert.deepEqual(compiled, ["editor.wasm", "editor.wasm", "fields.wasm"]);
  assert.deepEqual(gates, ["g", "g"]);
});

test("an event a side module's gate causes enters the engine after the gate returns, and its pump delay is kept", async () => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player } = sidePlayer();
  delete player.afterGate;
  const memory = { buffer: new ArrayBuffer(1 << 12) };
  const entries = [];
  let depth = 0;
  player.wasm = {
    memory,
    nsh_alloc: () => 8,
    nsh_dealloc() {},
    // The gate's batch moves the focus, and the focus listener reports
    // it through `call` (`keyFocus` -> `setState`) while the gate runs.
    nsh_after_gate: (p, l) => {
      entries.push(depth > 0 ? "gate inside an entry" : `gate ${player.str(p, l)}`);
      depth++;
      try {
        player.call(() => {
          entries.push(depth > 0 ? "event inside the gate" : "event");
          return -1;
        });
      } finally {
        depth--;
      }
      return 16;
    },
  };
  player.depth = 0;
  const delays = [];
  player.schedule = (delay) => delays.push(delay);
  await player.loadSide("nsh_part_fields", table);
  assert.deepEqual(entries, ["gate g", "event"]);
  assert.deepEqual(delays, [16, -1]);
});

test("a gate that runs after the engine trapped does not enter it", async () => {
  const table = { nsh_part_fields: { url: "fields.wasm", gate: "g", needs: [] } };
  const { player } = sidePlayer();
  delete player.afterGate;
  let entered = 0;
  player.wasm = { memory: { buffer: new ArrayBuffer(64) }, nsh_alloc: () => 8, nsh_dealloc() {}, nsh_after_gate: () => entered++ };
  player.trapped = true;
  await player.loadSide("nsh_part_fields", table);
  assert.equal(entered, 0);
});

test("an embedded player lets swipes the app does not take scroll the page; by default only in an iframe", () => {
  const savedWindow = Object.getOwnPropertyDescriptor(globalThis, "window");
  const savedDocument = Object.getOwnPropertyDescriptor(globalThis, "document");
  // A player made in a top-level page or an iframe: its root's classes and
  // those it gives `<html>`.
  const made = (options, iframe) => {
    const page = {};
    page.top = iframe ? {} : page;
    const html = [];
    globalThis.window = page;
    globalThis.document = {
      baseURI: "https://example.com/",
      createElement: (tag) => ({ tag, className: "", getContext: () => ({}) }),
      head: { append() {} },
      documentElement: { classList: { add: (name) => html.push(name) } },
    };
    const player = new Player({ append() {} }, { dark: false, ...options });
    return { root: player.root.className, html };
  };
  try {
    const page = { root: "nsh-root", html: ["nsh-page"] };
    const embedded = { root: "nsh-root nsh-embedded", html: [] };
    assert.deepEqual(made({}, false), page, "the default in a top-level page");
    assert.deepEqual(made({}, true), embedded, "the default in an iframe");
    assert.deepEqual(made({ embedded: true }, false), embedded, "embedded: true in a top-level page");
    assert.deepEqual(made({ embedded: false }, false), page, "embedded: false in a top-level page");
    assert.deepEqual(made({ embedded: true }, true), embedded, "embedded: true in an iframe");
    assert.deepEqual(made({ embedded: false }, true), page, "embedded: false in an iframe");
  } finally {
    if (savedWindow) Object.defineProperty(globalThis, "window", savedWindow);
    else delete globalThis.window;
    if (savedDocument) Object.defineProperty(globalThis, "document", savedDocument);
    else delete globalThis.document;
  }
});

/** A minimal DOM parent with ordered children, recording every node moved. */
function fakeHost() {
  const host = { kids: [], moved: [] };
  const node = (name) => {
    const n = {
      name,
      get parentNode() { return host.kids.includes(n) ? host : null; },
      get nextSibling() { return host.kids[host.kids.indexOf(n) + 1] ?? null; },
      contains: (other) => other === n || other?.owner === n,
    };
    return n;
  };
  host.insertBefore = (child, ref) => {
    host.moved.push(child.name);
    const at = host.kids.indexOf(child);
    if (at >= 0) host.kids.splice(at, 1);
    const to = ref ? host.kids.indexOf(ref) : host.kids.length;
    host.kids.splice(to, 0, child);
  };
  host.add = (...names) => names.map((name) => { const n = node(name); host.kids.push(n); return n; });
  return host;
}

test("restacking a view that holds the focus moves its siblings, not it", () => {
  const previous = globalThis.document;
  try {
    const player = Object.create(Player.prototype);
    for (const [from, ref, order] of [
      // Raised to the top: the views above move below it.
      ["a", null, "b c a"],
      // Lowered to the bottom.
      ["c", "a", "c a b"],
      // Into the middle.
      ["a", "c", "b a c"],
    ]) {
      const host = fakeHost();
      const nodes = Object.fromEntries(host.add("a", "b", "c").map((n) => [n.name, n]));
      const input = { owner: nodes[from] };
      globalThis.document = { activeElement: input, body: {} };
      player.placeChild(host, nodes[from], ref && nodes[ref]);
      assert.equal(host.kids.map((n) => n.name).join(" "), order);
      assert.ok(!host.moved.includes(from), `${from} itself was moved`);
    }
    // Without the focus inside, the view itself moves.
    const host = fakeHost();
    const [a] = host.add("a", "b");
    globalThis.document = { activeElement: {}, body: {} };
    player.placeChild(host, a, null);
    assert.deepEqual(host.moved, ["a"]);
  } finally {
    globalThis.document = previous;
  }
});

test("placeChild uses moveBefore for connected same-root views and spares iframes without moveBefore", () => {
  const previous = globalThis.document;
  try {
    const player = Object.create(Player.prototype);
    globalThis.document = { activeElement: null, body: {} };
    const doc = {};
    const makeTree = (withMoveBefore) => {
      const movedByInsert = [];
      const movedByAtomic = [];
      const host = {
        isConnected: true,
        kids: [],
        getRootNode: () => doc,
        insertBefore(child, ref) {
          movedByInsert.push(child.name);
          const at = this.kids.indexOf(child);
          if (at >= 0) this.kids.splice(at, 1);
          const to = ref ? this.kids.indexOf(ref) : this.kids.length;
          this.kids.splice(to, 0, child);
          child.parentNode = this;
        },
        ...(withMoveBefore ? {
          moveBefore(child, ref) {
            movedByAtomic.push(child.name);
            const at = this.kids.indexOf(child);
            if (at >= 0) this.kids.splice(at, 1);
            const to = ref ? this.kids.indexOf(ref) : this.kids.length;
            this.kids.splice(to, 0, child);
            child.parentNode = this;
          },
        } : {}),
      };
      const node = (name, extra = {}) => {
        const n = {
          name,
          isConnected: true,
          parentNode: host,
          getRootNode: () => doc,
          get nextSibling() { return n.parentNode?.kids[n.parentNode.kids.indexOf(n) + 1] ?? null; },
          contains: (other) => other === n || other?.owner === n,
          querySelector: () => (extra.hasIframe ? {} : null),
          ...extra,
        };
        host.kids.push(n);
        return n;
      };
      return { host, node, movedByInsert, movedByAtomic };
    };

    // With moveBefore: same-parent restack and cross-parent reparenting use moveBefore, never insertBefore,
    // and no-op placements return early.
    {
      const src = makeTree(true);
      const dst = makeTree(true);
      const a = src.node("a");
      const b = src.node("b");
      const c = src.node("c");
      const d = dst.node("d");
      player.placeChild(src.host, a, b);
      player.placeChild(src.host, c, null);
      assert.deepEqual(src.movedByAtomic, []);
      assert.deepEqual(src.movedByInsert, []);

      player.placeChild(src.host, a, null);
      assert.equal(src.host.kids.map((n) => n.name).join(" "), "b c a");
      assert.deepEqual(src.movedByAtomic, ["a"]);
      assert.deepEqual(src.movedByInsert, []);

      player.placeChild(dst.host, a, d);
      assert.equal(dst.host.kids.map((n) => n.name).join(" "), "a d");
      assert.deepEqual(dst.movedByAtomic, ["a"]);
      assert.deepEqual(dst.movedByInsert, []);
    }

    // Without moveBefore: views with _kind === "web" or descendant iframe move their non-iframe siblings instead.
    for (const extra of [{ _kind: "web" }, { hasIframe: true }]) {
      const { host, node, movedByInsert } = makeTree(false);
      const a = node("a", extra);
      node("b");
      const c = node("c");
      player.placeChild(host, a, null);
      assert.equal(host.kids.map((n) => n.name).join(" "), "b c a");
      assert.deepEqual(movedByInsert, ["b", "c"]);

      movedByInsert.length = 0;
      player.placeChild(host, a, host.kids[0]);
      assert.equal(host.kids.map((n) => n.name).join(" "), "a b c");
      assert.deepEqual(movedByInsert, ["b", "c"]);
    }

    // Without moveBefore: focus takes priority over iframes in all conflict cases.
    // 1. Focused view crossing an iframe sibling moves the siblings (keeps focus stationary).
    {
      const { host, node, movedByInsert } = makeTree(false);
      const a = node("a");
      node("b", { hasIframe: true });
      node("c");
      globalThis.document = { activeElement: { owner: a }, body: {} };
      player.placeChild(host, a, null);
      assert.equal(host.kids.map((n) => n.name).join(" "), "b c a");
      assert.deepEqual(movedByInsert, ["b", "c"]);
    }

    // 2. Iframe view crossing a focused sibling moves the iframe view (keeps focus stationary).
    {
      const { host, node, movedByInsert } = makeTree(false);
      const a = node("a", { hasIframe: true });
      const b = node("b");
      node("c");
      globalThis.document = { activeElement: { owner: b }, body: {} };
      player.placeChild(host, a, null);
      assert.equal(host.kids.map((n) => n.name).join(" "), "b c a");
      assert.deepEqual(movedByInsert, ["a"]);
    }

    // 3. Iframe view crossing an iframe sibling (with no focus) moves the child instead of the sibling.
    {
      const { host, node, movedByInsert } = makeTree(false);
      const a = node("a", { hasIframe: true });
      node("b", { hasIframe: true });
      node("c");
      globalThis.document = { activeElement: null, body: {} };
      player.placeChild(host, a, null);
      assert.equal(host.kids.map((n) => n.name).join(" "), "b c a");
      assert.deepEqual(movedByInsert, ["a"]);
    }
  } finally {
    globalThis.document = previous;
  }
});

test("layout completion waits for all moves in its batch, including cancelled ones", async () => {
  const { player } = fakePlayer();
  Object.assign(player, { appearing: [], disappearing: [], reduceMotion: () => false });
  const events = [];
  const move = { duration: 500, delay: 400, easing: "linear" };
  const start = () => {
    let finish, cancel;
    const finished = new Promise((resolve, reject) => { finish = resolve; cancel = reject; });
    player.animateLayout({ animate: () => ({ finished }) }, [], move);
    return { finish, cancel };
  };
  player.afterLayout(() => events.push("first"));
  player.op_la(["la", null, move, null]);
  const a = start();
  player.op_la(["la", null, null, null]);
  const b = start();
  player.endLayoutAnimation();
  a.cancel(new Error("replaced"));
  // A following commit with no animated views completes independently.
  player.afterLayout(() => events.push("second"));
  player.reduceMotion = () => true;
  player.op_la(["la", null, move, null]);
  player.endLayoutAnimation();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events, ["second"]);
  b.finish();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events, ["second", "first"]);
});

test("layoutAnimation snapshots per-view create and delete transitions across resets and revivals", () => {
  const saved = [globalThis.document, globalThis.Animation];
  globalThis.Animation = function Animation() {};
  globalThis.document = {
    activeElement: null,
    createElement: (tag) => ({ tag, style: {}, className: "", classList: { add() {}, toggle() {} }, append() {}, addEventListener() {} }),
  };
  try {
    const { player } = fakePlayer();
    const root = {
      _id: 1,
      _kind: "view",
      children: [],
      contains: () => true,
      append(c) { c.parentNode = this; this.children.push(c); },
      insertBefore(c, ref) {
        if (c.parentNode) {
          const i = c.parentNode.children.indexOf(c);
          if (i >= 0) c.parentNode.children.splice(i, 1);
        }
        c.parentNode = this;
        const to = ref ? this.children.indexOf(ref) : this.children.length;
        this.children.splice(to < 0 ? this.children.length : to, 0, c);
      },
    };
    const makeEl = (id) => ({
      _id: id,
      _kind: "view",
      _events: new Set(),
      style: { pointerEvents: "" },
      parentNode: root,
      contains: () => false,
      querySelectorAll: () => [],
      remove() {
        const i = this.parentNode?.children.indexOf(this) ?? -1;
        if (i >= 0) this.parentNode.children.splice(i, 1);
        this.parentNode = null;
      },
    });
    const appearCalls = [];
    const disappearCalls = [];
    const oldEl = makeEl(8);
    const plainEl = makeEl(9);
    root.children.push(oldEl, plainEl);
    Object.assign(player, {
      root,
      views: new Map([[1, root], [8, oldEl], [9, plainEl]]),
      appearing: [],
      disappearing: [],
      removals: [],
      changedStacks: new Set(),
      mouseTracked: new Set(),
      wheelTracked: new Set(),
      reduceMotion: () => false,
      measureBatchBaselines() {},
      keysOff: () => false,
      contentChanged() {},
      showHosted() {},
      hideHosted() {},
      readingChanged() {},
      screenGone() {},
      dropComponent() {},
      dropValue() {},
      appear(el, t) { appearCalls.push([el._id, t]); },
      disappear(el, t) { disappearCalls.push([el._id, t]); el._dying = false; el.remove(); },
    });

    // sharedBounds fade_out pattern: delete transition set, old view removed, then la reset to null before batch end.
    const createT = { duration: 220, delay: 0, easing: "ease-out", property: "opacity" };
    const updateT = { duration: 300, delay: 0, easing: "ease-in-out", property: "opacity" };
    const deleteT = { duration: 300, delay: 0, easing: "ease-in-out", property: "opacity" };
    player.apply([
      ["la", createT, null, null],
      ["c", 10, "view"],
      ["i", 1, 10, null],
      ["la", null, updateT, deleteT],
      ["r", 8],
      ["la", null, null, null],
      ["r", 9],
    ]);
    assert.deepEqual(appearCalls, [[10, createT]]);
    assert.deepEqual(disappearCalls, [[8, deleteT]]);
    assert.equal(plainEl.parentNode, null, "finishRemovals() still detached non-animated removal");

    // Same-batch revive skips disappear; a second remove snapshots the later delete transition.
    const secondDeleteT = { duration: 150, delay: 10, easing: "linear", property: "scale" };
    const revived = makeEl(11);
    const replaced = makeEl(12);
    root.children.push(revived, replaced);
    player.views.set(11, revived);
    player.views.set(12, replaced);
    appearCalls.length = 0;
    disappearCalls.length = 0;
    player.apply([
      ["la", null, null, deleteT],
      ["r", 11],
      ["r", 12],
      ["la", null, null, secondDeleteT],
      ["i", 1, 11, null],
      ["i", 1, 12, null],
      ["r", 12],
      ["la", null, null, null],
    ]);
    assert.deepEqual(disappearCalls, [[12, secondDeleteT]]);
    assert.equal(revived._dying, false);
    assert.equal(revived.parentNode, root);
  } finally {
    [globalThis.document, globalThis.Animation] = saved;
  }
});

test("animated values skip a view that left the page until it is back, and reach one not on it yet", () => {
  const { player } = fakePlayer();
  let reads = 0;
  const inline = new Map();
  const el = {
    isConnected: false,
    _animation: {},
    style: {
      getPropertyValue: (name) => (reads++, inline.get(name) ?? ""),
      setProperty: (name, value) => inline.set(name, value),
    },
  };
  player.views = new Map([[2, el]]);
  // Made and bound before it is inserted: it shows its value once it is.
  player.op_a(["a", 2, "opacity", "0.1"]);
  assert.equal(inline.get("opacity"), "0.1");
  el.isConnected = true;
  player.op_a(["a", 2, "opacity", "0.2"]);
  assert.equal(inline.get("opacity"), "0.2");
  // Removed: its node lives on until it is collected, and its looping
  // value comes with every batch, touching it no more.
  el.isConnected = false;
  reads = 0;
  for (const value of ["0.3", "0.4", "0.5"]) player.op_a(["a", 2, "opacity", value]);
  player.op_a(["a", 2, "transform", "scale(2)"]);
  assert.equal(reads, 0);
  assert.equal(inline.get("opacity"), "0.2");
  assert.equal(inline.get("transform"), undefined);
  // Inserted again: the batch that inserts it writes it.
  el.isConnected = true;
  player.op_a(["a", 2, "opacity", "0.6"]);
  assert.equal(inline.get("opacity"), "0.6");
});

test("a canvas slot write to a shader view with no layer draws nothing and does not throw", () => {
  const { player } = fakePlayer();
  // A shader view whose layer encoded as `null` (a runtime without the
  // shader gate): no `_shader`, and no `_slots` either (only a canvas
  // view creates them). Its animated slot writes must not throw out of
  // the batch, which left the engine borrowed and panicked on the next pump.
  const el = { isConnected: true, _kind: "shader" };
  player.views = new Map([[2, el]]);
  player.inFrame = true;
  player.op_a(["a", 2, "canvas:0", "0.5"]);
  assert.deepEqual(el._slots, [0.5]);
  player.op_a(["a", 2, "canvas:0", "0.5"]);
  assert.deepEqual(el._slots, [0.5]);
});

test("op_s applies style transform inline and coordinates with op_a animations", () => {
  const { player } = fakePlayer();
  const inline = new Map();
  const classes = new Set();
  const el = {
    isConnected: true,
    _animation: {},
    classList: {
      add: (c) => classes.add(c),
      remove: (c) => classes.delete(c),
      toggle: () => {},
      contains: (c) => classes.has(c),
    },
    style: {
      get transform() {
        return inline.get("transform") ?? "";
      },
      set transform(v) {
        inline.set("transform", v);
      },
      getPropertyValue: (name) => inline.get(name) ?? "",
      setProperty: (name, value) => inline.set(name, value),
    },
  };
  player.views = new Map([[2, el]]);
  player.placeCorners = () => {};

  // Unset transform does not clobber a transient inline transform (e.g. navigation motion).
  el.style.transform = "translateY(24px)";
  player.op_s(["s", 2, "nsh-11111111", null, null, null]);
  assert.equal(el.style.transform, "translateY(24px)");

  // Static style transform is applied inline without changing the class.
  player.op_s(["s", 2, "nsh-11111111", null, null, "translateX(12px) translateY(34px)"]);
  assert.equal(el.style.transform, "translateX(12px) translateY(34px)");

  // Animated transform overrides the static transform; clearing restores it.
  player.op_a(["a", 2, "transform", "scale(1.5)"]);
  assert.equal(el.style.transform, "scale(1.5)");
  player.op_s(["s", 2, "nsh-11111111", null, null, "translateX(56px)"]);
  assert.equal(el.style.transform, "scale(1.5)");
  player.op_a(["a", 2, "transform", ""]);
  assert.equal(el.style.transform, "translateX(56px)");

  // Resetting style transform to identity clears inline transform.
  player.op_s(["s", 2, "nsh-11111111", null, null, null]);
  assert.equal(el.style.transform, "");
});

test("navigation and modal cleanup restore a view's cached style transform", () => {
  const { player } = fakePlayer();
  const makeEl = (id, kind) => {
    const classes = new Set();
    return {
      _id: id,
      _kind: kind,
      _animation: {},
      _transform: "",
      isConnected: true,
      style: { transform: "", opacity: "", transition: "", pointerEvents: "" },
      classList: {
        add: (c) => classes.add(c),
        remove: (c) => classes.delete(c),
        toggle: (c, on) => (on ? classes.add(c) : classes.delete(c)),
        contains: (c) => classes.has(c),
      },
      setAttribute: () => {},
      animate: () => ({ addEventListener: () => {}, onfinish: null }),
    };
  };

  // Navigation: stackChanged (push/pop) and goBack restore cached _transform on screens.
  const first = makeEl(1, "screen");
  const second = makeEl(2, "screen");
  const stack = { _frame: null, children: [first, second] };
  first.parentNode = stack;
  second.parentNode = stack;
  first._transform = "translateY(8px)";
  first.style.transform = "translateX(-25%)";
  second._transform = "scale(0.95)";
  second.style.transform = "translateX(100%)";
  player.placeHeader = () => {};
  player.moveScreens = () => {};
  player.syncHistorySoon = () => {};
  const savedDoc = globalThis.document;
  globalThis.document = { activeElement: null, body: {} };
  try {
    player.stackChanged(stack, second);
    assert.equal(second.style.transform, "scale(0.95)");

    // Navigation push parallax: op_s on the underlying page caches the new base transform
    // without clobbering parallax, and goBack() restores the latest cached base transform.
    player.views = new Map([[1, first], [2, second]]);
    player.placeCorners = () => {};
    player.endNavShader = () => {};
    player.screenMotion = () => ({ duration: 300, fade: false });
    player.moveScreens = Object.getPrototypeOf(player).moveScreens;
    player.moveScreens(first, second, true);
    assert.equal(first.style.transform, "translateX(-30%)");
    player.op_s(["s", 1, "nsh-11111111", null, null, "translateY(16px)"]);
    assert.equal(first.style.transform, "translateX(-30%)");

    player.moveScreens = () => {};
    player.goBack(second);
    assert.equal(first.style.transform, "translateY(16px)");

    // Modal: present() restores cached _transform when entrance completes.
    const dialog = makeEl(3, "modal");
    dialog._transform = "scale(0.9)";
    dialog.style.transform = "scale(0.9)";
    const rafs = [];
    const savedRaf = globalThis.requestAnimationFrame;
    const savedSetTimeout = globalThis.setTimeout;
    const timers = [];
    globalThis.requestAnimationFrame = (fn) => { rafs.push(fn); return rafs.length; };
    globalThis.setTimeout = (fn) => { timers.push(fn); return timers.length; };
    try {
      player.root = { contains: () => false, append: () => {} };
      player.size = [800, 600];
      player.placeModal = () => {};
      player.endNavShader = () => {};
      player.dropLeftWith = () => {};
      player.scopeFocus = () => {};
      player.views = new Map([[3, dialog]]);

      player.present(dialog);
      assert.equal(dialog.style.transform, "translateY(600px)");
      // Switching animation to "none" while entering restores _transform rather than clearing it.
      player.op_mc(["mc", 3, "none", true]);
      assert.equal(dialog.style.transform, "scale(0.9)");
      // Switch back to slide, then run the two entrance rAFs.
      player.op_mc(["mc", 3, "slide", true]);
      assert.equal(dialog.style.transform, "translateY(600px)");
      rafs.shift()();
      rafs.shift()();
      assert.equal(dialog.style.transform, "scale(0.9)");

      // Fresh non-slide modal (config -> present -> op_s): base transform applies immediately
      // while transitions are disabled, rather than waiting for enter().
      for (const motion of ["none", "fade"]) {
        const fresh = makeEl(4, "modal");
        player.views = new Map([[4, fresh]]);
        player.placeCorners = () => {};
        player.op_mc(["mc", 4, motion, true]);
        player.present(fresh);
        assert.equal(fresh.style.transition, "none");
        player.op_s(["s", 4, "nsh-11111111", null, null, "scale(0.9)"]);
        assert.equal(fresh.style.transform, "scale(0.9)");
        rafs.shift()();
        rafs.shift()();
        assert.equal(fresh.style.transform, "scale(0.9)");
      }

      // Fresh slide modal (config -> present -> op_s): stays offscreen until enter(), then restores.
      const sliding = makeEl(5, "modal");
      player.views = new Map([[5, sliding]]);
      player.placeCorners = () => {};
      player.op_mc(["mc", 5, "slide", true]);
      player.present(sliding);
      player.op_s(["s", 5, "nsh-11111111", null, null, "scale(0.9)"]);
      assert.equal(sliding.style.transform, "translateY(600px)");
      rafs.shift()();
      rafs.shift()();
      assert.equal(sliding.style.transform, "scale(0.9)");
    } finally {
      globalThis.requestAnimationFrame = savedRaf;
      globalThis.setTimeout = savedSetTimeout;
    }
  } finally {
    globalThis.document = savedDoc;
  }
});

test("the runtime's rules are sheets the document adopts, which a strict style-src allows", () => {
  const savedDocument = globalThis.document, savedSheet = globalThis.CSSStyleSheet;
  const appended = [];
  class Sheet { replaceSync(text) { this.text = text; } }
  globalThis.CSSStyleSheet = Sheet;
  globalThis.document = { adoptedStyleSheets: [], head: { append: el => appended.push(el) } };
  try {
    const own = runtimeSheet("nsh-style", "@keyframes a {}");
    const classes = runtimeSheet("nsh-classes");
    assert.deepEqual(document.adoptedStyleSheets, [own, classes]);
    assert.equal(own.text, "@keyframes a {}");
    assert.deepEqual(appended, []);
    // A browser without constructed sheets gets `<style>` elements.
    globalThis.CSSStyleSheet = undefined;
    globalThis.document = {
      createElement: () => ({ sheet: { rules: [] } }),
      head: { append: el => appended.push(el) },
    };
    const style = runtimeSheet("nsh-own", "a {}");
    assert.equal(appended.length, 1);
    assert.equal(appended[0].id, "nsh-own");
    assert.equal(appended[0].textContent, "a {}");
    assert.equal(style, appended[0].sheet);
  } finally {
    globalThis.document = savedDocument;
    globalThis.CSSStyleSheet = savedSheet;
  }
});

test("links and addresses resolve against the site's base where the page names it", () => {
  const savedDocument = globalThis.document;
  // A strict `base-uri`: the page's base is the route it was opened at.
  globalThis.document = { baseURI: "https://a.test/apps/notes/n/42" };
  try {
    const { player } = fakePlayer();
    player.siteBase = null;
    assert.equal(player.addressBase(), "https://a.test/apps/notes/n/42");
    player.siteBase = "https://a.test/apps/notes/";
    assert.equal(player.addressBase(), "https://a.test/apps/notes/");
    assert.equal(player.linkHref("n/43"), "https://a.test/apps/notes/n/43");
    assert.equal(player.linkHref("/elsewhere"), "https://a.test/elsewhere");
    assert.equal(player.linkHref("https://b.test/x"), "https://b.test/x");
  } finally {
    globalThis.document = savedDocument;
  }
});

/** An element whose DOM state, as a real one's, is not among its own
 * enumerable keys (`retag` copies those), listeners included; a `style`
 * attribute set as text applies nothing, as under a strict `style-src`;
 * focused, it is focused from the keyboard. */
function fakeElement(tag, attributes = {}) {
  const attrs = new Map(Object.entries(attributes));
  const set = [];
  const el = {};
  Object.defineProperties(el, {
    localName: { value: tag },
    attributes: { get: () => [...attrs].map(([name, value]) => ({ name, value })) },
    setAttribute: { value(name, value) { set.push(name); if (name !== "style") attrs.set(name, String(value)); } },
    getAttribute: { value: (name) => attrs.get(name) ?? null },
    hasAttribute: { value: (name) => attrs.has(name) },
    removeAttribute: { value: (name) => attrs.delete(name) },
    attributesSet: { value: set },
    tabIndex: { get: () => Number(attrs.get("tabindex") ?? -1), set: (v) => attrs.set("tabindex", String(v)) },
    dataset: { value: {} },
    classList: { value: { toggle() {} } },
    matches: { value: (selector) => selector === ":focus-visible" },
    style: { value: { cssText: attributes.style ?? "" } },
    childNodes: { value: [] },
    append: { value(...nodes) { this.childNodes.push(...nodes); } },
    replaceWith: { value() {} },
    listeners: { value: [] },
    addEventListener: { value(type, listener) { this.listeners.push([type, listener]); } },
  });
  return el;
}

/** Dispatches `event` of `type` to the listeners `el` (`fakeElement`) has. */
function fire(el, type, event = {}) {
  for (const [t, listener] of el.listeners) if (t === type) listener({ type, ...event });
}

test("a view drawn as another element keeps its frame under a strict style-src", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { createElement: (tag) => fakeElement(tag) };
  try {
    const { player } = fakePlayer();
    player.views = new Map();
    const frame = "left: 10px; top: 20px; width: 100px; height: 40px;";
    const el = fakeElement("div", { class: "nsh-v", style: frame });
    Object.assign(el, { _id: 6, _kind: "view" });
    player.views.set(6, el);
    // A `Link` whose `href` arrives after its frame: drawn as an `a`.
    const next = player.retag(el, "a");
    assert.equal(next.localName, "a");
    assert.equal(next.style.cssText, frame);
    assert.ok(!next.attributesSet.includes("style"));
    assert.equal(next.getAttribute("class"), "nsh-v");
    assert.equal(next._id, 6);
    assert.equal(player.views.get(6), next);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a link drawn as an a keeps its hover and its keyboard focus", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { createElement: (tag) => fakeElement(tag), activeElement: null };
  try {
    const { player } = fakePlayer();
    const reported = [];
    player.wasm.nsh_states = (id, states) => {
      reported.push([id, states]);
      return -1;
    };
    const heard = [];
    player.event = (id, name) => heard.push([id, name]);
    Object.assign(player, { views: new Map(), mouseTracked: new Set(), wheelTracked: new Set() });
    player.updateAria = () => {};
    player.updateTouchAction = () => {};
    const el = fakeElement("div", { class: "nsh-v" });
    Object.assign(el, { _id: 6, _kind: "view", _events: new Set(), _frame: null });
    player.views.set(6, el);
    // A new `Link` with `hover:` and `focus:` classes, in the core's order:
    // its tracked states and events come before the props whose `href`
    // draws it as an `a`.
    player.op_ts([, 6, 2 | 4]);
    player.op_e([, 6, ["onPress"]]);
    player.op_vp([, 6, { role: "link", href: "/notes" }]);
    const link = player.view(6);
    assert.equal(link.localName, "a");
    // Listeners of its own, once each: the div's went with the div.
    assert.deepEqual(link.listeners.map(([type]) => type), ["pointerenter", "pointerleave", "focus", "blur"]);
    fire(link, "pointerenter", { pointerType: "mouse" });
    fire(link, "focus");
    fire(link, "pointerleave", { pointerType: "mouse" });
    fire(link, "blur");
    // Hovered, then focused too, then focused only, then neither.
    assert.deepEqual(reported, [[6, 2], [6, 6], [6, 4], [6, 0]]);
    assert.deepEqual(heard, [[6, "onFocus"], [6, "onBlur"]]);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a text drawn as a heading after its links keeps their hover", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { createElement: (tag) => fakeElement(tag) };
  try {
    const { player } = fakePlayer();
    const heard = [];
    player.event = (id, name) => heard.push([id, name]);
    player.mouseEvent = () => null;
    player.views = new Map();
    const el = fakeElement("div", { class: "nsh-v" });
    Object.assign(el, { _id: 8, _kind: "text" });
    player.views.set(8, el);
    // Its runs hold a link the mouse is reported for (`runs`); then a
    // `role="header"` draws it as an `h2`.
    player.installLinkHover(el);
    const heading = player.retag(el, "h2");
    const run = { _link: { node: 10, events: new Set(["onMouseEnter", "onMouseLeave"]) } };
    fire(heading, "pointerover", { pointerType: "mouse", target: run });
    fire(heading, "pointerleave", { pointerType: "mouse" });
    assert.deepEqual(heard, [[10, "onMouseEnter"], [10, "onMouseLeave"]]);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a tinted image clears its mask and follows its resize mode", async (t) => {
  const savedDocument = globalThis.document, savedSheet = globalThis.CSSStyleSheet;
  class Sheet {
    constructor() { this.cssRules = []; }
    insertRule(text) {
      this.cssRules.push({ text, style: {} });
      return this.cssRules.length - 1;
    }
    replaceSync(text) { this.text = text; }
  }
  globalThis.CSSStyleSheet = Sheet;
  globalThis.document = { adoptedStyleSheets: [], head: { append() {} } };
  const classList = (el, initial = "") => {
    const names = new Set(initial.split(/\s+/).filter(Boolean));
    Object.assign(el.classList, {
      add: (name) => names.add(name),
      remove: (name) => names.delete(name),
      contains: (name) => names.has(name),
      toggle(name, force) {
        if (force ?? !names.has(name)) names.add(name);
        else names.delete(name);
      },
    });
  };
  const imageView = (src, tintClass = null) => {
    const el = fakeElement("div");
    const img = fakeElement("img");
    classList(el, tintClass ?? "");
    classList(img);
    Object.assign(el, {
      _kind: "image", _img: img, _tint: "rgb(255, 0, 0)", _src: src, _tintClass: tintClass, _events: new Set(),
    });
    return el;
  };
  try {
    await t.test("removing the source removes the mask", () => {
      const { player } = fakePlayer();
      const el = imageView("https://example.test/icon.svg", "nsh-old-tint");
      player.views = new Map([[8, el]]);
      player.op_img([, 8, null, "contain", null, 0, 0, "", null]);
      assert.equal(el.classList.contains("nsh-old-tint"), false);
      assert.equal(el._tintClass, null);
    });
    await t.test("the same source follows a new resize mode", () => {
      const { player } = fakePlayer();
      const el = imageView(null);
      player.views = new Map([[8, el]]);
      player.setImageSource = () => {};
      const uri = "https://example.test/icon.svg";
      player.op_img([, 8, uri, "contain", null, 0, 0, "", null]);
      const contain = el._tintClass;
      assert.ok(contain);
      player.op_img([, 8, uri, "cover", null, 0, 0, "", null]);
      assert.notEqual(el._tintClass, contain);
    });
  } finally {
    globalThis.document = savedDocument;
    globalThis.CSSStyleSheet = savedSheet;
  }
});

test("a text drawn as a heading after its links keeps their focus", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { createElement: (tag) => fakeElement(tag) };
  try {
    const { player } = fakePlayer();
    const focused = [];
    player.linkFocus = (el, node) => focused.push([el, node]);
    player.views = new Map();
    const el = fakeElement("div", { class: "nsh-v" });
    Object.assign(el, { _id: 8, _kind: "text" });
    player.views.set(8, el);
    player.installLinkFocus(el);
    const heading = player.retag(el, "h2");
    const run = { _link: { node: 10, stop: true }, matches: () => true };
    fire(heading, "focusin", { target: run });
    fire(heading, "focusout", { target: run });
    assert.deepEqual(focused, [[heading, 10], [heading, null]]);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a click with a modifier key on a link is the browser's: the link takes no press", () => {
  inPage(() => {
    globalThis.document.elementFromPoint = () => null;
    const { player, sent } = dialogPlayer(false);
    player.editable = () => false;
    // A `Link` with an `href` (drawn as an `a`) and a pressable that is no link.
    const pressable = (id, link) => {
      const el = {
        _id: id,
        _events: new Set(["onPressIn", "onPress"]),
        _props: {},
        _tracked: 0,
        getBoundingClientRect: () => ({ left: 600, top: 300, right: 700, bottom: 340 }),
        closest: (selector) => (link && selector.split(", ").includes("a.nsh-v[href]") ? el : null),
      };
      return el;
    };
    const link = pressable(9, true);
    const button = pressable(10, false);
    /** What a click on `target` (in view `view`) sends, holding `keys`. */
    const click = (target, keys = {}, view = target) => {
      sent.length = 0;
      player.viewOf = () => view;
      player.ancestors = () => [view];
      const e = {
        pointerId: 1, pointerType: "mouse", button: 0, buttons: 1, clientX: 640, clientY: 320, target,
        metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, ...keys,
      };
      player.pointerDown(e);
      player.pointerUp({ ...e, buttons: 0 }, false);
      return sent.map(([name, payload]) => [name, payload?.modifiers?.platform]);
    };
    // A plain click presses the link: the app opens it.
    assert.deepEqual(click(link), [["onPressIn", false], ["onPress", false]]);
    // With Cmd, Ctrl, Shift or Alt the browser opens it (a new tab or
    // window, a download), as it does on a middle click: the link hears
    // nothing, so nothing opens it a second time.
    for (const key of ["metaKey", "ctrlKey", "shiftKey", "altKey"]) {
      assert.deepEqual(click(link, { [key]: true }), [], key);
    }
    assert.deepEqual(click(link, { button: 1 }), []);
    // A pressable that is no link still takes a press with a modifier, and
    // reports the key.
    assert.deepEqual(click(button, { metaKey: true }), [["onPressIn", true], ["onPress", true]]);
    // A link of text that goes somewhere is an `a` too (`fillRun`), in a
    // text that takes no presses of its own: the same.
    const text = { ...pressable(11, false), _events: new Set() };
    const textLink = {
      _link: { node: 12, events: new Set(["onPressIn", "onPress"]) },
      closest: (selector) => (selector.split(", ").includes("a.nsh-link[href]") ? textLink : null),
    };
    const pressed = [];
    const nshEvent = player.wasm.nsh_event;
    player.wasm.nsh_event = (id, ...rest) => {
      pressed.push(id);
      return nshEvent(id, ...rest);
    };
    // A plain click presses the link's node, through its text.
    assert.deepEqual(click(textLink, {}, text), [["onPressIn", false], ["onPress", false]]);
    assert.deepEqual(pressed, [12, 12]);
    for (const key of ["metaKey", "ctrlKey", "shiftKey", "altKey"]) {
      assert.deepEqual(click(textLink, { [key]: true }, text), [], key);
    }
    assert.deepEqual(click(textLink, { button: 1 }, text), []);
  });
});

/** A document whose elements keep what `replaceRuns` and `fillRun` give
 * them: tag, attributes, classes, children (strings for text). */
function runDocument(baseURI) {
  const element = (tag) => {
    const el = {
      localName: tag,
      style: {},
      childNodes: [],
      attributes: new Map(),
      classes: new Set(),
      setAttribute(name, value) { el.attributes.set(name, String(value)); },
      getAttribute: (name) => el.attributes.get(name) ?? null,
      removeAttribute(name) {
        el.attributes.delete(name);
        delete el.tabIndex;
      },
      append(...nodes) { el.childNodes.push(...nodes); },
      focus() { globalThis.document.activeElement = el; },
    };
    el.classList = {
      add: (name) => el.classes.add(name),
      contains: (name) => el.classes.has(name),
      toggle: (name, on) => (on ? el.classes.add(name) : el.classes.delete(name)),
    };
    Object.defineProperty(el, "className", { set(value) { el.classes = new Set(value.split(" ")); } });
    Object.defineProperty(el, "textContent", {
      get: () => el.childNodes.map((n) => (typeof n === "string" ? n : n.textContent)).join(""),
      set(value) { el.childNodes = [String(value)]; },
    });
    return el;
  };
  return { baseURI, createElement: element, createDocumentFragment: () => element("#fragment") };
}

test("a link of text that goes somewhere a browser opens is an a, any other a span", () => {
  const savedDocument = globalThis.document;
  globalThis.document = runDocument("https://site.test/app/n/1");
  try {
    const { player } = fakePlayer();
    player.siteBase = "https://site.test/app/";
    player.styleClass = () => null;
    player.lineBreaks = () => {};
    let hover = 0;
    player.installLinkHover = () => hover++;
    let inserted = null;
    const el = { _animation: {}, querySelectorAll: () => [], insertBefore: (frag) => { inserted = frag; }, addEventListener() {} };
    // One run, five links (`[node, events, stop, href?]`): to a page, to
    // nowhere, to an app's own route, watched for a hint only, and to a path.
    const text = "the guide this 42 hint about";
    const parts = [[0, 9, 0], [10, 14, 1], [15, 17, 2], [18, 22, 3], [23, 28, 4]];
    player.replaceRuns(el, 0, 0, [[0, 0, text, 0, 0, parts]], [null], null, [
      [10, ["onPressIn", "onPress"], 1, "https://example.com/guide"],
      [11, ["onPress"], 1],
      [12, ["onPress"], 1, "app:item/42"],
      [13, ["onMouseEnter", "onMouseLeave"], 0, "https://example.com/hint"],
      [14, ["onPress"], 1, "/docs/about"],
    ]);
    const [run] = inserted.childNodes;
    assert.equal(run.textContent, text, "the run's characters, in their order");
    const links = run.childNodes.filter((n) => typeof n !== "string");
    const drawn = links.map((l) => [l.localName, l.textContent, l.getAttribute("href"), l.classes.has("nsh-link"), l._link.node]);
    assert.deepEqual(drawn, [
      ["a", "the guide", "https://example.com/guide", true, 10],
      ["span", "this", null, true, 11],
      ["span", "42", null, true, 12],
      // No presses: no link of the browser's, whatever its `href`.
      ["span", "hint", null, false, 13],
      // A path of the app's, under the site's base as a `Link`'s.
      ["a", "about", "https://site.test/docs/about", true, 14],
    ]);
    // A drag selects its characters.
    for (const a of links.filter((l) => l.localName === "a")) assert.equal(a.draggable, false);
    // Links that take presses are read as links; the hinted one is text.
    assert.deepEqual(links.map((l) => l.getAttribute("role")), [null, "link", "link", null, null]);
    assert.equal(hover, 1, "the hinted link hears the mouse");
  } finally {
    globalThis.document = savedDocument;
  }
});

/** Text view `el` as `replaceRuns` reads and fills it, with the runs it
 * was given last (`inserted`) and the listeners it was given. */
function runText(props = {}) {
  const text = {
    _id: 5,
    _animation: {},
    _props: props,
    listeners: {},
    inserted: null,
    // The runs it had go as the new ones come (`inserted`).
    querySelectorAll: () => [],
    insertBefore(frag) { text.inserted = frag; },
    contains: (node) => (text.inserted?.childNodes ?? []).some((run) => run.childNodes.includes(node)),
    addEventListener(type, f) { text.listeners[type] = f; },
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
  };
  return text;
}

/** The elements of the links in the runs of text `el`, in text order. */
const linkParts = (el) => el.inserted.childNodes.flatMap((run) => run.childNodes.filter((n) => typeof n !== "string"));

test("links of text are stops of Tab after their text, a link over two lines once", () => {
  const savedDocument = globalThis.document;
  globalThis.document = runDocument("https://site.test/app/");
  try {
    const { player } = fakePlayer();
    player.styleClass = () => null;
    player.lineBreaks = () => {};
    player.installLinkHover = () => {};
    const el = runText();
    // Two runs (lines): link 10 goes to a page over both, 11 goes nowhere,
    // 12 is `focusable={false}`, 13 a hint's only (no presses).
    const draw = (props) => {
      el._props = props;
      player.replaceRuns(el, 0, 0, [
        [0, 0, "see the guide", 0, 0, [[4, 13, 0]]],
        [0, 20, "book and notes off hint", 0, 14, [[0, 4, 0], [9, 14, 1], [15, 18, 2], [19, 23, 3]]],
      ], [null], null, [
        [10, ["onPress"], 1, "https://example.com/guide"],
        [11, ["onPress"], 1],
        [12, ["onPress"], 0],
        [13, ["onMouseEnter", "onMouseLeave"], 0],
      ]);
      return linkParts(el).map((l) => [l.textContent, l.localName, l.tabIndex]);
    };
    assert.deepEqual(draw({}), [
      // The first element of a link is its stop; an `a` after it is not one.
      ["the guide", "a", 0],
      ["book", "a", -1],
      ["notes", "span", 0],
      ["off", "span", undefined],
      ["hint", "span", undefined],
    ]);
    assert.ok(el.listeners.focusin && el.listeners.focusout, "the text follows its links' focus");
    // A disabled text's links are no stops.
    assert.deepEqual(draw({ disabled: true }).map((l) => l[2]), [-1, -1, undefined, undefined, undefined]);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("the keyboard focus on a link of text is its focus, and stays as the text is drawn again", () => {
  const savedDocument = globalThis.document;
  globalThis.document = runDocument("https://site.test/app/");
  try {
    const { player, sent } = fakePlayer();
    player.styleClass = () => null;
    player.lineBreaks = () => {};
    player.installLinkHover = () => {};
    const states = [];
    player.call = (f) => f({ ...player.wasm, nsh_states: (id, s) => states.push([id, s]) });
    const el = runText();
    const draw = (links) =>
      player.replaceRuns(el, 0, 0, [[0, 0, "the guide and notes", 0, 0, [[4, 9, 0], [14, 19, 1]]]], [null], null, links);
    const both = [[10, ["onPress"], 1, "https://example.com/guide"], [11, ["onPress"], 1]];
    draw(both);
    let [guide, notes] = linkParts(el);
    const focus = (part, visible) => {
      part.matches = (selector) => selector === ":focus-visible" && visible;
      document.activeElement = part;
      el.listeners.focusin({ target: part });
    };
    const blur = (part) => {
      document.activeElement = null;
      el.listeners.focusout({ target: part });
    };
    // A click focuses no link: it presses.
    focus(guide, false);
    blur(guide);
    assert.deepEqual(states, []);
    // Tab to the guide, then to the notes: `focus:` and the events move.
    focus(guide, true);
    assert.ok(guide.classes.has("nsh-link-focus"), "the ring shows");
    blur(guide);
    focus(notes, true);
    assert.ok(!guide.classes.has("nsh-link-focus") && notes.classes.has("nsh-link-focus"));
    assert.deepEqual(states, [[10, 4], [10, 0], [11, 4]]);
    const focusEvents = () => sent.filter(([name]) => name === "onFocus" || name === "onBlur").map(([name]) => name);
    assert.deepEqual(focusEvents(), ["onFocus", "onBlur", "onFocus"]);
    // Drawn again (a `focus:` style): the notes' new element has the focus
    // and the ring, with no blur or focus between.
    draw(both);
    [guide, notes] = linkParts(el);
    assert.equal(document.activeElement, notes);
    assert.ok(notes.classes.has("nsh-link-focus"));
    assert.deepEqual(states, [[10, 4], [10, 0], [11, 4]]);
    // The notes are no stop any more: the focus leaves them.
    draw([both[0], [11, ["onPress"], 0]]);
    assert.deepEqual(states.at(-1), [11, 0]);
    assert.deepEqual(focusEvents(), ["onFocus", "onBlur", "onFocus", "onBlur"]);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("Return and Space press the link of text the focus is on", () => {
  const { player, sent } = fakePlayer();
  player.wasm.nsh_key = () => -1;
  player.modifiersChanged = () => {};
  player.takesKeys = () => true;
  player.selectionKey = () => false;
  player.scrollKey = () => false;
  player.back = () => false;
  player.ancestors = () => [];
  player.root = { contains: () => true };
  const text = { _id: 5, _props: {}, getBoundingClientRect: () => ({ left: 0, top: 0 }) };
  const part = (stop, tabIndex) => ({
    _link: { node: 10, events: new Set(["onPress"]), stop },
    tabIndex,
    parentNode: text,
    closest: () => null,
  });
  const key = (focus, e) => {
    globalThis.document = { activeElement: focus };
    player.keyDown({ composedPath: () => [], preventDefault() {}, stopPropagation() {}, ...e });
    if (e.key === " ") player.keyUp({ key: " " });
    delete globalThis.document;
  };
  const presses = () => sent.filter(([name]) => name === "onPress").length;
  key(part(true, 0), { key: "Enter" });
  key(part(true, 0), { key: " " });
  assert.equal(presses(), 2);
  // A link that is no stop (or the second line of one) takes no keys.
  key(part(false, -1), { key: "Enter" });
  key(part(true, -1), { key: "Enter" });
  assert.equal(presses(), 2);
});

test("focus() on a link of text focuses its stop", () => {
  const { player } = fakePlayer();
  const focused = [];
  const part = (node, tabIndex) => ({
    _link: { node },
    tabIndex,
    focus(options) { focused.push([node, options, player.linkFocusCall]); },
  });
  player.root = { querySelectorAll: () => [part(10, -1), part(11, 0), part(10, 0)] };
  player.views = new Map();
  globalThis.document = { activeElement: null };
  try {
    player.op_cmd(["cmd", 10, "focus"]);
  } finally {
    delete globalThis.document;
  }
  assert.deepEqual(focused, [[10, { focusVisible: true, preventScroll: true }, true]]);
  assert.equal(player.linkFocusCall, false);
});

test("a link of text is an a for web pages, paths of the site, mail and phone", () => {
  const savedDocument = globalThis.document;
  globalThis.document = { baseURI: "https://page.test/app/n/1" };
  try {
    const { player } = fakePlayer();
    player.siteBase = "https://site.test/app/";
    const address = (href) => player.textLinkAddress(href);
    assert.equal(address("https://example.com/a?b=1#c"), "https://example.com/a?b=1#c");
    assert.equal(address("http://example.com/"), "http://example.com/");
    assert.equal(address(" https://example.com/b "), "https://example.com/b", "as the browser reads an href");
    assert.equal(address("//cdn.test/x"), "https://cdn.test/x");
    assert.equal(address("/docs/about"), "https://site.test/docs/about");
    assert.equal(address("notes/1"), "https://site.test/app/notes/1");
    assert.equal(address("mailto:me@example.com"), "mailto:me@example.com");
    assert.equal(address("tel:+15550100"), "tel:+15550100");
    // A heading of the text's own document, the app's own routes, scripts
    // and data: spans, the app's to route.
    for (const href of ["#notes", "app:item/42", "myapp://open", "javascript:alert(1)", "JavaScript:alert(1)",
      "data:text/html,x", "file:///etc/hosts", undefined, null]) {
      assert.equal(address(href), null, String(href));
    }
    // Without a site base the page's own base resolves it, and the `href`
    // is kept as written, as a `Link`'s.
    player.siteBase = null;
    assert.equal(address("/docs/about"), "/docs/about");
    assert.equal(address("app:item/42"), null);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a link of text has the browser's menu unless its text shows one", () => {
  const { player } = fakePlayer();
  const handled = [];
  player.event = (id, name) => handled.push([id, name]);
  player.point = () => [0, 0];
  player.mousePoint = () => [5, 5];
  const text = {
    _id: 8,
    _events: new Set(),
    localName: "div",
    hasAttribute: () => false,
    matches: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 100, bottom: 20 }),
  };
  const page = { ...text, _id: 2, _events: new Set(["onContextMenu"]) };
  player.viewOf = () => text;
  player.ancestors = () => [text, page];
  const link = { closest: (selector) => (selector === "a.nsh-link[href]" ? link : null) };
  const plain = { closest: () => null };
  const menu = (target) => {
    handled.length = 0;
    let prevented = false;
    const shown = player.contextMenu({ target, button: 2, pointerType: "mouse", clientX: 5, clientY: 5,
      preventDefault: () => { prevented = true; } });
    return [shown, prevented, handled.map(([id]) => id)];
  };
  // On the link: the browser's (open in a new tab, copy the link).
  assert.deepEqual(menu(link), [true, false, []]);
  // Elsewhere in the text: the page's own menu.
  assert.deepEqual(menu(plain), [true, true, [2]]);
  // A text with a menu of its own shows it on its links too.
  text._events = new Set(["onContextMenu"]);
  assert.deepEqual(menu(link), [true, true, [8]]);
});

test("a ContextMenu's trigger takes the menu of a link inside it; a plain view's or page's leaves it to the browser", () => {
  const { player } = fakePlayer();
  const node = (id, localName, props) => ({
    _id: id,
    _events: new Set(),
    _props: props,
    localName,
    hasAttribute: (name) => localName === "a" && name === "href",
    matches: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 100, bottom: 20 }),
  });
  const listening = (el) => (el._events.add("onContextMenu"), el);
  player.point = () => [0, 0];
  player.mousePoint = () => [5, 5];
  const handled = [];
  player.event = (id) => handled.push(id);
  const menu = (target, ancestors) => {
    handled.length = 0;
    player.viewOf = () => ancestors[0];
    player.ancestors = () => ancestors;
    let prevented = false;
    const shown = player.contextMenu({ target, button: 2, pointerType: "mouse", clientX: 5, clientY: 5,
      preventDefault: () => { prevented = true; } });
    return [shown, prevented, [...handled]];
  };
  const text = node(8, "span");
  const link = node(6, "a");
  const trigger = listening(node(4, "div", { contextMenuTrigger: true }));
  const page = listening(node(2, "div"));
  const textLink = { closest: (selector) => (selector === "a.nsh-link[href]" ? textLink : null) };
  // A `Link` that is the trigger: its own menu.
  const linkTrigger = listening(node(6, "a", { contextMenuTrigger: true }));
  assert.deepEqual(menu(text, [text, linkTrigger, page]), [true, true, [6]]);
  // A `Link` inside a trigger, and a link of a text inside one: the trigger's.
  assert.deepEqual(menu(text, [text, link, trigger, page]), [true, true, [4]]);
  assert.deepEqual(menu(textLink, [text, trigger, page]), [true, true, [4]]);
  // No menu around the link: the browser's.
  assert.deepEqual(menu(text, [text, link]), [true, false, []]);
  // A page's menu (a plain view listening) leaves links to the browser.
  assert.deepEqual(menu(text, [text, link, page]), [true, false, []]);
  assert.deepEqual(menu(textLink, [text, page]), [true, false, []]);
  // A trigger whose mark is off (a disabled `ContextMenu`) is a plain view.
  const off = listening(node(4, "div", { contextMenuTrigger: false }));
  assert.deepEqual(menu(text, [text, link, off]), [true, false, []]);
});

test("Shift+F10 and the Menu key on a focused link inside a ContextMenu's trigger open the trigger's menu", () => {
  const { player } = fakePlayer();
  const savedStyle = globalThis.getComputedStyle;
  globalThis.getComputedStyle = () => ({ direction: "ltr" });
  try {
    const link = {
      _id: 6,
      _events: new Set(),
      localName: "a",
      hasAttribute: (name) => name === "href",
      matches: () => false,
      closest: () => null,
    };
    const trigger = {
      _id: 4,
      _events: new Set(["onContextMenu"]),
      _props: { contextMenuTrigger: true },
      localName: "div",
      hasAttribute: () => false,
      matches: () => false,
      getBoundingClientRect: () => ({ left: 10, top: 0, right: 110, bottom: 20 }),
    };
    player.viewOf = () => link;
    player.ancestors = () => [link, trigger];
    player.point = (at) => [at.clientX, at.clientY];
    player.cssZoom = () => 1;
    player.modifiersChanged = () => {};
    player.takesKeys = () => true;
    player.focusedLinkPress = () => null;
    player.shortcut = () => -1;
    player.typedKey = () => false;
    player.root = { contains: () => true };
    const opened = [];
    player.event = (id, name, payload) => opened.push([id, name, payload.pointerType, payload.position]);
    for (const key of [{ key: "F10", shiftKey: true }, { key: "ContextMenu" }]) {
      globalThis.document = { activeElement: link };
      let prevented = false;
      player.keyDown({ target: link, composedPath: () => [], preventDefault: () => { prevented = true; }, stopPropagation() {}, ...key });
      delete globalThis.document;
      assert.ok(prevented, key.key);
    }
    // No pointer: placed at the trigger's bottom-start corner.
    assert.deepEqual(opened, [
      [4, "onContextMenu", null, { x: 0, y: 20 }],
      [4, "onContextMenu", null, { x: 0, y: 20 }],
    ]);
  } finally {
    globalThis.getComputedStyle = savedStyle;
  }
});

test("a web view's relative URL is the site's where the page names its base", () => {
  const savedLocation = globalThis.location;
  // Opened at one of the app's routes, below the site's base.
  globalThis.location = { href: "https://a.test/apps/x/a/b", origin: "https://a.test" };
  try {
    const { player } = fakePlayer();
    const frame = fakeElement("iframe");
    const el = { _id: 8, _frameEl: frame, _events: new Set() };
    player.view = () => el;
    const load = (url) => {
      el._web = null;
      player.op_web(["web", 8, url, null, null, null, null, true, true]);
      return frame.src;
    };
    player.siteBase = "https://a.test/apps/x/";
    assert.equal(load("help/index.html"), "https://a.test/apps/x/help/index.html");
    assert.equal(load("https://b.test/doc"), "https://b.test/doc");
    // Without a site base the page's own base resolves it, as it does a link's.
    player.siteBase = null;
    assert.equal(load("help/index.html"), "help/index.html");
    assert.equal(el._webUrl, "help/index.html");
  } finally {
    if (savedLocation === undefined) delete globalThis.location;
    else globalThis.location = savedLocation;
  }
});

test("window blur resets hoverButtons and cancels all active pointers", () => {
  const windowListeners = new Map();
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  const noop = () => {};
  globalThis.window = {
    addEventListener: (type, fn) => windowListeners.set(type, fn),
  };
  globalThis.document = {
    addEventListener: noop,
    createElement: (tag) => fakeElement(tag),
  };
  try {
    const { player } = fakePlayer();
    player.root = fakeElement("div");
    player.installFileDrop = noop;
    player.installInput();
    const canceled = [];
    const p1 = { scrolls: { active: true } };
    const p2 = { scrolls: null };
    player.hoverButtons = 1;
    player.pointers = new Map([[11, p1], [12, p2]]);
    player.pointerUp = (e, cancel) => {
      canceled.push([e.pointerId, e.buttons, cancel]);
      player.pointers.delete(e.pointerId);
    };
    const onBlur = windowListeners.get("blur");
    assert.equal(typeof onBlur, "function", "registers window blur listener");
    onBlur();
    assert.equal(player.hoverButtons, 0);
    assert.equal(p1.scrolls, null);
    assert.deepEqual(canceled, [[11, 0, true], [12, 0, true]]);
    assert.equal(player.pointers.size, 0);
  } finally {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

test("window blur lets go of a Space press on a focused control", () => {
  const windowListeners = new Map();
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  const noop = () => {};
  globalThis.window = {
    addEventListener: (type, fn) => windowListeners.set(type, fn),
  };
  globalThis.document = {
    addEventListener: noop,
    createElement: (tag) => fakeElement(tag),
  };
  try {
    const { player } = fakePlayer();
    player.root = fakeElement("div");
    player.installFileDrop = noop;
    player.installInput();
    // Space went down on the focused view and the page never sees its keyup:
    // no `onPress`, and the long-press timer goes with `pressOut`.
    const view = { _id: 7 };
    const outs = [];
    const states = [];
    player.pointers = new Map();
    player.keyPress = { press: view, states: [view] };
    player.pressOut = (p, inside) => outs.push([p.press, inside]);
    player.setState = (v, bit, on) => states.push([v, bit, on]);
    const onBlur = windowListeners.get("blur");
    assert.equal(typeof onBlur, "function", "registers window blur listener");
    onBlur();
    assert.deepEqual(outs, [[view, false]], "the press ends outside once");
    assert.deepEqual(states, [[view, 1, false]], "the PRESSED state clears");
    assert.equal(player.keyPress, null, "no press stays pending");
    // The keyup that never came reports nothing more afterwards.
    player.modifiersChanged = noop;
    player.takesKeys = () => false;
    player.keyUp({ key: " " });
    assert.deepEqual(outs, [[view, false]], "the lost keyup does not press out again");
    assert.deepEqual(states, [[view, 1, false]]);
  } finally {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

test("point, corner, wheel, context menu, pinch, and scrollbar drag undo ancestor CSS zoom", () => {
  const savedStyle = globalThis.getComputedStyle;
  const styles = new Map();
  globalThis.getComputedStyle = (node) => ({ transform: "none", zoom: "1", ...styles.get(node) });
  try {
    const { player, sent } = fakePlayer();
    const host = { parentElement: null };
    const root = {
      parentElement: host,
      getBoundingClientRect: () => ({ left: 30, top: 15 }),
    };
    styles.set(host, { zoom: "1.5" });
    styles.set(root, { zoom: "1" });
    player.root = root;

    // Fallback path when currentCSSZoom is absent: multiplies ancestor computed zoom.
    assert.equal(player.cssZoom(root), 1.5);
    assert.deepEqual(player.point({ clientX: 180, clientY: 90, target: root }, null), [100, 50]);

    // Fast path when currentCSSZoom is present.
    const view = {
      _id: 9,
      parentNode: root,
      parentElement: root,
      currentCSSZoom: 1.5,
      _events: new Set(["onWheel", "onContextMenu", "onPinch"]),
      getBoundingClientRect: () => ({ left: 60, top: 45, right: 360, bottom: 195 }),
      matches: () => false,
    };
    styles.set(view, { width: "200px", height: "100px" });
    root.currentCSSZoom = 1.5;
    assert.deepEqual(player.corner(view, null), [20, 20]);
    assert.deepEqual(player.point({ clientX: 210, clientY: 120, target: view }, null), [120, 70]);

    // Wheel local position and pagePosition both report logical points.
    player.viewOf = () => view;
    player.ancestors = () => [view];
    player.wheelTracked = new Set([9]);
    player.size = [800, 600];
    player.wheelEvent({
      target: view,
      clientX: 210,
      clientY: 120,
      deltaX: 0,
      deltaY: 40,
      deltaMode: 0,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      metaKey: false,
    });
    assert.deepEqual(sent.at(-1)[1].position, { x: 100, y: 50 });
    assert.deepEqual(sent.at(-1)[1].pagePosition, { x: 120, y: 70 });

    // Context menu local position and pagePosition both report logical points.
    const menuEvent = {
      target: view,
      clientX: 210,
      clientY: 120,
      button: 2,
      pointerType: "mouse",
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      metaKey: false,
      preventDefault() {},
    };
    player.contextMenu(menuEvent);
    assert.deepEqual(sent.at(-1)[1].position, { x: 100, y: 50 });
    assert.deepEqual(sent.at(-1)[1].pagePosition, { x: 120, y: 70 });

    // Pinch local position and pagePosition both report logical points.
    view.isConnected = true;
    player.pinchEvent(
      {
        target: view,
        clientX: 210,
        clientY: 120,
        scale: 1.2,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
        preventDefault() {},
      },
      0,
    );
    assert.deepEqual(sent.at(-1)[1].position, { x: 100, y: 50 });
    assert.deepEqual(sent.at(-1)[1].pagePosition, { x: 120, y: 70 });

    // mousePoint and mouseEvent fallback both undo ancestor CSS zoom.
    assert.deepEqual(player.mousePoint(view, { clientX: 210, clientY: 120 }), [100, 50]);
    styles.set(view, { scale: "0", width: "200px", height: "100px" });
    const mousePayload = player.mouseEvent(
      view,
      { clientX: 210, clientY: 120, buttons: 0, pointerType: "mouse" },
      true,
    );
    assert.deepEqual(mousePayload.position, { x: 100, y: 50 });
    assert.deepEqual(mousePayload.pagePosition, { x: 120, y: 70 });
    player.contextMenu(menuEvent);
    assert.deepEqual(sent.at(-1)[1].position, mousePayload.position);
    assert.deepEqual(sent.at(-1)[1].pagePosition, mousePayload.pagePosition);

    // Scrollbar hit-testing and drag divide viewport coordinates by CSS zoom.
    const scroll = {
      _horizontal: false,
      clientWidth: 200,
      clientHeight: 100,
      scrollTop: 0,
      currentCSSZoom: 1.5,
      getBoundingClientRect: () => ({ left: 60, top: 45 }),
    };
    player.barShown = () => true;
    player.barThumb = () => [10, 40, 60, 300];
    player.barEdge = () => 200;
    // Viewport x = 60 + 195 * 1.5 = 352.5 (logical 195, inside right edge grab zone),
    // y = 45 + 25 * 1.5 = 82.5 (logical 25, inside thumb [10, 50]).
    assert.equal(player.barHit(scroll, { clientX: 352.5, clientY: 82.5 }), true);
    // Unscaled logical y = 25 would look like 25/1.5 = 16.6 if not zoomed; check outside at logical 60.
    assert.equal(player.barHit(scroll, { clientX: 352.5, clientY: 45 + 60 * 1.5 }), false);
    player.dragBar({ scroll, start: 82.5, offset: 0 }, { clientY: 82.5 + 30 });
    // 30 viewport px / 1.5 = 20 logical px; 20 * (300 / 60) = 100 logical scroll offset.
    assert.equal(scroll.scrollTop, 100);
  } finally {
    if (savedStyle === undefined) delete globalThis.getComputedStyle;
    else globalThis.getComputedStyle = savedStyle;
  }
});

test("after a two-finger transform gesture ends, the remaining finger reports its touch moves and end", () => {
  const { player, sent } = fakePlayer();
  player.root = { getBoundingClientRect: () => ({ left: 0, top: 0 }) };
  player.ancestors = () => [];
  player.stopZoom = () => {};
  const phases = [];
  const states = [];
  const pans = [];
  const scrolls = [];
  const view = (id, events = [], props = {}) => ({
    _id: id,
    _events: new Set(events),
    _props: props,
    _tracked: 1,
    _states: 1,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 100, bottom: 100 }),
  });
  const press = view(3, ["onPressIn", "onPressOut", "onPress"]);
  const state = view(4);
  const pan = view(5, [], { panActivation: [20, null, null, null, null, null] });
  const scroll = { _id: 6, _kind: "scroll", _events: new Set(), _behavior: {}, scrollLeft: 0, scrollTop: 0 };
  player.wasm.nsh_pan = (...args) => (pans.push(args), -1);
  player.wasm.nsh_states = (id, next) => (states.push([id, next]), -1);
  player.wasm.nsh_scroll_ended = () => -1;
  player.event = (id, name) => sent.push([name, id]);
  player.scrollEvent = (el, name) => scrolls.push([el._id, name]);
  const a = { touchPath: [1], states: [], x: 0, y: 0 };
  const b = {
    touchPath: [2], states: [state], x: 10, y: 0, startX: 10, startY: 0,
    layer: null, t: 0, vx: 0, vy: 0, pointerType: "touch", pressure: 0.5, tiltX: 0, tiltY: 0,
    press, longPress: press, pressed: true,
    pan: null, pans: [{ el: pan, scrolls: [scroll] }], scroll, scrolls: [scroll],
    zoom: scroll, pinch: pan, gate: pan, gateScrolls: [scroll], gateState: 0, mode: null,
  };
  player.pointers = new Map([[1, a], [2, b]]);
  player.twoFinger = { el: { _gestures: {} } };
  player.touchEvent = (phase, id) => phases.push([phase, id]);
  player.pointerUp({ pointerId: 1, pointerType: "touch" }, false);
  player.pointerMove({ pointerId: 2, pointerType: "touch", clientX: 80, clientY: 60, preventDefault() {} });
  player.pointerUp({ pointerId: 2, pointerType: "touch" }, false);
  assert.deepEqual(phases, [[2, 1], [1, 2], [2, 2]]);
  assert.equal(player.twoFinger, null);
  assert.equal(player.pointers.size, 0);
  assert.deepEqual(states, [[4, 0]], "the remaining finger's pressed state clears");
  assert.deepEqual(sent, [], "the remaining finger presses nothing");
  assert.deepEqual(pans, [], "the remaining finger starts no pan");
  assert.deepEqual(scrolls, [], "the remaining finger starts no scroll");
});

test("after a two-finger pinch zoom ends, the remaining finger reports its touch moves and end", () => {
  const { player, sent } = fakePlayer();
  player.root = { getBoundingClientRect: () => ({ left: 0, top: 0 }) };
  player.ancestors = () => [];
  player.stopZoom = () => {};
  const phases = [];
  const states = [];
  const pans = [];
  const scrolls = [];
  const zoomEnds = [];
  const view = (id, events = [], props = {}) => ({
    _id: id,
    _events: new Set(events),
    _props: props,
    _tracked: 1,
    _states: 1,
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 100, bottom: 100 }),
  });
  const press = view(3, ["onPressIn", "onPressOut", "onPress"]);
  const state = view(4);
  const pan = view(5, [], { panActivation: [20, null, null, null, null, null] });
  const scroll = { _id: 6, _kind: "scroll", _events: new Set(), _behavior: {}, scrollLeft: 0, scrollTop: 0 };
  const zoom = { _id: 7, clientWidth: 200, clientHeight: 100 };
  player.wasm.nsh_pan = (...args) => (pans.push(args), -1);
  player.wasm.nsh_states = (id, next) => (states.push([id, next]), -1);
  player.wasm.nsh_scroll_ended = () => -1;
  player.event = (id, name) => sent.push([name, id]);
  player.scrollEvent = (el, name) => scrolls.push([el._id, name]);
  player.zoomEnded = (el, fx, fy) => zoomEnds.push([el, fx, fy]);
  const a = { touchPath: [1], states: [], x: 0, y: 0 };
  const b = {
    touchPath: [2], states: [state], x: 10, y: 0, startX: 10, startY: 0,
    layer: null, t: 0, vx: 0, vy: 0, pointerType: "touch", pressure: 0.5, tiltX: 0, tiltY: 0,
    press, longPress: press, pressed: true,
    pan: null, pans: [{ el: pan, scrolls: [scroll] }], scroll, scrolls: [scroll],
    zoom: scroll, pinch: pan, gate: pan, gateScrolls: [scroll], gateState: 0, mode: null,
  };
  player.pointers = new Map([[1, a], [2, b]]);
  player.twoFinger = { zoom };
  player.touchEvent = (phase, id) => phases.push([phase, id]);
  player.pointerUp({ pointerId: 1, pointerType: "touch" }, false);
  player.pointerMove({ pointerId: 2, pointerType: "touch", clientX: 80, clientY: 60, preventDefault() {} });
  player.pointerUp({ pointerId: 2, pointerType: "touch" }, false);
  assert.deepEqual(phases, [[2, 1], [1, 2], [2, 2]]);
  assert.deepEqual(zoomEnds, [[zoom, 100, 50]]);
  assert.equal(player.twoFinger, null);
  assert.equal(player.pointers.size, 0);
  assert.deepEqual(states, [[4, 0]], "the remaining finger's pressed state clears");
  assert.deepEqual(sent, [], "the remaining finger presses nothing");
  assert.deepEqual(pans, [], "the remaining finger starts no pan");
  assert.deepEqual(scrolls, [], "the remaining finger starts no scroll");
});


test("a registered native component fills its view, takes props and commands and emits events", () => {
  const log = [];
  let made;
  const { player, sent } = fakePlayer();
  player.registerComponent("lb.livePlayer", (ctx) => {
    made = ctx;
    log.push(["made"]);
    return {
      element: { classList: { add: (c) => log.push(["class", c]) }, remove: () => log.push(["removed"]) },
      setProp: (name, value) => log.push(["prop", name, value]),
      command: (name, args) => {
        log.push(["command", name, args]);
        ctx.emit("state", { playing: true });
        ctx.setSize(320, 180);
      },
      destroy: () => log.push(["destroyed"]),
    };
  });
  const sizes = [];
  player.wasm.nsh_component_size = (id, w, h) => { sizes.push([id, w, h]); return -1; };
  const children = [];
  const el = { _id: 7, append: (child) => children.push(child) };
  player.view = (id) => (id === 7 ? el : null);

  player.op_comp(["comp", 7, "lb.livePlayer"]);
  assert.equal(children.length, 1);
  player.op_cprops(["cprops", 7, [["flvUrl", "https://cdn.test/a.flv"], ["muted"]]]);
  player.op_cmd(["cmd", 7, "native", "play", { at: 3 }]);
  assert.deepEqual(log, [
    ["made"],
    ["class", "nsh-fill"],
    ["prop", "flvUrl", "https://cdn.test/a.flv"],
    ["prop", "muted", undefined],
    ["command", "play", { at: 3 }],
  ]);
  assert.deepEqual(sent, [["onNativeEvent", { name: "state", data: { playing: true } }]]);
  assert.deepEqual(sizes, [[7, 320, 180]]);

  // The view going (`op_d`) or the app stopping takes it down; it emits
  // no more.
  log.length = 0;
  player.dropComponent(el);
  assert.deepEqual(log, [["destroyed"], ["removed"]]);
  assert.equal(el._component, null);
  assert.equal(player.componentViews.size, 0);
  made.emit("state", { playing: false });
  made.setSize(1, 1);
  assert.equal(sent.length, 1);
  assert.equal(sizes.length, 1);
});

test("a native component the page did not register leaves its view empty, said once", () => {
  const logs = [];
  const { player } = fakePlayer({ onLog: (level, m) => logs.push([level, m]) });
  const el = { _id: 3, append: () => assert.fail("nothing is mounted") };
  player.view = () => el;
  const warn = console.warn;
  console.warn = () => {};
  try {
    player.op_comp(["comp", 3, "lb.unknown"]);
    player.op_comp(["comp", 3, "lb.unknown"]);
    // Inherited object keys are no components.
    player.op_comp(["comp", 3, "toString"]);
  } finally {
    console.warn = warn;
  }
  assert.equal(logs.length, 2);
  assert.match(logs[0][1], /lb\.unknown/);
});

test("a gesture resumes the audio context again after the browser interrupted it", async (t) => {
  const savedWindow = globalThis.window;
  t.after(() => {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
  });
  globalThis.window = new EventTarget();
  let resumes = 0;
  globalThis.window.AudioContext = class extends EventTarget {
    state = "suspended";
    resume() {
      resumes++;
      this.state = "running";
      this.dispatchEvent(new Event("statechange"));
      return Promise.resolve();
    }
  };
  const { player } = fakePlayer();
  const ctx = player.audioContext();
  const click = () => globalThis.window.dispatchEvent(new Event("click"));
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

  click();
  await settle();
  assert.equal(ctx.state, "running");
  assert.equal(resumes, 1);

  // A gesture while the context runs does not resume it again.
  click();
  await settle();
  assert.equal(resumes, 1);

  // Safari interrupts a running context for a call, Siri or a locked screen.
  ctx.state = "interrupted";
  ctx.dispatchEvent(new Event("statechange"));
  click();
  await settle();
  assert.equal(ctx.state, "running");
  assert.equal(resumes, 2);

  // Disposing leaves no gesture listener of the context on the window.
  player.audioDispose();
  click();
  await settle();
  assert.equal(resumes, 2);
});

test("registering replaces a component of that name and refuses NSH's own names", () => {
  const made = [];
  const { player } = fakePlayer();
  const el = { _id: 4, append() {} };
  player.view = () => el;
  const component = (tag) => () => {
    made.push(tag);
    return { element: { classList: { add() {} } }, setProp() {} };
  };
  player.registerComponent("embed.map", component("first"));
  player.registerComponent("embed.map", component("second"));
  player.op_comp(["comp", 4, "embed.map"]);
  assert.deepEqual(made, ["second"]);
  // `nsh/` names are NSH's own: a page cannot supply them.
  assert.throws(() => player.registerComponent("nsh/mobile.tabBar", () => ({})), /cannot register/);
  assert.throws(() => player.registerComponent("embed.map", null), /not a function/);
});

test("a native component's input takes a mouse click", () => {
  const { player } = fakePlayer();
  const root = { _id: 1, parentNode: null };
  const view = { _id: 4, _component: {}, parentNode: root };
  const input = { parentNode: view };
  const plain = { _id: 5, parentNode: root };
  player.root = root;
  globalThis.document = { activeElement: null, hasFocus: () => true };
  let prevented = 0;
  const event = (target) => ({ target, button: 0, detail: 1, preventDefault: () => prevented++ });
  try {
    player.mouseDown(event(input));
    assert.equal(prevented, 0);
    player.mouseDown(event(plain));
    assert.equal(prevented, 1);
  } finally {
    delete globalThis.document;
  }
});

test("a native component's input takes editing keys", () => {
  const { player } = keyPlayer();
  const view = keyFocus(player);
  view._component = {};
  const input = {
    tagName: "INPUT",
    parentNode: view,
    closest: () => null,
    matches: (selector) => selector === "input, textarea, select",
    classList: { contains: () => false },
  };
  player.root.contains = (el) => el === view || el === input;
  globalThis.document.activeElement = input;
  const keys = [];
  player.wasm.nsh_key = (...args) => {
    keys.push(args);
    return -1;
  };
  let scrolled = 0;
  player.scrollKey = () => {
    scrolled++;
    return true;
  };
  try {
    player.keyDown(keyEvent({ key: "j", code: "KeyJ", preventDefault() {}, stopPropagation() {} }));
    assert.equal(keys.length, 1);
    assert.equal(keys[0][2] & 1, 1);
    player.keyDown(keyEvent({ key: " ", code: "Space", preventDefault() {}, stopPropagation() {} }));
    assert.equal(scrolled, 0);
  } finally {
    delete globalThis.document;
  }
});

test("a player opened at 1.5× keeps that rate when its source loads", (t) => {
  const original = globalThis.Audio;
  t.after(() => { globalThis.Audio = original; });
  // As in a browser, loading a source resets the rate to the default one.
  globalThis.Audio = class {
    playbackRate = 1;
    defaultPlaybackRate = 1;
    set src(_) { this.playbackRate = this.defaultPlaybackRate; }
    addEventListener() {}
    getAttribute() { return "sound.mp3"; }
    play() { return Promise.resolve(); }
  };
  const { player } = fakePlayer();
  player.audioEvent = () => {};
  player.playerOpen(1, "sound.mp3", { volume: 1, rate: 1.5, loop: false });
  player.playerResume(1);
  assert.equal(player.audioState().players.get(1).el.playbackRate, 1.5);
});

test("a source that does not load is reported once", async (t) => {
  const original = globalThis.Audio;
  t.after(() => { globalThis.Audio = original; });
  // A browser does both for one failed load.
  globalThis.Audio = class extends EventTarget {
    getAttribute() { return "missing.mp3"; }
    play() {
      this.error = { code: 4, message: "" };
      this.dispatchEvent(new Event("error"));
      return Promise.reject(Object.assign(new Error(""), { name: "NotSupportedError" }));
    }
  };
  const { player } = fakePlayer();
  const errors = [];
  player.audioEvent = (id, event, fields) => event === "failed" && errors.push(fields.error);
  player.playerOpen(1, "https://example.test/missing.mp3", { volume: 1, rate: 1, loop: false });
  player.playerResume(1);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(errors, ["network"]);
});
test("a playing video stops when its source goes away", () => {
  const { player } = fakePlayer();
  const calls = [];
  const video = { removeAttribute: (name) => calls.push(name), load: () => calls.push("load") };
  const el = { _id: 7, _video: video, _src: "https://example.test/app/old.mp4", _paused: false, _poster: "", _progressTimer: 123 };
  player.views = new Map([[7, el]]);
  player.op_video(["video", 7, null, null, false, false, 1, 1, false, "cover", false, 250]);
  assert.deepEqual(calls.slice(-2), ["src", "load"]);
  assert.equal(el._progressTimer, 0);
});

test("a video keeps its other props when the browser refuses its rate", (t) => {
  const { player } = fakePlayer();
  const src = "https://example.test/app/movie.mp4";
  let rate = 1;
  const video = {
    get playbackRate() { return rate; },
    set playbackRate(value) {
      if (value !== 0 && (value < 0.0625 || value > 16)) throw new DOMException("Unsupported rate", "NotSupportedError");
      rate = value;
    },
  };
  const el = { _id: 7, _video: video, _src: src, _paused: true, _poster: "" };
  player.views = new Map([[7, el]]);
  const props = (rate) => ["video", 7, src, null, true, false, 1, rate, true, "contain", true, 250];
  const warnings = [];
  const warn = console.warn;
  t.after(() => { console.warn = warn; });
  console.warn = (...args) => warnings.push(args.join(" "));
  assert.doesNotThrow(() => player.op_video(props(32)));
  assert.equal(video.loop, true);
  assert.equal(video.controls, true);
  assert.equal(video.className, "nsh-fill nsh-fit-contain");
  assert.equal(video.playbackRate, 1);
  player.op_video(props(2));
  assert.equal(video.playbackRate, 2);
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /32/);
});

test("a playing video follows a changed progress interval", (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const { player, sent } = fakePlayer();
  const video = Object.assign(new EventTarget(), { duration: 10, currentTime: 1, isConnected: true });
  const el = {
    _id: 7,
    _video: video,
    _events: new Set(["onProgress"]),
    _src: "https://example.test/app/movie.mp4",
    _paused: false,
    _poster: "",
    _progressInterval: 1000,
  };
  player.views = new Map([[7, el]]);
  player.wireVideo(el, video);
  video.dispatchEvent(new Event("playing"));
  player.op_video(["video", 7, "movie.mp4", null, false, false, 1, 1, false, "cover", false, 250]);
  t.mock.timers.tick(1000);
  assert.equal(sent.length, 4);

  sent.length = 0;
  t.mock.timers.tick(125);
  player.op_video(["video", 7, "movie.mp4", null, false, false, 0.5, 1, false, "cover", false, 250]);
  t.mock.timers.tick(125);
  assert.equal(sent.length, 1);

  video.dispatchEvent(new Event("pause"));
  el._paused = true;
  sent.length = 0;
  player.op_video(["video", 7, "movie.mp4", null, true, false, 0.5, 1, false, "cover", false, 1000]);
  t.mock.timers.tick(1000);
  assert.equal(sent.length, 0);
});

test("a live video loads and reports progress with a zero duration", () => {
  const { player, sent } = fakePlayer();
  const video = Object.assign(new EventTarget(), {
    duration: Infinity,
    currentTime: 12,
    videoWidth: 640,
    videoHeight: 360,
    isConnected: true,
  });
  const el = { _id: 7, _video: video, _events: new Set(["onLoad", "onProgress"]) };
  player.wireVideo(el, video);
  video.dispatchEvent(new Event("loadedmetadata"));
  video.dispatchEvent(new Event("pause"));
  assert.deepEqual(sent.map(([, payload]) => payload.duration), [0, 0]);
});

test("captureFrame supersedes concurrent timed seeks without cross-talk and cleans up on error, src change, and unmount", (t) => {
  const { player, sent } = fakePlayer();
  const prevDocument = globalThis.document;
  t.after(() => {
    if (prevDocument === undefined) delete globalThis.document;
    else globalThis.document = prevDocument;
  });
  let drawnTime = null;
  globalThis.document = {
    activeElement: null,
    createElement(tag) {
      assert.equal(tag, "canvas");
      return {
        width: 0,
        height: 0,
        getContext() {
          return {
            drawImage(video) { drawnTime = video.currentTime; },
          };
        },
        toDataURL() {
          return `data:image/png;base64,t=${drawnTime}`;
        },
      };
    },
  };
  const makeVideo = () => Object.assign(new EventTarget(), {
    currentTime: 0,
    seeking: false,
    videoWidth: 320,
    videoHeight: 180,
    pause() {},
    removeAttribute() {},
    load() {},
  });

  // 1. Concurrent timed captureFrame supersedes the first cleanly with no cross-talk.
  const video = makeVideo();
  const el = {
    _id: 7,
    _video: video,
    _src: "https://example.test/app/a.mp4",
    _paused: true,
    _poster: "",
    contains() { return false; },
  };
  Object.assign(player, {
    views: new Map([[7, el]]),
    mouseTracked: new Set(),
    wheelTracked: new Set(),
    detach() {},
    screenGone() {},
    dropComponent() {},
    dropValue() {},
    contentChanged() {},
  });
  player.op_cmd(["cmd", 7, "captureFrame", "req-1", 2.0]);
  player.op_cmd(["cmd", 7, "captureFrame", "req-2", 5.0]);
  assert.equal(sent.length, 1);
  assert.equal(sent[0][0], "onFrameCapture");
  assert.equal(sent[0][1].request, "req-1");
  assert.match(sent[0][1].error, /superseded/);
  video.dispatchEvent(new Event("seeked"));
  assert.equal(sent.length, 2);
  assert.deepEqual(sent[1], [
    "onFrameCapture",
    { request: "req-2", uri: "data:image/png;base64,t=5", width: 320, height: 180 },
  ]);

  // 2. Error during seek settles request and removes listeners so later seeked is ignored.
  sent.length = 0;
  player.op_cmd(["cmd", 7, "captureFrame", "req-err", 8.0]);
  video.dispatchEvent(new Event("error"));
  video.dispatchEvent(new Event("seeked"));
  assert.equal(sent.length, 1);
  assert.equal(sent[0][1].request, "req-err");
  assert.match(sent[0][1].error, /failed to seek/);

  // 3. Changing src via op_video settles pending capture and detaches listeners.
  sent.length = 0;
  player.op_cmd(["cmd", 7, "captureFrame", "req-src", 1.0]);
  player.op_video(["video", 7, "b.mp4", null, true, false, 1, 1, false, "cover", false, 250]);
  video.dispatchEvent(new Event("seeked"));
  assert.equal(sent.length, 1);
  assert.equal(sent[0][1].request, "req-src");
  assert.match(sent[0][1].error, /source changed/);

  // 4. Unmounting via op_d removes listeners cleanly so later seeked does not fire.
  sent.length = 0;
  player.op_cmd(["cmd", 7, "captureFrame", "req-unmount", 9.0]);
  player.op_d(["d", 7]);
  video.dispatchEvent(new Event("seeked"));
  assert.equal(sent.length, 0);
});

test("a Tab that Android sends as 229 still stays in the overlay", () => {
  const { player } = keyPlayer();
  keyFocus(player);
  let kept = 0;
  player.overlayTab = () => true;
  try {
    player.keyDown(keyEvent({ key: "Tab", code: "", keyCode: 229, isComposing: false, preventDefault: () => kept++, stopPropagation() {} }));
    assert.equal(kept, 1);
  } finally {
    delete globalThis.document;
  }
});

test("a Mac touchpad pinch in Safari pinches a view's pinch values, not the page", () => {
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  const noop = () => {};
  globalThis.window = { addEventListener: noop };
  globalThis.document = { addEventListener: noop, createElement: (tag) => fakeElement(tag) };
  try {
    const { player } = fakePlayer();
    const root = fakeElement("div");
    player.root = root;
    player.installFileDrop = noop;
    player.installInput();

    const view = {
      _id: 7,
      _gestures: { pinch: true },
      isConnected: true,
      getBoundingClientRect: () => ({ left: 0, top: 0 }),
    };
    player.viewOf = () => view;
    player.ancestors = () => [view];
    // No zoomable scroll view takes the gesture first.
    player.zooms = () => false;
    player.pointers = new Map();
    const calls = [];
    player.call = (f) => f({ nsh_transform_gesture: (...args) => calls.push(args) });
    const pinch = (type, scale) => {
      let prevented = false;
      fire(root, type, {
        target: view,
        scale,
        clientX: 30,
        clientY: 40,
        preventDefault: () => (prevented = true),
      });
      return prevented;
    };

    assert.equal(pinch("gesturestart", 1), true);
    assert.equal(pinch("gesturechange", 1.5), true);
    assert.equal(pinch("gestureend", 1.5), true);
    assert.deepEqual(calls, [
      [7, 0, 0, 1],
      [7, 0, 1, 1.5],
      [7, 0, 2, 1.5],
    ]);

    // iOS Safari sends gesture events for two-finger touches too; the touch
    // path pinches those, so these must not pinch the view a second time.
    calls.length = 0;
    player.pointers = new Map([[1, { pointerType: "touch" }]]);
    assert.equal(pinch("gesturestart", 1), false);
    assert.equal(pinch("gesturechange", 1.5), false);
    assert.equal(pinch("gestureend", 1.5), false);
    assert.deepEqual(calls, []);
  } finally {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});

test("one Ctrl + wheel notch pinches a view by one step in every browser", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const view = { _id: 7, _gestures: { pinch: true } };
  const calls = [];
  const player = Object.create(Player.prototype);
  player.viewOf = () => view;
  player.ancestors = () => [view];
  player.call = (f) => f({ nsh_transform_gesture: (...args) => calls.push(args) });
  // One event from rest: the scale it reports, then its 150 ms end, so the
  // next event starts from rest too.
  const scale = (deltaY, deltaMode) => {
    calls.length = 0;
    player.wheelPinch({ target: view, deltaY, deltaMode });
    const value = calls.find(([, , phase]) => phase === 1)[3];
    t.mock.timers.tick(150);
    return value;
  };
  const close = (actual, expected, message) =>
    assert.ok(Math.abs(actual - expected) < 1e-9, `${message}: ${actual} is not ${expected}`);
  // Chromium sends a mouse notch as about 100 pixels, Firefox as 3 lines.
  const chromium = scale(100, 0);
  close(chromium, 1 / 1.1, "a Chromium notch out");
  close(scale(-100, 0), 1.1, "a Chromium notch in");
  close(scale(3, 1), chromium, "a Firefox notch out is a Chromium notch");
  close(scale(-3, 1), 1.1, "a Firefox notch in");
  // A touchpad pinch sends small pixel deltas, which keep their rate.
  close(scale(-10, 0), Math.exp(0.1), "a touchpad pinch step");
});

test("a value is aria-value* on a range widget only", () => {
  const { player } = fakePlayer();
  const element = (props) => {
    const attrs = new Map();
    return {
      attrs,
      _props: props,
      getAttribute: (name) => attrs.get(name) ?? null,
      setAttribute: (name, value) => attrs.set(name, String(value)),
      removeAttribute: (name) => attrs.delete(name),
    };
  };
  // A date picker's trigger: a combo box with the picked date as its value text.
  const picker = element({ role: "combobox", label: "When", value: [null, null, null, "Mar 4, 2026"] });
  player.updateAria(picker);
  assert.equal(picker.attrs.get("role"), "combobox");
  assert.equal(picker.attrs.get("aria-label"), "When");
  for (const name of ["aria-valuetext", "aria-valuenow", "aria-valuemin", "aria-valuemax"]) {
    assert.equal(picker.attrs.has(name), false, name);
  }
  // A slider keeps every aria-value*.
  const slider = element({ role: "adjustable", label: "Volume", value: [0, 100, 40, "40 percent"] });
  player.updateAria(slider);
  assert.equal(slider.attrs.get("role"), "slider");
  assert.equal(slider.attrs.get("aria-label"), "Volume");
  assert.equal(slider.attrs.get("aria-valuenow"), "40");
  assert.equal(slider.attrs.get("aria-valuemin"), "0");
  assert.equal(slider.attrs.get("aria-valuemax"), "100");
  assert.equal(slider.attrs.get("aria-valuetext"), "40 percent");
});

/** A player and a fake DOM for a value that describes its view: views with
 * children, text views and the hidden nodes the player makes. */
function describingPlayer() {
  const { player } = fakePlayer();
  player.classPrefix = "nsh-p1-";
  const views = new Map();
  player.view = (id) => views.get(id);
  const made = [];
  const node = (extra = {}) => {
    const attrs = new Map();
    const el = {
      attrs,
      id: "",
      children: [],
      parentNode: null,
      style: {},
      classList: { toggle() {} },
      getAttribute: (name) => attrs.get(name) ?? null,
      hasAttribute: (name) => attrs.has(name),
      setAttribute: (name, value) => attrs.set(name, String(value)),
      removeAttribute: (name) => attrs.delete(name),
      querySelectorAll: () => el.children.flatMap((c) => [c, ...c.querySelectorAll("*")]),
      contains: (other) => other === el || el.querySelectorAll("*").includes(other),
      append(child) {
        child.parentNode?.children.splice(child.parentNode.children.indexOf(child), 1);
        child.parentNode = el;
        el.children.push(child);
      },
      insertBefore(child) {
        el.append(child);
      },
      remove() {
        el.parentNode?.children.splice(el.parentNode.children.indexOf(el), 1);
        el.parentNode = null;
      },
      ...extra,
    };
    return el;
  };
  player.root = node();
  // The hidden nodes holding values, in the player's root.
  const valueNodes = () => made.filter((n) => n.id.endsWith("-value"));
  const shown = (n) => n.parentNode?.parentNode === player.root;
  // A text view `id` in `parent`, saying `says`.
  const text = (parent, id, says) => {
    const words = node({ _id: id, _events: new Set() });
    views.set(id, words);
    parent.append(words);
    player.updateRuns = () => true;
    player.op_t(["t", id, 0, 0, 0, 0, [[0, 0, says, 0, 0]], [], false, null]);
    return words;
  };
  // View `id` with `props`, holding a text view that says `says`.
  const view = (id, props, says) => {
    const el = node({ _id: id, _props: props, _events: new Set() });
    views.set(id, el);
    if (says != null) text(el, id + 1, says);
    return el;
  };
  const savedDocument = globalThis.document;
  globalThis.document = {
    createElement: () => {
      const n = node();
      made.push(n);
      return n;
    },
  };
  const restore = () => {
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  };
  // What the batch ends with (`apply`).
  const settle = () => player.relating?.size && player.linkRelations();
  const description = (el) =>
    (el.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .filter(Boolean)
      .map((id) => [...views.values(), ...valueNodes().filter(shown)].find((n) => n.id === id)?.textContent ?? `missing ${id}`);
  return { player, views, valueNodes, shown, text, view, settle, description, restore };
}

test("a combo box's value is its description, not aria-value*, while its content doesn't say it", () => {
  const { player, valueNodes, shown, view, settle, description, restore } = describingPlayer();
  try {
    // A date picker whose trigger says "Pick a date", with 2026/03/04 picked.
    const picker = view(2, { role: "combobox", label: "Due", value: [null, null, null, "2026/03/04"] }, "Pick a date");
    player.updateAria(picker);
    settle();
    for (const name of ["aria-valuetext", "aria-valuenow", "aria-valuemin", "aria-valuemax"]) {
      assert.equal(picker.attrs.has(name), false, name);
    }
    assert.equal(picker.attrs.get("aria-label"), "Due", "the app's name stays");
    assert.deepEqual(description(picker), ["2026/03/04"]);
    assert.equal(valueNodes().length, 1);
    assert.equal(player.values.hidden, true, "read through the description only");
    // Another date: the same node says it.
    picker._props = { ...picker._props, value: [null, null, null, "2026/03/05"] };
    player.updateAria(picker);
    settle();
    assert.deepEqual(description(picker), ["2026/03/05"]);
    assert.equal(valueNodes().length, 1);
    // Its hint follows the value: the description replaces aria-description.
    picker._props = { ...picker._props, hint: "Opens a calendar" };
    player.updateAria(picker);
    settle();
    assert.deepEqual(description(picker), ["2026/03/05, Opens a calendar"]);
    // Cleared: no description, and the node is gone.
    picker._props = { role: "combobox", label: "Due" };
    player.updateAria(picker);
    settle();
    assert.equal(picker.attrs.has("aria-describedby"), false);
    assert.equal(shown(valueNodes()[0]), false);
    assert.equal(player.valued.size, 0);
  } finally {
    restore();
  }
});

test("a trigger whose content says its value has no description, so the value is read once", () => {
  const { player, views, valueNodes, shown, text, view, settle, description, restore } = describingPlayer();
  try {
    // A select's trigger saying its chosen title.
    const select = view(2, { role: "combobox", label: "Size", value: [null, null, null, "Large"] }, "Large");
    player.updateAria(select);
    settle();
    assert.equal(select.attrs.has("aria-describedby"), false);
    assert.equal(valueNodes().length, 0);
    // Its text says something else: the value describes it, after the batch.
    player.op_t(["t", 3, 0, 0, 0, 0, [[0, 0, "Choose a size", 0, 0]], [], false, null]);
    settle();
    assert.deepEqual(description(select), ["Large"]);
    // A word that holds the value's is not the value.
    player.op_t(["t", 3, 0, 0, 0, 0, [[0, 0, "Enlarge", 0, 0]], [], false, null]);
    settle();
    assert.deepEqual(description(select), ["Large"]);
    // Two titles, one chip each, in other spacing and punctuation: said.
    select._props = { ...select._props, value: [null, null, null, "Large, Tall"] };
    player.updateAria(select);
    player.op_t(["t", 3, 0, 0, 0, 0, [[0, 0, "Large", 0, 0]], [], false, null]);
    text(select, 9, "Tall");
    settle();
    assert.equal(select.attrs.has("aria-describedby"), false);
    assert.equal(shown(valueNodes()[0]), false);
    // A chip goes: the value describes it again.
    Object.assign(player, { removals: [] });
    player.op_r(["r", 9]);
    settle();
    assert.deepEqual(description(select), ["Large, Tall"]);
    // Back, then inside a view animating out: it doesn't count either.
    const chip = view(11, {});
    chip.append(views.get(9));
    views.get(9)._removing = false; // its removal finished (`finishRemovals`)
    player.op_i(["i", 2, 11, null]);
    settle();
    assert.equal(select.attrs.has("aria-describedby"), false);
    chip._dying = true;
    player.contentChanged(chip);
    settle();
    assert.deepEqual(description(select), ["Large, Tall"]);
    // A button's content is not read beside a label of its own: its value describes it.
    const button = view(4, { role: "button", label: "Color", value: [null, null, null, "Red"] }, "Red");
    player.updateAria(button);
    settle();
    assert.deepEqual(description(button), ["Red"]);
    // Without one, its content names it.
    button._props = { role: "button", value: [null, null, null, "Red"] };
    player.updateAria(button);
    settle();
    assert.equal(button.attrs.has("aria-label"), false);
    assert.equal(button.attrs.has("aria-describedby"), false);
    // A text with a value, named by what it says, says it.
    const words = text(view(12, {}), 13, "Red");
    words._props = { role: "button", value: [null, null, null, "Red"] };
    player.updateAria(words);
    settle();
    assert.equal(words.attrs.get("aria-label"), "Red");
    assert.equal(words.attrs.has("aria-describedby"), false);
  } finally {
    restore();
  }
});

test("a value's description follows the app's, and goes with its view", () => {
  const { player, views, valueNodes, shown, view, settle, description, restore } = describingPlayer();
  try {
    const picker = view(2, { role: "combobox", label: "Due", describedBy: 6, value: [null, null, null, "2026/03/04"] }, "Pick a date");
    player.updateAria(picker);
    settle();
    // The app's line is made later: the value describes it meanwhile.
    assert.deepEqual(description(picker), ["2026/03/04"]);
    const line = view(6, {});
    line.textContent = "Due before the trip";
    settle();
    assert.equal(picker.attrs.get("aria-describedby"), "nsh-p1-v6 nsh-p1-v2-value");
    assert.deepEqual(description(picker), ["Due before the trip", "2026/03/04"]);
    // No value: the app's line alone.
    picker._props = { role: "combobox", label: "Due", describedBy: 6 };
    player.updateAria(picker);
    settle();
    assert.equal(picker.attrs.get("aria-describedby"), "nsh-p1-v6");
    assert.equal(shown(valueNodes()[0]), false);
    // A view deleted with a value takes its node along.
    picker._props = { role: "combobox", label: "Due", value: [null, null, null, "2026/03/06"] };
    player.updateAria(picker);
    settle();
    assert.equal(valueNodes().filter(shown).length, 1);
    Object.assign(player, { views, mouseTracked: new Set(), wheelTracked: new Set() });
    player.detach = () => {};
    player.screenGone = () => {};
    player.dropComponent = () => {};
    player.op_d(["d", 2]);
    assert.equal(valueNodes().filter(shown).length, 0);
    assert.equal(player.valued.size, 0);
    assert.equal(views.has(2), false);
  } finally {
    restore();
  }
});

test("a range widget keeps aria-value* and no description; an input's field holds its value", () => {
  const { player, valueNodes, shown, view, settle, restore } = describingPlayer();
  try {
    const slider = view(2, { role: "adjustable", label: "Volume", value: [0, 100, 40, "40 percent"] });
    player.updateAria(slider);
    settle();
    assert.equal(slider.attrs.get("role"), "slider");
    assert.equal(slider.attrs.get("aria-valuenow"), "40");
    assert.equal(slider.attrs.get("aria-valuetext"), "40 percent");
    assert.equal(slider.attrs.has("aria-describedby"), false);
    const field = view(4, {});
    field.tagName = "INPUT";
    const input = view(6, { role: "combobox", label: "Tags", value: [null, null, null, "Red"] });
    input._field = field;
    player.updateAria(input);
    settle();
    assert.equal(field.attrs.has("aria-describedby"), false);
    assert.equal(valueNodes().length, 0);
    // Its props came before its field: the field takes no description.
    const late = view(8, { role: "combobox", label: "Tags", value: [null, null, null, "Blue"] });
    player.updateAria(late);
    settle();
    assert.equal(valueNodes().filter(shown).length, 1);
    late._field = view(10, {});
    player.fieldAria(late, late._field);
    settle();
    assert.equal(late._field.attrs.has("aria-describedby"), false);
    assert.equal(valueNodes().filter(shown).length, 0);
  } finally {
    restore();
  }
});

test("an insert above a container leaving in the same batch leaves its modals gone", () => {
  // Views with just a parent: `contains` walks up as the DOM's does.
  const node = (parentNode) => ({
    parentNode,
    contains(other) {
      for (let n = other; n; n = n.parentNode) if (n === this) return true;
      return false;
    },
  });
  const root = node(null);
  const page = node(root);
  const container = node(page);
  const host = node(container);
  const modal = { _kind: "modal", _host: host };
  const presented = [];
  const player = Object.create(Player.prototype);
  Object.assign(player, { root, goneModals: new Set([modal]), present: (m) => presented.push(m) });

  // The container was removed by this batch and stays on the page until
  // `finishRemovals`; a new page's view goes in above it.
  container._removing = true;
  player.showHosted(page);
  assert.deepEqual(presented, []);
  assert.ok(player.goneModals.has(modal));

  // The container itself back in the tree: its modal comes back.
  container._removing = false;
  player.showHosted(container);
  assert.deepEqual(presented, [modal]);
  assert.ok(!player.goneModals.has(modal));
});

test("nsh.parse_url resolves URLs, rejects invalid input, and reports overflow length", async () => {
  const { player } = fakePlayer();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const savedInstantiate = WebAssembly.instantiate;
  const sentinel = new Error("stop-after-imports");
  let parseUrl;
  WebAssembly.instantiate = async (_mod, imports) => {
    parseUrl = imports.nsh.parse_url;
    throw sentinel;
  };
  try {
    await assert.rejects(
      player.load(new Response(new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]))),
      sentinel,
    );
  } finally {
    WebAssembly.instantiate = savedInstantiate;
  }

  const mem = new Uint8Array(player.wasm.memory.buffer);
  const put = (offset, s) => {
    const bytes = encoder.encode(s);
    mem.set(bytes, offset);
    return [offset, bytes.length];
  };
  const call = (input, base, cap) => {
    const [ip, il] = put(256, input);
    const [bp, bl] = base ? put(512, base) : [0, 0];
    const out = 1024;
    mem.fill(0xaa, out, out + cap + 8);
    const len = parseUrl(ip, il, bp, bl, out, cap);
    const ok = len > 0 && len <= cap ? mem[out] === 0 : null;
    const text = len > 0 && len <= cap ? decoder.decode(mem.subarray(out + 1, out + len)) : null;
    const guardIntact = mem.subarray(out + cap, out + cap + 8).every((b) => b === 0xaa);
    return { len, ok, text, guardIntact };
  };

  // Absolute URL with IDNA host normalization.
  const abs = call("https://bücher.example:443/a/../b?q=1#f", null, 128);
  assert.equal(abs.ok, true);
  assert.equal(abs.text, "https://xn--bcher-kva.example/b?q=1#f");
  assert.equal(abs.len, encoder.encode(abs.text).length + 1);
  assert.equal(abs.guardIntact, true);

  // Relative URL resolved against base.
  const rel = call("../next?x=1", "https://example.com/a/b", 128);
  assert.equal(rel.ok, true);
  assert.equal(rel.text, "https://example.com/next?x=1");
  assert.equal(rel.guardIntact, true);

  // Invalid URL returns status 1 and the browser's TypeError message.
  let expectedErr;
  try {
    new URL("ws://[::1");
  } catch (error) {
    expectedErr = error.message;
  }
  const bad = call("ws://[::1", null, 128);
  assert.equal(bad.ok, false);
  assert.equal(bad.text, expectedErr);
  assert.equal(bad.len, encoder.encode(expectedErr).length + 1);
  assert.equal(bad.guardIntact, true);

  // Buffer too small (ok and error): returns required byte length and writes nothing.
  const want = "https://example.com/some/path";
  const small = call(want, null, 8);
  assert.equal(small.len, encoder.encode(want).length + 1);
  assert.equal(small.text, null);
  assert.equal(mem.subarray(1024, 1024 + 16).every((b) => b === 0xaa), true);

  const smallErr = call("ws://[::1", null, 2);
  assert.equal(smallErr.len, encoder.encode(expectedErr).length + 1);
  assert.equal(smallErr.text, null);
  assert.equal(mem.subarray(1024, 1024 + 10).every((b) => b === 0xaa), true);
});

test("measureBatch falls back to canvas without a document and updates font only on style changes", () => {
  const fontSets = [];
  let current = "";
  const cx = {
    get font() { return current; },
    set font(v) { current = v; fontSets.push(v); },
    measureText(text) { return { width: text.length * (current.startsWith("700") ? 10 : 8) }; },
  };
  const styles = [
    ["400 16px sans-serif", "normal", "normal"],
    ["700 16px sans-serif", "tabular-nums", "normal"],
  ];
  const texts = ["ab", "cde", "123", "45"];
  const styleIndices = Uint32Array.from([0, 0, 1, 1]);
  const out = new Float32Array(texts.length);
  const usedCanvas = measureBatch(cx, styles, texts, styleIndices, out);
  assert.equal(usedCanvas, true);
  assert.deepEqual([...out], [16, 24, 30, 20]);
  assert.deepEqual(fontSets, ["400 16px sans-serif", "700 16px sans-serif"]);
});

test("released style classes leave the sheets bounded as views come and go", () => {
  const savedDocument = globalThis.document, savedSheet = globalThis.CSSStyleSheet;
  const savedSheets = CLASSES.sheets, savedSweepAt = CLASSES.sweepAt;
  class Sheet {
    constructor() { this.cssRules = []; }
    insertRule(text, i) {
      this.cssRules.splice(i, 0, { text, style: {}, parentStyleSheet: this });
      return i;
    }
    deleteRule(i) { this.cssRules.splice(i, 1); }
    replaceSync() {}
  }
  // The elements on the page: one view animating out after its deletion.
  const shown = [];
  globalThis.CSSStyleSheet = Sheet;
  globalThis.document = {
    adoptedStyleSheets: [],
    head: { append() {} },
    getElementsByTagName: () => shown,
  };
  CLASSES.sheets = {};
  const { player } = fakePlayer();
  Object.assign(player, {
    classPrefix: "nsh-p9-",
    changedStacks: new Set(),
    removals: [],
    endLayoutAnimation() {},
  });
  const ruleCount = () => Object.values(CLASSES.sheets).reduce((n, sheet) => n + sheet.cssRules.length, 0);
  try {
    let id = 1001;
    for (let round = 0; round < 40; round++) {
      // 20 views, each with 16 shared classes no view had before and a
      // rule of its own (a style animated from JS), as the engine sends
      // them; then their deletion.
      const css = [], released = [];
      for (let v = 0; v < 20; v++) {
        id += 2;
        for (let k = 0; k < 16; k++) {
          const name = `nsh-${(round * 1000 + v * 16 + k).toString(16).padStart(8, "0")}`;
          css.push(["css", name, `opacity:0.${k};`]);
          released.push(name);
        }
        css.push(["css", `i${id}`, "opacity:0.5;"]);
        released.push(`i${id}`);
      }
      player.apply(css);
      player.apply([["uncss", ...released]]);
      // Without releases the sheets grow by 340 rules a round.
      assert.ok(ruleCount() <= 256 + 340, `round ${round}: ${ruleCount()} rules`);
    }
    assert.ok(CLASSES.rules.size < 1000);

    // A deleted view's class stays while an element still shows it, and
    // goes in a later sweep once none does.
    player.apply([["css", "i5", "color:red;"]]);
    const leaving = { classList: ["nsh-v", "nsh-p9-i5"] };
    shown.push(leaving);
    player.apply([["uncss", "i5"]]);
    const filler = [];
    for (let k = 0; k < 600; k++) filler.push(`nsh-f${k.toString(16).padStart(7, "0")}`);
    player.apply(filler.map((name) => ["css", name, "color:blue;"]));
    player.apply([["uncss", ...filler]]);
    assert.ok(CLASSES.rules.has("nsh-p9-i5"));
    assert.ok(!CLASSES.rules.has(filler[0]));
    shown.length = 0;
    const more = filler.map((name) => name.replace("nsh-f", "nsh-e"));
    player.apply(more.map((name) => ["css", name, "color:green;"]));
    player.apply([["uncss", ...more]]);
    assert.ok(!CLASSES.rules.has("nsh-p9-i5"));

    // A shared class two engines defined stays until both release it.
    const other = Object.assign(fakePlayer().player, {
      classPrefix: "nsh-p10-", changedStacks: new Set(), removals: [], endLayoutAnimation() {},
    });
    player.apply([["css", "nsh-0badc0de", "color:teal;"]]);
    other.apply([["css", "nsh-0badc0de", "color:teal;"]]);
    player.apply([["uncss", "nsh-0badc0de"]]);
    assert.ok(!CLASSES.unused.has("nsh-0badc0de"));
    other.apply([["uncss", "nsh-0badc0de"]]);
    assert.ok(CLASSES.unused.has("nsh-0badc0de"));

    // A class the runtime makes itself stays when the engine releases the
    // same text.
    const pinned = cssClass("color:olive;");
    player.apply([["css", pinned, "color:olive;"]]);
    player.apply([["uncss", pinned]]);
    assert.ok(!CLASSES.unused.has(pinned));
    assert.ok(CLASSES.rules.has(pinned));

    // A stopped engine (another app replaces the running one) forgets what
    // it defined without deleting its views: its classes go too, but not a
    // shared one another player's engine still has.
    player.apply([["css", "nsh-0decade0", "color:navy;"], ["css", "i77", "color:navy;"]]);
    other.apply([["css", "nsh-0facade0", "color:navy;"]]);
    player.apply([["css", "nsh-0facade0", "color:navy;"]]);
    player.stop();
    assert.ok(CLASSES.unused.has("nsh-0decade0"));
    assert.ok(CLASSES.unused.has("nsh-p9-i77"));
    assert.ok(!CLASSES.unused.has("nsh-0facade0"));
    assert.equal(player.heldClasses.size, 0);
    // A release the engine sends for what it no longer holds changes nothing.
    player.apply([["uncss", "nsh-0facade0"]]);
    assert.ok(!CLASSES.unused.has("nsh-0facade0"));
  } finally {
    for (const name of [...CLASSES.rules.keys()]) {
      if (CLASSES.rules.get(name)?.parentStyleSheet instanceof Sheet) {
        CLASSES.rules.delete(name);
        CLASSES.texts.delete(name);
        CLASSES.holds.delete(name);
        CLASSES.unused.delete(name);
        CLASSES.pinned.delete(name);
      }
    }
    CLASSES.sheets = savedSheets;
    CLASSES.sweepAt = savedSweepAt;
    globalThis.document = savedDocument;
    globalThis.CSSStyleSheet = savedSheet;
  }
});

test("single, batch, and metric probes share one contain:strict root and leave no sibling probe box", () => {
  const savedDocument = globalThis.document;
  function makeEl(tag) {
    const el = {
      tag,
      children: [],
      attrs: {},
      style: { cssText: "" },
      isConnected: false,
      setAttribute(k, v) { this.attrs[k] = v; },
      append(...nodes) {
        for (const n of nodes) {
          if (n && n.isFrag) {
            for (const c of n.children) this.append(c);
          } else if (typeof n === "string") {
            this.children.push({ nodeValue: n });
          } else if (n) {
            this.children.push(n);
            n.isConnected = this.isConnected;
          }
        }
      },
      get firstChild() { return this.children[0] ?? null; },
      get lastChild() { return this.children[this.children.length - 1] ?? null; },
      get textContent() { return this.children.map((c) => c.nodeValue ?? "").join(""); },
      set textContent(v) {
        for (const c of this.children) if (c) c.isConnected = false;
        this.children = v ? [{ nodeValue: String(v) }] : [];
      },
      getBoundingClientRect() { return { width: 10, height: 16, top: 0 }; },
    };
    return el;
  }
  const body = makeEl("body");
  body.isConnected = true;
  globalThis.document = {
    body,
    createElement: (tag) => makeEl(tag),
    createDocumentFragment: () => ({ isFrag: true, children: [], append(...n) { this.children.push(...n); } }),
    createTextNode: (v) => ({ nodeValue: v }),
  };

  try {
    const player = Object.create(Player.prototype);
    const out = new Float32Array(2);
    measureBatch(null, [["400 14px Arial", "normal", "normal"]], ["ab", "cd"], [0, 0], out);
    player.probeRuns([["400 14px Arial", 0]]);
    assert.equal(body.children.length, 1, "all DOM probes should live under one contain:strict root");
    const root = body.children[0];
    assert.equal(root.attrs["aria-hidden"], "true");
    // Batch and probe child groups are emptied after measuring.
    for (const child of root.children) {
      if (child.tag === "div") assert.equal(child.children.length, 0);
    }
  } finally {
    globalThis.document = savedDocument;
  }
});

test("areaSelectionChanged avoids full-DOM scans and getComputedStyle per run", (t) => {
  const saved = ["getComputedStyle", "document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  let computedStyleCalls = 0;
  globalThis.getComputedStyle = () => {
    computedStyleCalls++;
    return { visibility: "visible" };
  };

  const { player, sent } = fakePlayer();
  let areaQueries = 0;
  let rootQueries = 0;
  let rectCalls = 0;

  const paragraphs = [];
  const allRuns = [];
  const area = {
    _id: 9,
    _events: new Set(["onSelectionChange"]),
    isConnected: true,
    nodeType: 1,
    offsetWidth: 400,
    offsetHeight: 2000,
    classList: { contains: (c) => c === "nsh-area" },
    getBoundingClientRect() {
      rectCalls++;
      return { left: 0, top: 0, right: 400, bottom: 2000, width: 400, height: 2000 };
    },
    contains: (node) => node === area || paragraphs.includes(node) || allRuns.includes(node),
    querySelectorAll(sel) {
      if (sel === ".nsh-run") areaQueries++;
      return allRuns;
    },
  };
  for (let i = 0; i < 100; i++) {
    const p = {
      nodeType: 1,
      parentElement: area,
      parentNode: area,
      classList: { contains: () => false },
      style: {},
      getBoundingClientRect() {
        rectCalls++;
        return { left: 20, top: i * 24, right: 380, bottom: i * 24 + 20, width: 360, height: 20 };
      },
      closest: (s) => (s === ".nsh-area" ? area : s === ".nsh-selectable" ? p : null),
    };
    const run = {
      nodeType: 1,
      _run: 0,
      textContent: `Paragraph ${i}`,
      parentNode: p,
      parentElement: p,
      style: i === 2 ? { visibility: "hidden" } : {},
      classList: { contains: (c) => c === "nsh-run" },
      contains: (n) => n === run,
      closest: (s) => (s === ".nsh-run" ? run : s === ".nsh-selectable" ? p : s === ".nsh-area" ? area : null),
    };
    p.firstElementChild = run;
    p.lastElementChild = run;
    if (paragraphs.length) {
      const prev = paragraphs.at(-1);
      prev.nextElementSibling = p;
      p.previousElementSibling = prev;
    }
    paragraphs.push(p);
    allRuns.push(run);
  }
  area.childNodes = paragraphs;
  area.firstElementChild = paragraphs[0];
  area.lastElementChild = paragraphs.at(-1);

  const root = {
    contains: (n) => n === root || area.contains(n),
    querySelectorAll(sel) {
      if (sel === ".nsh-run") rootQueries++;
      return allRuns;
    },
  };
  player.root = root;

  const targetRun = allRuns[5];
  const at = (node, offset) => (node === area ? (offset === 0 ? -1 : Infinity) : allRuns.indexOf(node) * 1000 + offset);
  class FakeRange {
    constructor(sc, so, ec, eo) {
      this.startContainer = sc;
      this.startOffset = so;
      this.endContainer = ec;
      this.endOffset = eo;
      this.commonAncestorContainer = sc === ec ? sc : area;
    }
    selectNodeContents(run) { this.run = run; }
    setStart(n, o) { this.startContainer = n; this.startOffset = o; }
    setEnd(n, o) { this.endContainer = n; this.endOffset = o; }
    intersectsNode(run) {
      const from = allRuns.indexOf(run) * 1000;
      return from <= at(this.endContainer, this.endOffset) && from + run.textContent.length >= at(this.startContainer, this.startOffset);
    }
    toString() { return "x".repeat(this.endOffset); }
    getClientRects() { return [{ left: 20, top: 120, right: 120, bottom: 140, width: 100, height: 20 }]; }
  }
  globalThis.document = { createRange: () => new FakeRange(null, 0, null, 0) };
  const activeRange = new FakeRange(targetRun, 0, targetRun, targetRun.textContent.length);
  globalThis.getSelection = () => ({ rangeCount: 1, isCollapsed: false, anchorNode: targetRun, getRangeAt: () => activeRange });

  player.areaSelectionChanged();
  const events = sent.filter(([name]) => name === "onSelectionChange").map(([, p]) => p);
  assert.equal(events.length, 1);
  assert.equal(events[0].text, "Paragraph 5");
  assert.equal(computedStyleCalls, 0, "selectionchange must not call getComputedStyle");
  assert.equal(rootQueries, 0, "selectionchange must not scan this.root for list markers");
  assert.equal(areaQueries, 1, "only selectionStart upTo should query area runs, stopping at lastRun");
  assert.ok(rectCalls <= 10, `expected bounded rect queries (stopped at run 5), got ${rectCalls}`);
});

test("a sampled motion plays as a Web Animation from its frame and a new one replaces it (#6333)", (t) => {
  const { player } = fakePlayer();
  const played = [];
  const el = {
    animate(keyframes, options) {
      const a = { keyframes, options, cancelled: false, cancel() { this.cancelled = true; } };
      played.push(a);
      return a;
    },
  };
  player.view = (id) => (id === 2 ? el : null);
  const saved = Object.getOwnPropertyDescriptor(globalThis, "document");
  globalThis.document = { timeline: { currentTime: 1020 } };
  t.after(() => (saved ? Object.defineProperty(globalThis, "document", saved) : delete globalThis.document));
  const keys = [{ opacity: 0.25 }, { opacity: 1 }];
  player.op_w(["w", 2, 1000, 300, keys]);
  assert.equal(played.length, 1);
  assert.deepEqual(played[0].keyframes, keys);
  assert.equal(played[0].options.duration, 300);
  assert.equal(played[0].startTime, 1000);
  player.op_w(["w", 2, 1100, 200, keys]);
  assert.ok(played[0].cancelled);
  assert.equal(played[1].startTime, 1100, "starts at the sample clock, not clamped to the timeline (#6419)");
  player.op_w(["w", 2, 0, 0, null]);
  assert.ok(played[1].cancelled);
  assert.equal(played.length, 2);
  assert.equal(el._handoff, null);
});

test("mediaSession drives navigator.mediaSession, ignores unsupported actions, and cleans up on reset", () => {
  const savedNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const savedMediaMetadata = globalThis.MediaMetadata;
  try {
    const handlers = new Map();
    const session = {
      metadata: null,
      playbackState: "none",
      setActionHandler(action, fn) {
        if (action === "stop" && session.throwOnStop) {
          throw new TypeError("unsupported action");
        }
        if (fn == null) handlers.delete(action);
        else handlers.set(action, fn);
      },
    };
    class FakeMediaMetadata {
      constructor(init) {
        this.title = init.title;
        this.artist = init.artist ?? "";
        this.album = init.album ?? "";
      }
    }
    Object.defineProperty(globalThis, "navigator", {
      value: { mediaSession: session },
      configurable: true,
      writable: true,
    });
    globalThis.MediaMetadata = FakeMediaMetadata;

    const { player } = fakePlayer();
    player.mediaSession = true;
    player.app = 1;
    resettable(player);
    player.stop = () => player.mediaSessionDispose();
    const events = [];
    player.event = (id, name, payload) => events.push([id, name, payload]);

    // Metadata (full, title-only, and clear).
    player.op_cmd(["cmd", 1, "mediaSessionMetadata", "Blue Train", "John Coltrane", "Blue Train"]);
    assert.ok(session.metadata instanceof FakeMediaMetadata);
    assert.equal(session.metadata.title, "Blue Train");
    assert.equal(session.metadata.artist, "John Coltrane");
    assert.equal(session.metadata.album, "Blue Train");

    player.op_cmd(["cmd", 1, "mediaSessionMetadata", "Naima", null, null]);
    assert.equal(session.metadata.title, "Naima");
    assert.equal(session.metadata.artist, "");
    assert.equal(session.metadata.album, "");

    player.op_cmd(["cmd", 1, "mediaSessionPlaybackState", "playing"]);
    assert.equal(session.playbackState, "playing");

    // Unsupported browser action ("stop" throwing TypeError) does not prevent play/pause registration.
    session.throwOnStop = true;
    player.op_cmd(["cmd", 1, "mediaSessionActions", true, true, true]);
    assert.equal(handlers.has("play"), true);
    assert.equal(handlers.has("pause"), true);
    assert.equal(handlers.has("stop"), false);

    handlers.get("play")();
    handlers.get("pause")();
    assert.deepEqual(events, [
      [1, "onMediaSession", { action: "play" }],
      [1, "onMediaSession", { action: "pause" }],
    ]);

    // Reset clears metadata, playbackState, and installed action handlers, and fences stale callbacks.
    const stalePlay = handlers.get("play");
    session.throwOnStop = false;
    player.reset();
    assert.equal(session.metadata, null);
    assert.equal(session.playbackState, "none");
    assert.equal(handlers.size, 0);

    stalePlay();
    assert.equal(events.length, 2, "stale callback from a replaced app must not fire");

    // Embedded / disabled player never touches the host page's navigator.mediaSession.
    session.metadata = { title: "Host Audio" };
    session.playbackState = "playing";
    player.mediaSession = false;
    player.op_cmd(["cmd", 1, "mediaSessionMetadata", "Embedded", null, null]);
    player.op_cmd(["cmd", 1, "mediaSessionPlaybackState", "paused"]);
    player.reset();
    assert.deepEqual(session.metadata, { title: "Host Audio" });
    assert.equal(session.playbackState, "playing");
  } finally {
    if (savedNavigator) Object.defineProperty(globalThis, "navigator", savedNavigator);
    else delete globalThis.navigator;
    if (savedMediaMetadata === undefined) delete globalThis.MediaMetadata;
    else globalThis.MediaMetadata = savedMediaMetadata;
  }
});

test("a view's inset shadows are drawn inside its border and under all it holds", () => {
  const { player } = fakePlayer();
  // An element with what `op_s` uses of the DOM.
  const element = () => {
    const nodes = [];
    let names = new Set();
    const el = {
      nodes,
      _animation: {},
      style: {},
      get className() { return [...names].join(" "); },
      set className(v) { names = new Set(v.split(" ")); },
      classList: {
        add: (n) => names.add(n),
        remove: (n) => names.delete(n),
        contains: (n) => names.has(n),
        toggle: (n, on) => (on ? names.add(n) : names.delete(n)),
      },
      get firstChild() { return nodes[0] ?? null; },
      get nextSibling() { return el.parentNode?.nodes[el.parentNode.nodes.indexOf(el) + 1] ?? null; },
      insertBefore(node, before) {
        node.remove?.();
        nodes.splice(before ? nodes.indexOf(before) : nodes.length, 0, node);
        node.parentNode = el;
      },
      remove() {
        el.parentNode?.nodes.splice(el.parentNode.nodes.indexOf(el), 1);
        el.parentNode = null;
      },
    };
    return el;
  };
  const el = element();
  const child = Object.assign(element(), { _kind: "view" });
  el.insertBefore(child, null);
  player.views = new Map([[1, el]]);
  const rules = {
    "nsh-t-plain": {},
    "nsh-t-clips": { overflow: "clip" },
    "nsh-t-border": {},
    "nsh-t-inset": { boxShadow: "inset 0 0 0 4px red" },
  };
  for (const [name, style] of Object.entries(rules)) CLASSES.rules.set(name, { style });
  const saved = globalThis.document;
  globalThis.document = { createElement: element };
  try {
    const style = (view, border) => player.op_s([, 1, view, border, null, null]);
    style("nsh-t-plain", "nsh-t-border");
    assert.deepEqual(el.nodes, [el._border, child]);
    // The box has the border's class, for its widths and corners.
    style("nsh-t-plain", "nsh-t-inset");
    const box = el._inset;
    assert.equal(box.className, "nsh-inset nsh-t-inset");
    assert.deepEqual(el.nodes, [box, el._border, child]);
    // A view that clips has its border over its children, not its shadows.
    style("nsh-t-clips", "nsh-t-inset");
    assert.equal(el._inset, box, "the same box, so its shadow transitions");
    assert.deepEqual(el.nodes, [box, child, el._border]);
    style("nsh-t-clips", "nsh-t-border");
    assert.deepEqual(el.nodes, [child, el._border]);
    style("nsh-t-plain", "nsh-t-inset");
    style("nsh-t-plain", null);
    assert.deepEqual(el.nodes, [child]);
  } finally {
    globalThis.document = saved;
    for (const name of Object.keys(rules)) CLASSES.rules.delete(name);
  }
  // Each of the two draws its own part of the class.
  assert.match(source, /\.nsh-border \{ box-shadow: none !important; \}/);
  assert.match(source, /\.nsh-inset \{ border-color: transparent !important; \}/);
});

test("a view styled again in its batch with a transition starts it from the style before", () => {
  const { player } = fakePlayer();
  const names = new Set();
  const el = {
    _animation: {},
    isConnected: true,
    style: {},
    classList: {
      add: (n) => names.add(n),
      remove: (n) => names.delete(n),
      contains: (n) => names.has(n),
      toggle: (n, on) => (on ? names.add(n) : names.delete(n)),
    },
  };
  player.views = new Map([[1, el]]);
  CLASSES.rules.set("nsh-t-start", { style: { opacity: "0" } });
  CLASSES.rules.set("nsh-t-end", { style: { opacity: "1", transitionProperty: "opacity" } });
  const flushed = [];
  const saved = globalThis.getComputedStyle;
  globalThis.getComputedStyle = (v) => {
    flushed.push([...names].join(" "));
    return { opacity: v === el && names.has("nsh-t-start") ? "0" : "1" };
  };
  try {
    // The start (no transition) and the end (with one) in one batch: the
    // browser takes in the start before the end replaces it.
    player.batchCount = 1;
    player.op_s([, 1, "nsh-t-start", null, null, null]);
    player.op_s([, 1, "nsh-t-end", null, null, null]);
    assert.deepEqual(flushed, ["nsh-t-start"]);
    assert.equal(names.has("nsh-t-end"), true);
    // One style a batch: nothing to take in, the browser transitions from
    // the style it has.
    player.batchCount = 2;
    player.op_s([, 1, "nsh-t-start", null, null, null]);
    player.batchCount = 3;
    player.op_s([, 1, "nsh-t-end", null, null, null]);
    assert.deepEqual(flushed, ["nsh-t-start"]);
  } finally {
    globalThis.getComputedStyle = saved;
    CLASSES.rules.delete("nsh-t-start");
    CLASSES.rules.delete("nsh-t-end");
  }
});

test("a view at opacity 0 that takes no pointer events sleeps once its fade has finished", async () => {
  const { player } = fakePlayer();
  const names = new Set();
  const inline = new Map();
  // The opacity transition the browser runs: it finishes when the test says.
  let fade = null;
  const startFade = () => {
    let finish, cancel;
    const finished = new Promise((resolve, reject) => ((finish = resolve), (cancel = reject)));
    // As the browser's: its rejection on a cancel is marked handled.
    finished.catch(() => {});
    fade = { transitionProperty: "opacity", playState: "running", finished, finish: () => ((fade = null), finish()), cancel: () => ((fade = null), cancel()) };
    return fade;
  };
  const el = {
    _id: 1,
    _animation: {},
    _events: new Set(),
    _frame: [0, 0, 100, 100],
    isConnected: true,
    localName: "div",
    dataset: {},
    style: {
      removeProperty: (name) => inline.delete(name),
      getPropertyValue: (name) => inline.get(name) ?? "",
      setProperty: (name, value) => (value ? inline.set(name, value) : inline.delete(name)),
    },
    classList: {
      add: (n) => names.add(n),
      remove: (n) => names.delete(n),
      contains: (n) => names.has(n),
      toggle: (n, on) => (on ? names.add(n) : names.delete(n)),
    },
    getAnimations: () => (fade ? [fade] : []),
    hasAttribute: () => false,
    removeAttribute() {},
    setAttribute() {},
    getAttribute: () => null,
    matches: () => false,
  };
  player.views = new Map([[1, el]]);
  const transition = { transitionProperty: "opacity", transitionDuration: "90ms", transitionDelay: "0s" };
  CLASSES.rules.set("nsh-z-shown", { style: { opacity: "1", ...transition } });
  CLASSES.rules.set("nsh-z-faded", { style: { opacity: "0", ...transition } });
  CLASSES.rules.set("nsh-z-off", { style: { opacity: "0" } });
  globalThis.document = { activeElement: null };
  const asleep = () => names.has("nsh-asleep");
  const settled = () => new Promise((resolve) => setImmediate(resolve));
  // One style a batch, as the engine sends a fade.
  let batch = 0;
  const style = (name) => {
    player.batchCount = ++batch;
    player.op_s([, 1, name, null, null, null]);
  };
  try {
    // Shown, then out of the hit test: still drawn.
    style("nsh-z-shown");
    player.op_vp([, 1, { pointerEvents: "none" }]);
    await settled();
    assert.equal(asleep(), false);
    // Faded out: drawn while the fade runs, however long it is held, then asleep.
    style("nsh-z-faded");
    startFade();
    await settled();
    assert.equal(asleep(), false, "asleep while its fade runs");
    fade.finish();
    await settled();
    assert.equal(asleep(), true);
    // Shown again: awake in the same batch, so the fade in is drawn.
    style("nsh-z-shown");
    assert.equal(asleep(), false);
    // A target again before the fade out finished: it stays awake.
    style("nsh-z-faded");
    const out = startFade();
    player.op_vp([, 1, {}]);
    out.finish();
    await settled();
    assert.equal(asleep(), false, "a view that takes pointer events slept");
    // A fade cancelled by another: asleep once the one after it finishes.
    player.op_vp([, 1, { pointerEvents: "none" }]);
    startFade().cancel();
    const next = startFade();
    await settled();
    assert.equal(asleep(), false);
    next.finish();
    await settled();
    assert.equal(asleep(), true);
    // An animation writes its opacity: awake while it does.
    player.op_a([, 1, "opacity", "0.5"]);
    assert.equal(asleep(), false);
    player.op_a([, 1, "opacity", ""]);
    await settled();
    assert.equal(asleep(), true, "no fade runs: asleep once the batch is applied");
    // At opacity 0 without a transition: asleep at once.
    style("nsh-z-shown");
    style("nsh-z-off");
    assert.equal(asleep(), true);
  } finally {
    for (const name of ["nsh-z-shown", "nsh-z-faded", "nsh-z-off"]) CLASSES.rules.delete(name);
    delete globalThis.document;
  }
});

test("the deadline query waits for the engine call it was reached from (#6653)", () => {
  const player = Object.create(Player.prototype);
  const log = [];
  let busy = false;
  player.wasm = {
    nsh_deadline: () => {
      // The engine holds its state for the whole call: a query inside one
      // is the `RefCell already mutably borrowed` panic.
      assert.equal(busy, false, "nsh_deadline ran inside another engine call");
      log.push("deadline");
      return -1;
    },
  };
  player.schedule = () => {};
  // A batch being applied runs the queued `keepDeadline` before returning.
  player.call((w) => {
    busy = true;
    log.push("apply");
    player.keepDeadline();
    log.push("applied");
    busy = false;
  });
  assert.deepEqual(log, ["apply", "applied", "deadline"]);
  // Outside any call it still runs at once.
  player.keepDeadline();
  assert.deepEqual(log, ["apply", "applied", "deadline", "deadline"]);
});

test("plugin surface op_frame resize calls child player.resized(w, h) and setUiScale propagates", () => {
  const player = Object.create(Player.prototype);
  const calls = [];
  const child = Object.create(Player.prototype);
  child.root = { clientWidth: 0, clientHeight: 0 };
  child.size = [100, 100];
  child.views = new Map();
  child.wasm = {
    nsh_resize: (w, h) => {
      calls.push(["resize", w, h]);
      return -1;
    },
  };
  child.schedule = () => {};
  child.environmentChanged = () => calls.push(["env"]);
  const el = {
    _id: 7,
    _kind: "plugin",
    _frame: [0, 0, 100, 100],
    _plugin: { size: [100, 100], player: child },
    classList: { toggle() {} },
    style: {},
    children: [],
  };
  player.views = new Map([[7, el]]);
  player.pluginViews = new Set([el]);
  player.placeFrame = () => {};
  player.readingChanged = () => {};
  player.environmentChanged = () => {};

  player.endContent = () => {};
  // Must call resized(w, h) without throwing TypeError (regression for missing .resize()).
  player.op_f([0, 7, 0, 0, 320, 240]);
  assert.deepEqual(el._plugin.size, [320, 240]);
  assert.deepEqual(calls, [["resize", 320, 240], ["env"]]);

  player.setUiScale(1.25);
  assert.equal(child.uiScale, 1.25);
  assert.deepEqual(calls.at(-1), ["env"]);
});

test("plugin surface validation/runtime failure does not infinite-loop across reconcile passes and accepts sha256: prefix", async () => {
  const { player, sent } = fakePlayer();
  const root = { contains: (node) => node === el };
  const host = { textContent: "" };
  const el = {
    _id: 9,
    _kind: "plugin",
    _pluginHost: host,
    _plugin: { gen: 0, running: false, dirty: false, failedKey: null, props: null, player: null, bridge: null },
    isConnected: true,
    parentNode: root,
  };
  player.root = root;
  player.views = new Map([[9, el]]);
  player.pluginViews = new Set([el]);
  player.wasmModule = null;

  let starts = 0;
  const realStart = player.startPlugin.bind(player);
  player.startPlugin = (node) => {
    starts += 1;
    return realStart(node);
  };

  // Mismatched hash fails once and sets failedKey; repeated reconciles must not restart.
  player.op_plugin([0, 9, "mount(() => {});", "sha256:0000000000000000000000000000000000000000000000000000000000000000", -1, -1, -1]);
  player.reconcilePlugins();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(starts, 1);
  assert.equal(sent.filter(([name]) => name === "onError").length, 1);
  assert.match(sent[0][1].message, /contentHash mismatch/);

  player.reconcilePlugins();
  player.reconcilePlugins();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(starts, 1, "reconcile must not spin in a restart loop after failure");

  // Matching hash with optional sha256: prefix passes hash verification and only hits missing wasmBytes.
  const src = "mount(() => {});";
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(src)));
  const hex = Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
  player.op_plugin([0, 9, src, `sha256:${hex}`, -1, -1, -1]);
  player.reconcilePlugins();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(starts, 2);
  assert.match(sent.at(-1)[1].message, /WebAssembly bytes are unavailable/);
});

test("plugin surface mounts opaque-origin sandbox iframe (no allow-same-origin), bridges MessageChannel FIFO/binary, and tears down cleanly", async () => {
  assert.match(PLUGIN_SANDBOX_CSP, /default-src 'none'/);
  assert.match(PLUGIN_SANDBOX_CSP, /connect-src 'none'/);
  assert.match(PLUGIN_SANDBOX_CSP, /frame-src 'none'/);
  const docHtml = buildPluginSandboxSrcdoc("tok-1");
  assert.match(docHtml, /Content-Security-Policy/);

  const { player, sent } = fakePlayer({
    pluginRuntimeSources: { nsh: "", runtime: "", page: "", bootstrap: "", realm: "", loader: "" },
  });
  const scheduled = [];
  const receivedMsg = [];
  const receivedBin = [];
  const decoder = new TextDecoder();
  player.wasm.nsh_free = () => {};
  player.wasm.nsh_set_dark = () => -1;
  player.wasm.nsh_environment = () => -1;
  player.wasm.nsh_event_plugin_message = (id, ptr, len) => {
    receivedMsg.push([id, decoder.decode(new Uint8Array(player.wasm.memory.buffer, ptr, len))]);
    return 11;
  };
  player.wasm.nsh_event_plugin_binary = (id, ptr, len) => {
    receivedBin.push([id, Array.from(new Uint8Array(player.wasm.memory.buffer, ptr, len))]);
    return 17;
  };
  player.schedule = (delay) => scheduled.push(delay);
  const minimalWasm = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
  player.wasmBytes = minimalWasm.buffer;
  player.dark = true;
  player.uiScale = 1.5;

  const winListeners = new Map();
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  let createdFrame = null;
  let initPayload = null;
  let initTransfer = null;
  let childPort = null;
  let frameRemoved = false;
  let testEl = null;

  globalThis.window = {
    addEventListener(type, fn) {
      if (!winListeners.has(type)) winListeners.set(type, new Set());
      winListeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      winListeners.get(type)?.delete(fn);
    },
  };
  globalThis.document = {
    createElement(tag) {
      assert.equal(tag, "iframe");
      const attrs = new Map();
      const frame = {
        attrs,
        style: {},
        referrerPolicy: "",
        srcdoc: "",
        contentWindow: {
          postMessage(data, targetOrigin, transfer) {
            assert.equal(targetOrigin, "*");
            initPayload = data;
            initTransfer = transfer;
            childPort = transfer[0];
          },
        },
        setAttribute(k, v) { attrs.set(k, v); },
        getAttribute(k) { return attrs.get(k) ?? null; },
        remove() { frameRemoved = true; },
      };
      createdFrame = frame;
      return frame;
    },
  };

  try {
    const root = { contains: (node) => node === el };
    const hostChildren = [];
    const el = {
      _id: 11,
      _kind: "plugin",
      _pluginHost: {
        append(node) { hostChildren.push(node); },
        set textContent(v) { if (v === "") hostChildren.length = 0; },
      },
      _plugin: { gen: 0, running: false, dirty: false, failedKey: null, props: null, frame: null, player: null, bridge: null, size: [320, 240] },
      isConnected: true,
      parentNode: root,
    };
    testEl = el;
    player.root = root;
    player.views = new Map([[11, el]]);
    player.pluginViews = new Set([el]);

    player.op_plugin([0, 11, "mount(() => {});", null, -1, -1, -1]);
    player.reconcilePlugins();
    await new Promise((r) => setTimeout(r, 15));

    assert.ok(createdFrame, "iframe must be created");
    assert.equal(createdFrame.getAttribute("sandbox"), "allow-scripts", "must NOT include allow-same-origin");
    assert.equal(createdFrame.referrerPolicy, "no-referrer");
    assert.equal(hostChildren[0], createdFrame);

    // Extract boot token from srcdoc and simulate iframe handshake.
    const tokenMatch = createdFrame.srcdoc.match(/const TOKEN = ("[^"]+");/);
    assert.ok(tokenMatch, "srcdoc must embed boot token");
    const token = JSON.parse(tokenMatch[1]);
    for (const fn of [...(winListeners.get("message") ?? [])]) {
      fn({ source: createdFrame.contentWindow, data: { __nshPluginBoot: token } });
    }
    assert.ok(initPayload && childPort, "parent must transfer MessagePort and init payload on boot");
    assert.equal("wasmModule" in initPayload, false, "must NOT clone WebAssembly.Module across agent clusters");
    assert.ok(initPayload.wasmBytes instanceof ArrayBuffer, "must pass transferable wasmBytes ArrayBuffer");
    assert.deepEqual(Array.from(new Uint8Array(initPayload.wasmBytes)), Array.from(minimalWasm));
    assert.equal(initTransfer.length, 2);
    assert.equal(initTransfer[1], initPayload.wasmBytes);
    assert.notEqual(initPayload.wasmBytes, player.wasmBytes, "must transfer a copy so parent wasmBytes stays usable");
    assert.equal(winListeners.get("message")?.size ?? 0, 0, "boot listener must unregister after handshake");

    // Parent -> child messages, binary frames, resize, dark, uiScale travel over MessagePort in FIFO order.
    const toChild = [];
    childPort.onmessage = (e) => {
      const d = e.data;
      if (d.type === "binary") toChild.push(["binary", Array.from(new Uint8Array(d.buffer))]);
      else toChild.push([d.type, d]);
    };
    el._plugin.bridge.deliverMessage({ seq: 1 });
    el._plugin.bridge.deliverBinary(new Uint8Array([1, 2, 3]));
    el._plugin.bridge.deliverMessage({ seq: 2 });
    player.setDark(false);
    player.setUiScale(1.25);

    // Child -> parent ready, message, binary (returns pump delay 17).
    childPort.postMessage({ type: "ready" });
    childPort.postMessage({ type: "message", json: '{"ok":true}' });
    const bin = new Uint8Array([9, 8, 7]);
    childPort.postMessage({ type: "binary", buffer: bin.buffer }, [bin.buffer]);

    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(toChild.slice(0, 5).map(([k]) => k), ["message", "binary", "message", "dark", "uiScale"]);
    assert.deepEqual(toChild[1], ["binary", [1, 2, 3]]);
    assert.deepEqual(sent.filter(([name]) => name === "onReady"), [["onReady", null]]);
    assert.deepEqual(receivedMsg, [[11, '{"ok":true}']]);
    assert.deepEqual(receivedBin, [[11, [9, 8, 7]]]);
    assert.ok(scheduled.includes(11) && scheduled.includes(17), "both JSON and binary plugin events must schedule pump delay");

    // Teardown sends dispose, closes port, and removes iframe.
    player.teardownPlugin(el);
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(frameRemoved, true);
    assert.equal(toChild.at(-1)?.[0], "dispose");
  } finally {
    if (testEl) player.teardownPlugin(testEl);
    childPort?.close();
    globalThis.window = savedWindow;
    globalThis.document = savedDocument;
  }
});

test("pluginSandbox Player.stop() aborts listeners, disconnects observers, removes safeProbe, and clears Player.active", () => {
  const child = Object.create(Player.prototype);
  child.options = { pluginSandbox: true };
  child.ac = new AbortController();
  let observerDisconnected = false;
  child.disposables = [() => { observerDisconnected = true; }];
  let probeRemoved = false;
  child.safeProbe = { remove: () => { probeRemoved = true; } };
  let liveRemoved = false;
  child.live = { remove: () => { liveRemoved = true; } };
  child.fileOperations = new Map();
  child.requests = new Map();
  child.websockets = new Map();
  child.wasm = { nsh_stop: () => {} };
  child.mediaSessionDispose = () => {};
  child.releaseClasses = () => {};
  Player.active = child;

  child.stop();

  assert.equal(child.ac, null);
  assert.equal(observerDisconnected, true);
  assert.equal(probeRemoved, true);
  assert.equal(liveRemoved, true);
  assert.equal(Player.active, null);
  assert.equal(child.trapped, true);
  assert.equal(child.wasm, null);
  assert.equal(child.takesKeys(), false);
});

test("cursive edge joiners wrap DOM runs and links while keeping aria-label and copied selections clean", (t) => {
  const saved = ["getComputedStyle", "document", "getSelection"].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]);
  t.after(() => {
    for (const [k, d] of saved) d ? Object.defineProperty(globalThis, k, d) : delete globalThis[k];
  });
  globalThis.document = runDocument("https://site.test/app/");
  globalThis.document.createTextNode = (s) => ({ nodeType: 3, data: String(s) });

  const { player } = fakePlayer();
  player.siteBase = "https://site.test/app/";
  player.styleClass = () => null;
  player.lineBreaks = () => {};
  player.installLinkHover = () => {};

  // 1. `op_t` + `replaceRuns`: DOM text gets synthetic U+200D at joined edges,
  // while `_textLabel` and `aria-label` stay free of synthetic joiners.
  const attrs = new Map();
  let frag = null;
  const el = {
    _id: 9,
    _animation: {},
    attrs,
    style: {},
    children: [],
    childNodes: [],
    classList: { toggle() {} },
    getAttribute: (name) => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
    removeAttribute: (name) => attrs.delete(name),
    querySelectorAll: () => [],
    insertBefore(f) {
      frag = f;
      el.children = f.childNodes;
      el.childNodes = f.childNodes;
    },
  };
  player.view = () => el;
  // `[x, y, text, style, start, parts, after, height, rtl, spread, join]`
  const joinedRuns = [
    [80, 0, "ال", 0, 0, null, null, null, true, null, 2],
    [0, 0, "قطار", 1, 2, null, null, null, true, null, 1],
  ];
  player.op_t(["t", 9, 0, 0, 104, 24, joinedRuns, [null, null], true, null]);
  assert.equal(el._textLabel, "القطار");
  assert.equal(attrs.get("aria-label"), "القطار");
  assert.equal(frag.childNodes[0].textContent, "ال\u200d");
  assert.equal(frag.childNodes[0]._join, 2);
  assert.equal(frag.childNodes[1].textContent, "\u200dقطار");
  assert.equal(frag.childNodes[1]._join, 1);

  // 2. `updateRuns` updates synthetic joiners in place and clears them when unjoined.
  const makeLiveSpan = (text, join) => {
    const node = { nodeType: 3, data: ((join & 1) ? "\u200d" : "") + text + ((join & 2) ? "\u200d" : ""), nextSibling: null };
    return {
      className: "nsh-run nsh-rtl",
      style: {},
      firstChild: node,
      nextSibling: null,
      _join: join,
      classList: { contains: (c) => c === "nsh-run" },
      remove() {},
    };
  };
  const spans = [makeLiveSpan("ال", 2), makeLiveSpan("قطار", 1)];
  spans[0].nextSibling = spans[1];
  const liveEl = {
    _animation: {},
    children: spans,
    childNodes: spans,
    querySelectorAll: () => spans,
  };
  assert.equal(
    player.updateRuns(
      liveEl,
      0,
      0,
      [
        [93, 0, "ا", 0, 0, null, null, null, true],
        [0, 0, "لقطار", 1, 1, null, null, null, true],
      ],
      [null, null],
      null,
      null,
    ),
    true,
  );
  assert.equal(spans[0].firstChild.data, "ا");
  assert.equal(spans[0]._join, 0);
  assert.equal(spans[1].firstChild.data, "لقطار");
  assert.equal(spans[1]._join, 0);

  // 3. `fillRun` with inline links places synthetic U+200D at the outer edges of
  // edge link elements while interpreting `[from, to]` in clean text coordinates.
  const runEdgeLinks = globalThis.document.createElement("span");
  fillRun(
    runEdgeLinks,
    "قطار",
    [[0, 2, 0], [2, 4, 1]],
    [
      { node: 20, events: new Set(["onPress"]), address: "https://site.test/a" },
      { node: 21, events: new Set(["onPress"]), address: null },
    ],
    3,
  );
  assert.equal(runEdgeLinks._join, 3);
  assert.equal(runEdgeLinks.textContent, "\u200dقطار\u200d");
  assert.equal(runEdgeLinks.childNodes[0].localName, "a");
  assert.equal(runEdgeLinks.childNodes[0].textContent, "\u200dقط");
  assert.equal(runEdgeLinks.childNodes[1].localName, "span");
  assert.equal(runEdgeLinks.childNodes[1].textContent, "ار\u200d");

  const runMidLink = globalThis.document.createElement("span");
  fillRun(
    runMidLink,
    "قطار",
    [[1, 3, 0]],
    [{ node: 22, events: new Set(["onPress"]), address: "https://site.test/b" }],
    3,
  );
  assert.equal(runMidLink.textContent, "\u200dقطار\u200d");
  assert.equal(runMidLink.childNodes[0], "\u200dق");
  assert.equal(runMidLink.childNodes[1].textContent, "طا");
  assert.equal(runMidLink.childNodes[2], "ر\u200d");

  // 4. `selectedText` and `selectionStart` strip synthetic leading/trailing U+200D,
  // preserve user-authored emoji ZWJs (`👨‍👩‍👧‍👦`), and keep `_copyTexts` aligned.
  globalThis.getComputedStyle = () => ({ visibility: "visible" });
  const parent = {
    _copyTexts: [[2, "[icon]", 0, 0]],
    getBoundingClientRect: () => ({ top: 0, bottom: 24 }),
  };
  const copyRuns = [
    { _run: 0, _start: 0, _join: 2, textContent: "ال\u200d", parentNode: parent },
    { _run: 1, _start: 3, _join: 3, textContent: "\u200dق\u200d", parentNode: parent },
    { _run: 2, _start: 4, _join: 1, _after: "\n", textContent: "\u200dطار 👨‍👩‍👧‍👦", parentNode: parent },
  ];
  for (const r of copyRuns) r.contains = (node) => node === r;
  const area = {
    contains: (node) => node === area || copyRuns.includes(node),
    querySelectorAll: () => copyRuns,
    childNodes: copyRuns,
  };
  player.root = area;
  player.selectableText = () => true;
  player.areaOf = () => area;

  const pos = (node, off) => (node === area ? (off === 0 ? -1 : Infinity) : copyRuns.indexOf(node) * 1000 + off);
  class Range {
    setStart(node, offset) { [this.startContainer, this.startOffset] = [node, offset]; }
    setEnd(node, offset) { [this.endContainer, this.endOffset] = [node, offset]; }
    intersectsNode(run) {
      const base = copyRuns.indexOf(run) * 1000;
      return base <= pos(this.endContainer, this.endOffset)
        && base + run.textContent.length >= pos(this.startContainer, this.startOffset);
    }
    toString() { return "x".repeat(this.endOffset); }
  }
  globalThis.document.createRange = () => new Range();
  let selRange = new Range();
  globalThis.getSelection = () => ({ rangeCount: 1, isCollapsed: false, anchorNode: copyRuns[0], getRangeAt: () => selRange });

  // Full selection strips every synthetic joiner, keeps `[icon]` and keeps all 3 ZWJs in `👨‍👩‍👧‍👦`.
  selRange.setStart(copyRuns[0], 0);
  selRange.setEnd(copyRuns[2], copyRuns[2].textContent.length);
  assert.equal(player.selectedText(area, selRange), "ال[icon]قطار 👨‍👩‍👧‍👦\n");
  assert.equal(player.selectionStart(area), 0);

  // Partial selection starting at `'ل'` (DOM offset 1 in run 0) and ending after `'ط'`
  // (DOM offset 2 in run 2, after its leading synthetic U+200D).
  parent._copyTexts = null;
  selRange = new Range();
  selRange.setStart(copyRuns[0], 1);
  selRange.setEnd(copyRuns[2], 2);
  assert.equal(player.selectedText(area, selRange), "لقط");
  assert.equal(player.selectionStart(area), 1);

  // Starting after the leading synthetic U+200D of run 2, it is not counted in the start.
  selRange = new Range();
  selRange.setStart(copyRuns[2], 2);
  selRange.setEnd(copyRuns[2], 4);
  assert.equal(player.selectedText(area, selRange), "ار");
  assert.equal(player.selectionStart(area), 4);

  // Ending right before a trailing synthetic U+200D still counts as the end of the run (`_after`).
  copyRuns[0]._after = " ";
  selRange = new Range();
  selRange.setStart(copyRuns[0], 0);
  selRange.setEnd(copyRuns[0], 2);
  assert.equal(player.selectedText(area, selRange), "ال ");
});

test("textDrag and its temporary mending class clear on pointerup, pointercancel, blur, released move and reset", () => {
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  const savedGetSelection = globalThis.getSelection;
  const winListeners = new Map();
  const addWin = (type, fn, opts) => {
    const list = winListeners.get(type) ?? [];
    list.push([fn, Boolean(typeof opts === "boolean" ? opts : opts?.capture)]);
    winListeners.set(type, list);
  };
  const removeWin = (type, fn, opts) => {
    const capture = Boolean(typeof opts === "boolean" ? opts : opts?.capture);
    const list = winListeners.get(type);
    if (!list) return;
    winListeners.set(type, list.filter(([f, c]) => !(f === fn && c === capture)));
  };
  const emitWin = (type, event = {}) => {
    for (const [fn] of [...(winListeners.get(type) ?? [])]) fn(event);
  };
  const scrollListeners = () => (winListeners.get("scroll") ?? []).filter(([, c]) => c).length;
  const makeNode = (classes = [], parent = null) => {
    const set = new Set(classes);
    const listeners = [];
    const node = {
      parentElement: parent,
      listeners,
      classList: {
        add: (...names) => { for (const n of names) set.add(n); },
        remove: (...names) => { for (const n of names) set.delete(n); },
        contains: (name) => set.has(name),
      },
      addEventListener: (type, fn) => listeners.push([type, fn]),
      append() {},
      querySelector: () => null,
      closest(sel) {
        const parts = sel.split(",").map((s) => s.trim());
        for (let cur = this; cur; cur = cur.parentElement) {
          for (const p of parts) {
            if (p.startsWith(".") && cur.classList?.contains(p.slice(1))) return cur;
          }
        }
        return null;
      },
    };
    return node;
  };
  const root = makeNode(["nsh-root"]);
  const textEl = makeNode(["nsh-selectable"], root);
  const runEl = makeNode(["nsh-run"], textEl);
  const fieldEl = makeNode(["nsh-field"], root);
  root.contains = (el) => el === root || el === textEl || el === runEl || el === fieldEl;
  textEl.querySelector = (sel) => (sel === ":scope > .nsh-run" ? runEl : null);

  let hitEl = textEl;
  let efpCalls = 0;
  let caretHit = null;
  let lastSelection = null;
  globalThis.window = { addEventListener: addWin, removeEventListener: removeWin };
  globalThis.document = {
    addEventListener: () => {},
    createElement: (tag) => fakeElement(tag),
    elementFromPoint: () => { efpCalls++; return hitEl; },
    caretPositionFromPoint: () => caretHit,
  };
  const sel = {
    rangeCount: 1,
    anchorNode: runEl,
    anchorOffset: 0,
    focusNode: runEl,
    focusOffset: 0,
    setBaseAndExtent(a, ao, f, fo) {
      this.anchorNode = a; this.anchorOffset = ao;
      this.focusNode = f; this.focusOffset = fo;
      lastSelection = [a, ao, f, fo];
    },
  };
  globalThis.getSelection = () => sel;
  runEl.contains = (n) => n === runEl;
  try {
    const { player } = fakePlayer();
    player.root = root;
    player.installFileDrop = () => {};
    player.pointers = new Map();
    player.mouseTracked = new Set();
    player.wheelTracked = new Set();
    player.views = new Map();
    player.stop = () => {};
    player.audioDispose = () => {};
    player.askBeforeLeaving = () => {};
    player.watchPageEnd = () => {};
    player.resetHistory = () => {};
    let mends = 0;
    player.mendTextSelection = () => { mends++; return false; };

    player.installInput();

    const startDrag = () => {
      fire(root, "pointerdown", {
        type: "pointerdown", pointerType: "mouse", button: 0, buttons: 1,
        clientX: 10, clientY: 10, target: runEl,
      });
      assert.deepEqual(player.textDrag, { from: [10, 10], to: [10, 10], anchor: null });
      assert.equal(scrollListeners(), 1, "active drag attaches capture scroll listener");
    };

    // Pressing on an input field does not start a text drag.
    fire(root, "pointerdown", {
      type: "pointerdown", pointerType: "mouse", button: 0, buttons: 1,
      clientX: 5, clientY: 5, target: fieldEl,
    });
    assert.equal(player.textDrag, null);
    assert.equal(scrollListeners(), 0);

    // Moving over blank text background sets .nsh-mending and mends once,
    // reusing e.target without calling elementFromPoint when e.target is a DOM node;
    // moving back onto a run removes .nsh-mending.
    startDrag();
    efpCalls = 0;
    hitEl = textEl;
    emitWin("mousemove", { type: "mousemove", buttons: 1, clientX: 300, clientY: 40, target: textEl });
    assert.equal(efpCalls, 0, "mousemove with DOM target skips elementFromPoint");
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    assert.equal(player._mendingText, textEl);
    assert.equal(mends, 1);

    // A scroll while pointer stays over blank space mends again; a scroll that
    // brings a run under the stationary pointer clears .nsh-mending.
    hitEl = textEl;
    emitWin("scroll", {});
    assert.equal(mends, 2);
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    hitEl = runEl;
    caretHit = { offsetNode: runEl, offset: 4 };
    runEl.getBoundingClientRect = () => ({ left: 0, top: 20, right: 200, bottom: 46 });
    emitWin("scroll", {});
    assert.equal(textEl.classList.contains("nsh-mending"), false);
    assert.equal(player._mendingText, null);
    assert.deepEqual(lastSelection, [runEl, 0, runEl, 4], "exiting mending over a run advances focus to it");

    // Non-mouse pointercancel does not cancel an active mouse textDrag.
    hitEl = textEl;
    emitWin("mousemove", { type: "mousemove", buttons: 1, clientX: 320, clientY: 40 });
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    emitWin("pointercancel", { type: "pointercancel", pointerType: "touch" });
    assert.notEqual(player.textDrag, null);
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    assert.equal(scrollListeners(), 1);

    // Mouse pointercancel clears textDrag, .nsh-mending and the scroll listener without mending.
    const beforeCancelMends = mends;
    emitWin("pointercancel", { type: "pointercancel", pointerType: "mouse" });
    assert.equal(player.textDrag, null);
    assert.equal(player._mendingText, null);
    assert.equal(textEl.classList.contains("nsh-mending"), false);
    assert.equal(scrollListeners(), 0);
    assert.equal(mends, beforeCancelMends);

    // Window blur clears textDrag, .nsh-mending and the scroll listener.
    startDrag();
    hitEl = textEl;
    emitWin("mousemove", { type: "mousemove", buttons: 1, clientX: 330, clientY: 40 });
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    emitWin("blur", {});
    assert.equal(player.textDrag, null);
    assert.equal(player._mendingText, null);
    assert.equal(textEl.classList.contains("nsh-mending"), false);
    assert.equal(scrollListeners(), 0);

    // A move with the primary button no longer held (missed pointerup) clears textDrag.
    startDrag();
    hitEl = textEl;
    emitWin("mousemove", { type: "mousemove", buttons: 1, clientX: 340, clientY: 40 });
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    emitWin("pointermove", { type: "pointermove", pointerType: "mouse", buttons: 0, clientX: 350, clientY: 40 });
    assert.equal(player.textDrag, null);
    assert.equal(textEl.classList.contains("nsh-mending"), false);
    assert.equal(scrollListeners(), 0);

    // Reset clears any in-flight textDrag, .nsh-mending and the scroll listener.
    startDrag();
    hitEl = textEl;
    emitWin("mousemove", { type: "mousemove", buttons: 1, clientX: 360, clientY: 40 });
    assert.equal(textEl.classList.contains("nsh-mending"), true);
    player.reset();
    assert.equal(player.textDrag, null);
    assert.equal(player._mendingText, null);
    assert.equal(textEl.classList.contains("nsh-mending"), false);
    assert.equal(scrollListeners(), 0);
  } finally {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
    if (savedGetSelection === undefined) delete globalThis.getSelection;
    else globalThis.getSelection = savedGetSelection;
  }
});

test("dragAnchor caches the initial caret, honors Shift-click, and invalidates on detached or shortened DOM", () => {
  const savedWindow = globalThis.window;
  const savedDocument = globalThis.document;
  globalThis.window = { addEventListener: () => {}, removeEventListener: () => {} };
  let efpCalls = 0;
  globalThis.document = { elementFromPoint: () => { efpCalls++; return null; } };
  try {
    const { player } = fakePlayer();
    const textNode = { nodeType: 3, data: "hello world", isConnected: true };
    const root = { contains: (n) => n === textNode };
    player.root = root;

    // A cached live text node is returned without re-querying elementFromPoint.
    const drag = { from: [10, 10], to: [20, 20], anchor: [textNode, 5] };
    assert.deepEqual(player.dragAnchor(drag), [textNode, 5]);
    assert.equal(efpCalls, 0);

    // Shortening the text node past the cached offset invalidates the cache.
    textNode.data = "hi";
    assert.equal(player.dragAnchor(drag), null);
    assert.equal(drag.anchor, null);

    // Detaching the node (e.g. replaceRuns during a drag) invalidates the cache.
    textNode.data = "hello world";
    textNode.isConnected = false;
    const drag2 = { from: [10, 10], to: [20, 20], anchor: [textNode, 5] };
    assert.equal(player.dragAnchor(drag2), null);
    assert.equal(drag2.anchor, null);

    // A node removed from this player's root also invalidates the cache.
    textNode.isConnected = true;
    player.root = { contains: () => false };
    const drag3 = { from: [10, 10], to: [20, 20], anchor: [textNode, 5] };
    assert.equal(player.dragAnchor(drag3), null);
    assert.equal(drag3.anchor, null);

    // Shift+pointerdown in blank space leaves anchor null so existing selection anchor stays intact.
    const blankEl = {
      closest: (s) => (s.includes(".nsh-selectable") ? blankEl : null),
      querySelector: (s) => (s === ":scope > .nsh-run" ? {} : null),
    };
    player.root = { contains: (n) => n === blankEl };
    player.editable = () => true;
    player.textDragPointer({
      type: "pointerdown", pointerType: "mouse", button: 0, buttons: 1, shiftKey: true,
      clientX: 300, clientY: 20, target: blankEl,
    });
    assert.equal(player.textDrag.anchor, null);
    player.clearTextDrag();
  } finally {
    if (savedWindow === undefined) delete globalThis.window;
    else globalThis.window = savedWindow;
    if (savedDocument === undefined) delete globalThis.document;
    else globalThis.document = savedDocument;
  }
});
