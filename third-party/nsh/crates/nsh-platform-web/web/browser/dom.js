// The JSX facade delegates node ownership, value reconciliation, prop
// decoding and layout operations to Rust.
const PLATFORM_PROPS = new Set(["ios", "android", "macos", "windows", "desktop", "web"]);
// The element props a function may give (a development bundle's component
// is its hot proxy's memo): followed as bound props.
const FOLLOWED = new Set(["tooltip", "dragPreview"]);

export function createDom(invoke, values, reactive, live, wake) {
  const handlers = new WeakMap(), owners = new WeakMap(), heldProps = new WeakMap(), platformKeys = new WeakMap();
  const ownedNodes = new Map();
  let touches, measure, hot, platform, base;
  const prototype = Object.create(null);
  for (const name of ["focus", "blur", "requestPointerLock", "exitPointerLock", "clearSelection", "selectAll", "scrollTo", "zoomTo", "scrollToIndex", "scrollToEnd", "reveal", "reload", "goBack", "goForward", "stopLoading", "injectJavaScript", "postMessage", "postBinary", "insertText", "commitComposition", "sendInput", "load", "seek", "captureFrame"]) {
    prototype[name] = function (argument) { const id = values.nodeIds.get(this); if (id === undefined) throw new TypeError("nsh: not a node"); return call(314, [id, name, argument]); };
  }
  // A page's web view is an iframe whose document the app may not read:
  // `evaluate` rejects here, as `WebView.evaluateAvailable()` says.
  prototype.evaluate = async function (script, options) {
    if (typeof script !== "string") throw new TypeError("evaluate expects a script string");
    if (options !== undefined && (options === null || typeof options !== "object")) throw new TypeError("evaluate's options must be an object");
    if (!values.nodeIds.has(this)) throw new TypeError("nsh: not a node");
    const error = new Error("web views evaluate no scripts here");
    error.code = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
    throw error;
  };
  prototype.setSelection = function (start, end = start) { return call(314, [values.nodeIds.get(this), "setSelection", { start: Number(start), end: Number(end) }]); };
  prototype.command = function (name, args) { return call(314, [values.nodeIds.get(this), "native", { name, args }]); };
  // A layout animation of this node's change whose `update` phase is
  // `transition` (an empty phase when it is not an object), as nsh-js sends it.
  prototype.animateLayout = function (transition) { const id = values.nodeIds.get(this); if (id === undefined) throw new TypeError("nsh: not a node"); return call(314, [id, "layoutAnimation", { update: Object(transition) === transition ? transition : {} }]); };
  prototype.scrollToOffset = function (options) { return this.scrollTo({ x: options?.offset, y: options?.offset, animated: options?.animated }); };
  prototype.measure = function () { return measure(this); };
  prototype.measureScrollPosition = function () { return measure(this, "scrollPosition"); };
  const finalizers = new FinalizationRegistry(id => {
    if (live() && !values.closed) { invoke(307, [id]); values.nodes.delete(id); wake(); }
  });
  values.releaseNode = id => {
    const target = values.nodes.get(id)?.deref();
    values.nodes.delete(id);
    if (target) {
      finalizers.unregister(target);
      handlers.delete(target);
      heldProps.delete(target);
      owners.delete(target);
      platformKeys.delete(target);
    }
  };
  const node = (id, text = false) => {
    const existing = values.nodes.get(id)?.deref();
    if (existing) return existing;
    const value = Object.create(prototype);
    values.nodeIds.set(value, id);
    const owner = reactive.getOwner();
    owners.set(value, owner);
    values.nodes.set(id, new WeakRef(value));
    if (id !== 1) {
      finalizers.register(value, id, value);
      if (owner && typeof reactive.cleanup === "function") {
        // Nodes created under a reactive owner (including a re-running
        // renderEffect/memo) are marked disposed on cleanup and released once
        // detached and the outermost call unwinds; caching and re-inserting
        // such a node across batches is therefore rejected as a released node.
        const key = values.accessorKey ? values.accessorKey(owner[0], owner[1]) : `${owner[0]}:${owner[1]}`;
        let list = ownedNodes.get(key);
        if (!list) {
          list = [];
          ownedNodes.set(key, list);
          reactive.cleanup(() => {
            ownedNodes.delete(key);
            if (live() && !values.closed && list.length) invoke(317, [list]);
          });
        }
        list.push(id);
      }
    }
    return value;
  };
  values.makeNode = node;
  const root = node(1);
  const call = (op, args) => {
    if (!live()) throw new Error("the app was disposed");
    const result = invoke(op, args);
    wake();
    return result;
  };
  const ref = (target, node, name) => {
    if (values.signals.has(target)) { target.set(node); return true; }
    if (values.memos.has(target)) throw new TypeError("a ref cannot be a memo, which is read-only");
    if (typeof target === "function") { reactive.untracked(() => target(node)); return true; }
    if (typeof name === "string") throw new TypeError(`ref={${name}}: binding cannot be assigned and is neither a signal nor a function`);
    return false;
  };
  const prop = (node, name, value) => {
    if (name === "children") return;
    // A write of a name a platform prop set: the platform prop sets it
    // again even when unchanged (`platformProps` marks its own writes fresh).
    const shadowed = platformKeys.get(node);
    if (shadowed?.has(name)) shadowed.set(name, true);
    if (touches?.isProp(name)) { touches.set(node,name,value,owners.get(node)); return; }
    if (name === "panActivation") touches?.gate(node,value);
    if (name === "ref") { ref(value, node); return; }
    // A `tooltip` or `dragPreview` given by a function (in a development
    // bundle an app's component is its hot proxy's memo) follows what it
    // gives, as QuickJS' renderer does (`followed` in nsh-js' `dom.rs`).
    if (FOLLOWED.has(name) && typeof value === "function") { bindProp(node, name, value); return; }
    if (/^on[A-Z]/.test(name)) {
      let events = handlers.get(node);
      if (!events) handlers.set(node, events = new Map());
      if (typeof value === "function") events.set(name, value); else events.delete(name);
      call(305, [node, name, typeof value === "function"]);
      return;
    }
    // The browser's selection menu cannot take the app's items.
    if (name === "selectionMenu") return;
    if (PLATFORM_PROPS.has(name)) { platformProps(node, name, value); return; }
    call(303, [node, name, value]);
    hold(node, name, value);
  };
  const hold = (node, name, value) => {
    let held = heldProps.get(node);
    if (!held) heldProps.set(node, held = new Map());
    if (value === undefined || value === null) held.delete(name); else held.set(name, value);
  };
  // The props of this platform's object (`web`, and `desktop` in the
  // desktop idiom) are set as the element's own, those its previous object
  // had and this one has not unset; the other platforms' are ignored, as
  // QuickJS' renderer does (`platform_props` in nsh-js' `dom.rs`). An
  // unchanged key is set again only when it is a followed `tooltip`
  // function (or `dragPreview`) or a base prop of the same name wrote over it.
  const platformProps = (node, name, value) => {
    const previous = heldProps.get(node)?.get(name);
    hold(node, name, value);
    if (!(name === "desktop" ? platform?.desktop : name === platform?.os)) return;
    let keys = platformKeys.get(node);
    if (!keys) platformKeys.set(node, keys = new Map());
    const old = previous !== null && typeof previous === "object" ? previous : {};
    const set = (key, value) => {
      const full = name === "windows" ? `windows.${key}` : key;
      const same = Object.hasOwn(old, key) && old[key] === value;
      if (same && keys.get(full) === false && !(FOLLOWED.has(key) && typeof value === "function")) return;
      prop(node, full, value);
      if (value === undefined) keys.delete(full); else keys.set(full, false);
    };
    const next = value !== null && typeof value === "object" ? value : {};
    for (const key of Object.keys(old)) if (!Object.hasOwn(next, key)) set(key, undefined);
    for (const key of Object.keys(next)) set(key, next[key]);
  };
  const dynamic = (value, depth = 0) => typeof value === "function" || (depth < 64 && Array.isArray(value) && value.some(item => dynamic(item, depth + 1)));
  // Array results may be mutated in place and re-notified via `signal(arr, { equals: false })`,
  // so an item memo must not suppress updates by array identity.
  const itemEquals = (a, b) => !Array.isArray(a) && Object.is(a, b);
  // The memos a list's rows own (`own`): read as they are, with no memo
  // of their own.
  const owned = new WeakSet();
  const memoize = (value, depth = 0) => {
    if (typeof value === "function") return owned.has(value) ? value : itemMemo(value);
    if (depth < 64 && Array.isArray(value) && dynamic(value, depth)) {
      return value.map(item => memoize(item, depth + 1));
    }
    return value;
  };
  const itemMemo = fn => reactive.computed(() => memoize(fn()), { equals: itemEquals });
  // What a row renders, each function of it given a memo the row owns.
  const own = (value, depth = 0) => {
    if (typeof value === "function") {
      if (owned.has(value)) return value;
      const memo = itemMemo(value);
      owned.add(memo);
      return memo;
    }
    if (depth < 64 && Array.isArray(value) && dynamic(value, depth)) {
      return value.map(item => own(item, depth + 1));
    }
    return value;
  };
  // As QuickJS's insert (Solid's insertExpression): a returned function gets
  // an effect of its own and each function of an array a memo of its own;
  // tracked by the outer effect, what they read would make the components again.
  const insertInto = (parent, value, before = null, clear = false) => {
    let previous = [];
    const show = value => { previous = call(308, [parent, value, previous, before]); };
    if (clear && typeof reactive.cleanup === "function") {
      reactive.cleanup(() => { if (live() && previous.length) show(null); });
    }
    const run = value => {
      if (typeof value === "function") {
        value = value();
        if (typeof value === "function") { reactive.renderEffect(() => run(value)); return; }
      }
      if (Array.isArray(value) && dynamic(value)) { const items = memoize(value); reactive.renderEffect(() => show(items)); }
      else show(value);
    };
    reactive.renderEffect(() => run(value));
  };
  const insert = (parent, value, before = null) => insertInto(parent, value, before, false);
  const append = (parent, child) => {
    if (values.nodeIds.has(child)) call(302, [parent, child, null]);
    else insert(parent, child);
  };
  const bindProp = (node, name, read) => reactive.renderEffect(() => prop(node, name, read()));
  // A static subtree the compiler packed, `[tag, props, ...children]` (a
  // child a nested array or raw text), made node by node as `element`,
  // `prop`, `text` and `append` make it: QuickJS' renderer sends each
  // instance as one op instead (`template` in nsh-js' `dom.rs`).
  const template = desc => ({ desc });
  const make = desc => {
    if (typeof desc === "string") return call(301, [desc]);
    const node = call(300, [desc[0]]);
    const props = desc[1];
    if (props) for (const name of Object.keys(props)) prop(node, name, props[name]);
    const children = desc.slice(2).map(make);
    for (const child of children) append(node, child);
    return node;
  };
  const clone = t => make(t.desc);
  const component = (Component, props) => reactive.untracked(() => Component(props));
  const cond = (when, then, otherwise) => {
    const condition = reactive.computed(() => Boolean(when()));
    return reactive.computed(() => {
      const render = condition() ? then : otherwise;
      return typeof render === "function" ? reactive.untracked(render) : undefined;
    });
  };
  const each = (source, render, key) => {
    const id = call(310, []);
    reactive.cleanup(() => call(312, [id]));
    // A function a row renders (an `<If>` whose branch is an expression)
    // gets a memo under the row's root, as QuickJS' rows do
    // (`own_row_output` in nsh-js' `dom.rs`): called by the list's memo,
    // the nodes it makes would be made again whenever a row came or went.
    // The list's parent reads the memo as it is (`owned`).
    const factory = (value, position) => {
      const item = reactive.signal(value), index = reactive.signal(position);
      return reactive.root(dispose => {
        try { return { item, index, dispose, output: own(render(item, index)) }; }
        catch (error) { dispose(); throw error; }
      });
    };
    return reactive.computed(() => {
      const items = source();
      return reactive.untracked(() => call(311, [id, items, factory, key]));
    });
  };
  const merge = (...sources) => new Proxy(Object.create(null), {
    get(_, name) {
      for (let i = sources.length - 1; i >= 0; i--) {
        const source = typeof sources[i] === "function" ? sources[i]() : sources[i];
        if (source && name in source) return source[name];
      }
    },
    // `"children" in props` (components with a children slot) asks the
    // sources, not the empty target.
    has(_, name) {
      return sources.some(source => {
        const value = typeof source === "function" ? source() : source;
        return value != null && name in value;
      });
    },
    ownKeys() { return [...new Set(sources.flatMap(source => Reflect.ownKeys((typeof source === "function" ? source() : source) ?? {})))]; },
    getOwnPropertyDescriptor(_, name) { return { enumerable: true, configurable: true }; },
  });
  // A spread that changes (`{...props()}`) is a function returning the
  // props: called in the effect, which follows what it reads.
  const spread = (node, source) => {
    let keys = [];
    reactive.renderEffect(() => {
      const props = typeof source === "function" ? source() ?? {} : source;
      const next = Object.keys(props);
      for (const key of keys) if (!next.includes(key)) prop(node, key, undefined);
      for (const key of next) prop(node, key, props[key]);
      keys = next;
    });
  };
  let dispose;
  return {
    setMeasure(value) { measure = value; },
    setTouches(value) { touches = value; },
    setPlatform(value) { platform = value; },
    setHot(value) { hot = value; },
    // What `import.meta.url` resolves against: the page's base as the
    // player started (`player.baseURL`), not the realm's document's.
    setBase(value) { base = value; },
    rootProp: (name, value) => prop(root, name, value),
    listen(node, name, value) {
      let events = handlers.get(node);
      if (!events) handlers.set(node, events = new Map());
      if (typeof value === "function") events.set(name, value); else events.delete(name);
      call(309, [node, name, typeof value === "function"]);
    },
    rt: { element: tag => call(300, [tag]), text: value => call(301, [String(value)]),
      prop, bindProp, insert, append, component, cond, each, merge, spread,
      metaUrl: path => new URL(path, base ?? document.baseURI).href,
      assetUrl: (uri, base) => {
        if (base == null) return uri;
        if (!uri.startsWith("asset:/")) throw new TypeError("imported asset must use a canonical asset:/ URI");
        const url = new URL(base);
        if (!url.pathname.startsWith("/")) throw new TypeError("module asset directory must be a hierarchical URL");
        url.pathname = `${url.pathname.replace(/\/$/, "")}/${uri.slice(7).split("/").map(encodeURIComponent).join("/")}`;
        return url.href;
      },
      ref, template, clone,
    },
    mount(App, props) {
      // A hot update running the module again keeps what it mounted.
      const kept = hot?.reuse(App, props);
      if (kept) return kept;
      dispose?.();
      let stop;
      // Undoes this mount only: hot updates undo a module's earlier mounts
      // after it mounted anew.
      const unmount = () => {
        const release = stop;
        stop = null;
        if (dispose === unmount) dispose = null;
        release?.();
      };
      const input = props !== null && (typeof props === "object" || typeof props === "function") ? props : {};
      reactive.root(release => { stop = release; dispose = unmount; insertInto(root, component(App, input), null, true); });
      hot?.rendered(App, unmount);
      return unmount;
    },
    event(id, name, payload) {
      if (name === "onTouch" && touches) return touches.dispatch(payload);
      const target = values.nodes.get(id)?.deref();
      const handler = target && handlers.get(target)?.get(name);
      if (handler) reactive.batch(() => reactive.runWithOwner(owners.get(target), () => reactive.untracked(() => reactive.protect(() => handler(payload)))));
    },
    dispose() { const stop = dispose; dispose = null; stop?.(); },
  };
}
