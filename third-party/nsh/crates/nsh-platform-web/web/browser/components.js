import { itemsProps } from "./list.js";
// Rust component descriptors supply the public props, slots and ref API.

// What the signal of lazy children holds, instead of `true`, once their
// component reported that it closed and before it is gone.
const CLOSING = 2;

export function createComponents(invoke, values, reactive, dom, wake) {
  // Queues work for the core, which only a pump of the engine takes: the app may be in a timer of the browser's,
  // which nothing pumps after.
  const write = (op, args) => { const result = invoke(op, args); wake(); return result; };
  const states = new WeakMap();
  const handler = name => "on" + name[0].toUpperCase() + name.slice(1);
  // Props each read from the latest value of `read` (a method bound to it).
  const propsOf = read => new Proxy({}, {
    get(_, key) { const value = read(); const field = value == null ? undefined : value[key]; return typeof field === "function" ? field.bind(value) : field; },
    has(_, key) { const value = read(); return value != null && key in Object(value); },
    getPrototypeOf() { const value = read(); return value == null ? null : Object.getPrototypeOf(Object(value)); },
  });
  // `props.children` while `shown` is truthy, not read again while the
  // component closes (`lazy_children` in nsh-js): `user.set(null)` closes
  // `<Sheet open={user() !== null}>{card(user()!)}</Sheet>`, whose child
  // has no user to show then. The child stays as it is until the component
  // is gone, or is read again when it opens again before.
  const lazyChildren = (props, shown) => {
    const when = reactive.computed(() => Boolean(shown()));
    const closing = () => { const open = props.open; return open == null ? shown() === CLOSING : !open; };
    // The children and the root they were made under: a run of the memo
    // would dispose its own before it knows that they stay.
    let made;
    const dispose = () => { const last = made; made = undefined; last?.dispose(); };
    reactive.cleanup(dispose);
    return reactive.computed(() => {
      if (!when()) return void dispose();
      // Read untracked: opening again reads children that stayed as they
      // are only when something they read changed meanwhile. Something did
      // when it is closing now: tracked then, so that opening again runs
      // this again.
      if (made && reactive.untracked(closing)) { closing(); return made.children; }
      dispose();
      made = reactive.root(dispose => ({ dispose, children: props.children }), true);
      return made.children;
    });
  };
  const make = (spec, call) => function (props = {}) {
    const rt = dom.rt;
    const node = rt.element("view");
    rt.prop(node, "component", spec.name);
    const owner = reactive.getOwner();
    // The values the props' effect sent last, and the props with an effect of
    // their own (`typed`).
    const previous = new Map(), followed = new Set();
    const state = { spec, node, props, owner, sent: previous, followed, renders: new Map(), lazy: reactive.signal(false) };
    states.set(node, state);
    if (spec.events.length || spec.lazy || spec.props.some(p => p.kind === "renderer")) write(305, [node, "onNativeEvent", true]);
    // The core's presence record (`Scope::has_listeners`) must see TSX
    // handlers too, as the native JS host reports them.
    if (spec.events.some(name => handler(name) in props)) {
      write(316, [node, true]);
      reactive.cleanup(() => write(316, [node, false]));
    }
    const disposeRender = entry => { write(306, [node, entry.holder]); entry.dispose(); };
    reactive.cleanup(() => { for (const entries of state.renders.values()) for (const entry of entries.values()) disposeRender(entry); state.renders.clear(); });
    let anchor = null;
    for (const prop of spec.props) {
      if (prop.kind !== "slot" || !(prop.name in props)) continue;
      const holder = rt.element("view");
      rt.prop(holder, "componentSlot", prop.name);
      rt.insert(holder, () => props[prop.name]);
      rt.append(node, holder);
      anchor ??= holder;
    }
    for (const prop of spec.props.filter(prop => prop.kind === "items")) {
      const forwarded = {};
      for (const key of itemsProps) if (key in props) Object.defineProperty(forwarded, key, { enumerable: true, get: () => props[key] });
      const holder = rt.list(forwarded);
      rt.prop(holder, "componentSlot", prop.name);
      rt.append(node, holder);
      anchor ??= holder;
    }
    const bound = new Set();
    reactive.renderEffect(() => {
      let failed;
      const update = (name, set) => {
        try {
          const value = props[name];
          if (previous.get(name) === value) return;
          set(value);
          previous.set(name, value);
        } catch (error) { failed ??= error; }
      };
      // The ops of one run are the props this update wrote: the core applies
      // them in one batch (op 210 starts the run, 211 ends it).
      invoke(210, []);
      try {
        for (const prop of spec.props) {
          if (prop.kind === "value" || prop.kind === "renderer") update(prop.name, value => write(206, [spec.id, node, prop.name, value]));
        }
        for (const name of spec.hostProps) {
          if (!dom.takesElement(name)) { update(name, value => rt.prop(node, name, value)); continue; }
          // Reading an element builds it: read here, a shown `Tooltip` would
          // be replaced, and gone, each time another prop changed.
          try { dom.bindElement(bound, node, name, props); } catch (error) { failed ??= error; }
        }
      } finally { invoke(211, []); }
      if (failed) throw failed;
    });
    if (typeof props.ref === "function") {
      const api = spec.methods.length ? { node } : node;
      for (const method of spec.methods) api[method.name] = (...args) => call(207, [spec.id, node, method.id], api, args, method.promise);
      reactive.untracked(() => props.ref(api));
    }
    if (spec.props.some(prop => prop.kind === "children") && "children" in props) {
      // Tracked, lazy or not: a lone child's expression has no effect of its own.
      const children = spec.lazy ? lazyChildren(props, state.lazy) : reactive.computed(() => props.children);
      rt.insert(node, children, anchor);
    }
    return node;
  };
  const state = id => { const node = values.nodes.get(id)?.deref(); return node && states.get(node); };
  return {
    make,
    component(id, name, value) {
      const current = state(id);
      if (!current) return;
      reactive.batch(() => {
        // What closed itself: its lazy children stay as they are, whatever
        // the app clears as it hears of it.
        if (name === "openChange" && typeof value?.open === "boolean" && reactive.untracked(current.lazy)) current.lazy.set(value.open || CLOSING);
        reactive.listen(current.owner, () => {
          const fn = current.props[handler(name)];
          if (typeof fn === "function") return fn(value);
        });
      });
    },
    children(id, wanted) { state(id)?.lazy.set(wanted); },
    // The user typed into an input in the component (`JsEvent::Typed`): from
    // here on, a write of what a text or a number the app gives it reads
    // gives it to the component again, one that changes nothing too, as an
    // input is given its `value` again (`Dom::edited` in `dom.rs`). One effect
    // reads all the props and cannot tell which of them a write was for, so
    // each of these gets an effect of its own, the first time the user types
    // with it given. Others are not read again: that could make elements.
    typed(id) {
      const current = state(id);
      if (!current) return;
      const { spec, node, props, owner, sent, followed } = current;
      reactive.runWithOwner(owner, () => {
        for (const { name, kind } of spec.props) {
          if (kind !== "value" || followed.has(name) || !["string", "number"].includes(typeof sent.get(name))) continue;
          followed.add(name);
          reactive.renderEffect(() => { invoke(318, [spec.id, node, name]); return props[name]; });
        }
      });
    },
    // `func`: a function the component holds itself, called once per key
    // with props reading the latest value, which later renders set in place.
    // `spread`: the value (an array) is the function's arguments (an `InContext`'s).
    // `call`: with `func`, call it again for each value, as a prop's (a
    // function given in data, a table column's `renderCell`).
    render(id, prop, key, value, spread, inline, func, call) {
      const current = state(id);
      if (!current) return;
      const isInline = Boolean(inline);
      let given;
      if (typeof func === "function" && call) [given, func] = [func, undefined];
      const held = typeof func === "function" ? current.renders.get(prop)?.get(key) : undefined;
      if (held?.value && held.inline === isInline) return held.value.set(value);
      reactive.runWithOwner(current.owner, () => reactive.protect(() => {
        this.unrender(id, prop, key);
        const render = typeof func === "function" ? func : given ?? current.props[prop];
        if (typeof render !== "function") return;
        return reactive.root(dispose => {
          const signal = typeof func === "function" ? reactive.signal(value) : undefined;
          const holder = dom.rt.element(isInline ? "text" : "view");
          dom.rt.prop(holder, "componentRender", `${prop}\x1f${key}`);
          try { dom.rt.insert(holder, reactive.untracked(() => signal ? render(propsOf(signal)) : spread ? render(...value) : render(value))); dom.rt.append(current.node, holder); }
          catch (error) { dispose(); throw error; }
          let entries = current.renders.get(prop);
          if (!entries) current.renders.set(prop, entries = new Map());
          entries.set(key, { holder, dispose, value: signal, inline: isInline });
        });
      }));
    },
    unrender(id, prop, key) {
      const current = state(id), entries = current?.renders.get(prop), entry = entries?.get(key);
      if (!entry) return;
      entries.delete(key);
      write(306, [current.node, entry.holder]);
      entry.dispose();
    },
  };
}
