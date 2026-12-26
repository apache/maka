export { createHost } from "./host.js";
export { createStandard } from "./standard.js";
export { createResource } from "./resource.js";
export { createLists } from "./list.js";
export { Values } from "./values.js";
export { createReactive } from "./reactive.js";
export { createModules } from "./modules.js";
export { createDom } from "./dom.js";
export { createComponents } from "./components.js";
export { createGestures } from "./gesture.js";
export { createCanvas } from "./canvas.js";
export { createAnimation } from "./animation.js";
export { createNavigation } from "./navigation.js";
export { createKeymap } from "./keymap.js";
export { createEnvironment } from "./environment.js";
export { createI18n } from "./i18n.js";
export { installTesting } from "./testing.js";
export { installFetch } from "./fetch.js";
export { createHot } from "./hot.js";
export { createBackHandler } from "./back.js";
export { configureAddress } from "./address.js";


// Public wrappers must share the app's Function/Error/Promise intrinsics.
export function configureAPIs(nsh, modules, dom, active, env, page = {}) {
  nsh.nextTick = (callback, ...args) => {
    if (typeof callback !== "function") throw new TypeError("nextTick: callback must be a function");
    queueMicrotask(() => { if (active()) callback(...args); });
  };
  const JSON_DEPTH = 64;
  const JSON_ENTRIES = 1048576;
  const JSON_BYTES = 8 * 1024 * 1024;
  const utf8Encoder = typeof TextEncoder === "function" ? new TextEncoder() : null;
  const utf8ByteLength = (str) => (utf8Encoder ? utf8Encoder.encode(str).byteLength : str.length);
  const chargeBudget = (budget, addEntries, addBytes) => {
    if (addEntries > JSON_ENTRIES - budget.entries) {
      throw new RangeError("inputAction: captured JSON exceeds 1048576 entries");
    }
    budget.entries += addEntries;
    if (addBytes > JSON_BYTES - budget.bytes) {
      throw new RangeError("inputAction: captured JSON exceeds 8 MiB");
    }
    budget.bytes += addBytes;
  };
  const chargeString = (budget, str) => {
    const rawBytes = utf8ByteLength(str);
    let escapes = 0;
    for (let i = 0; i < str.length; i++) {
      const code = str.charCodeAt(i);
      if (code === 0x22 || code === 0x5c || code === 0x08 || code === 0x09 || code === 0x0a || code === 0x0c || code === 0x0d) {
        escapes += 1;
      } else if (code < 0x20) {
        escapes += 5;
      }
    }
    chargeBudget(budget, 0, rawBytes + 2 + escapes);
    return str;
  };
  const freezeCapture = (value, depth, budget) => {
    if (depth > JSON_DEPTH) throw new RangeError("inputAction: captured JSON exceeds 64 levels");
    if (value === null) {
      chargeBudget(budget, 0, 4);
      return null;
    }
    if (typeof value === "boolean") {
      chargeBudget(budget, 0, value ? 4 : 5);
      return value;
    }
    if (typeof value === "number") {
      if (!Number.isFinite(value)) {
        chargeBudget(budget, 0, 4);
        return null;
      }
      const normalized = Object.is(value, -0) ? 0 : value;
      chargeBudget(budget, 0, String(normalized).length);
      return normalized;
    }
    if (typeof value === "string") {
      return chargeString(budget, value);
    }
    if (Array.isArray(value)) {
      const len = value.length;
      chargeBudget(budget, len, 2 + Math.max(0, len - 1));
      const out = new Array(len);
      for (let i = 0; i < len; i++) {
        const item = value[i];
        if (item === undefined || typeof item === "function" || typeof item === "symbol") {
          chargeBudget(budget, 0, 4);
          out[i] = null;
        } else if (typeof item === "bigint") {
          throw new TypeError("inputAction: bigint is not supported");
        } else {
          out[i] = freezeCapture(item, depth + 1, budget);
        }
      }
      return Object.freeze(out);
    }
    if (typeof value === "object") {
      const keys = Object.keys(value);
      chargeBudget(budget, keys.length, 2);
      keys.sort();
      const out = {};
      let fieldCount = 0;
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        const desc = Object.getOwnPropertyDescriptor(value, key);
        if (!desc || !desc.enumerable) continue;
        const item = "value" in desc ? desc.value : value[key];
        if (item === undefined || typeof item === "function" || typeof item === "symbol") continue;
        if (typeof item === "bigint") throw new TypeError("inputAction: bigint is not supported");
        chargeBudget(budget, 0, 1 + (fieldCount > 0 ? 1 : 0));
        chargeString(budget, key);
        out[key] = freezeCapture(item, depth + 1, budget);
        fieldCount += 1;
      }
      return Object.freeze(out);
    }
    chargeBudget(budget, 0, 4);
    return null;
  };
  const INPUT_ACTION_TAG = Symbol("nsh.inputAction");
  nsh.inputAction = function inputAction(handler, args) {
    if (typeof handler !== "function" || handler[INPUT_ACTION_TAG]) {
      throw new TypeError("inputAction: handler must be a function other than an inputAction");
    }
    if (
      arguments.length < 2 ||
      args === undefined ||
      typeof args === "function" ||
      typeof args === "symbol" ||
      typeof args === "bigint"
    ) {
      throw new TypeError("inputAction: unsupported captured argument");
    }
    const budget = { entries: 0, bytes: 0 };
    const snapshot = freezeCapture(args, 0, budget);
    const serialized = JSON.stringify(snapshot);
    if (typeof serialized !== "string" || utf8ByteLength(serialized) > JSON_BYTES) {
      throw new RangeError("inputAction: captured JSON exceeds 8 MiB");
    }
    const wrapped = () => handler(snapshot);
    wrapped[INPUT_ACTION_TAG] = true;
    return wrapped;
  };
  const process = modules.exports.get("process");
  if (process) { process.nextTick = nsh.nextTick; if (process.default) process.default.nextTick = nsh.nextTick; }
  const desktop = modules.exports.get("nsh/desktop");
  // The browser is the app's one surface: there are no windows. `<Window>`
  // renders its content while open, the window readers report none
  // (`currentWindow()` throws, as on mobile), and `Window.open` throws.
  const windowOpen = props => {
    const open = props.open;
    return open === undefined || open === null ? props.defaultOpen !== false : Boolean(open);
  };
  const Window = Object.assign(
    props => () => (windowOpen(props) ? props.children : null),
    {
      open() {
        const error = new Error("Window.open: windows of the app's own open on the desktops (`isAvailable`)");
        error.code = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
        throw error;
      },
      get: () => null,
    },
  );
  if (desktop) Object.assign(desktop, {
    isAvailable: false, titleBar: env.titleBar, Window,
    currentWindow() {
      const error = new Error("currentWindow(): there is no window here: on iOS, Android, the web and the terminal a <Window> renders its content in the app's one surface");
      error.code = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
      throw error;
    },
    windows: () => [], focusedWindow: () => null,
    windowState: () => null, displays: () => [],
    Menu: { setApplicationMenu() {}, popup: () => Promise.resolve() },
    Tray: { set() {} },
    GlobalShortcut: { register: () => Promise.resolve(false), unregister() {}, unregisterAll() {} },
  });
  for (const [name, tag] of Object.entries({View:"view",Text:"text",Scroll:"scroll",Overlay:"overlay",Image:"image",WebView:"webview",Video:"video",Shader:"shader"})) {
    const Component = props => {const node = dom.rt.element(tag);dom.rt.spread(node,props);if ("children" in props) dom.rt.insert(node,()=>props.children);return node;};
    nsh[name] = Object.assign(Component, nsh[name]);
  }
  nsh.nativeComponent = (name, spec = {}) => (props = {}) => {
    const node = dom.rt.element("native");
    dom.rt.prop(node, "component", name);
    const own = new Set(spec.props ?? []), eventNames = new Set((spec.events ?? []).map(name => "on" + name[0].toUpperCase() + name.slice(1)));
    const forwarded = new Proxy(props, { ownKeys: target => Reflect.ownKeys(target).filter(key => key !== "children" && !own.has(key) && !eventNames.has(key)), getOwnPropertyDescriptor: () => ({ configurable: true, enumerable: true }) });
    dom.rt.spread(node, forwarded);
    for (const key of own) dom.rt.bindProp(node, "$" + key, () => props[key]);
    if (eventNames.size) dom.rt.prop(node, "onNativeEvent", event => {
      const handler = props["on" + event.name[0].toUpperCase() + event.name.slice(1)];
      if (typeof handler === "function") handler(event.data);
    });
    return node;
  };
  // A GPU view is the core's `gpuview` with its renderer's name: its own
  // props and events go to and come from the renderer, as a native
  // component's; its children show over what it draws.
  nsh.gpuView = (name, spec = {}) => (props = {}) => {
    const node = dom.rt.element("gpuview");
    dom.rt.prop(node, "component", name);
    const own = new Set(spec.props ?? []), eventNames = new Set((spec.events ?? []).map(name => "on" + name[0].toUpperCase() + name.slice(1)));
    const forwarded = new Proxy(props, { ownKeys: target => Reflect.ownKeys(target).filter(key => key !== "children" && !own.has(key) && !eventNames.has(key)), getOwnPropertyDescriptor: () => ({ configurable: true, enumerable: true }) });
    dom.rt.spread(node, forwarded);
    for (const key of own) dom.rt.bindProp(node, "$" + key, () => props[key]);
    if (eventNames.size) dom.rt.prop(node, "onNativeEvent", event => {
      const handler = props["on" + event.name[0].toUpperCase() + event.name.slice(1)];
      if (typeof handler === "function") handler(event.data);
    });
    if ("children" in props) dom.rt.insert(node, () => props.children);
    return node;
  };
  nsh.MediaSurface = nsh.gpuView("nsh/media-surface", { props: ["trackId", "fit", "mirror"] });
  nsh.nativeModule = specifier => { const namespace = modules.exports.get(specifier); if (!namespace) throw new Error(`unknown native module ${specifier}`); return namespace; };

  const mobile = modules.exports.get("nsh/mobile") ?? {};
  mobile.InputAccessoryView = () => null; // Off-iOS behavior, in the app realm.
  modules.exports.set("nsh/mobile", mobile);
  const base = modules.exports.get("nsh/base");
  if (base) base.Input = props => { const node = dom.rt.element("input"); dom.rt.spread(node, props); return node; };
}
