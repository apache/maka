// Browser functions and values use Rust's shared reactive graph. A facade
// belongs to one app instance; it never consults a process-global player.

// Context -> its default ({ value }): hot module replacement keeps a
// context's identity and gives it the default of the one made again.
const contextDefaults = new WeakMap();

/** Gives context `kept` the default of context `from`. */
export function adoptContextDefault(kept, from) {
  const target = contextDefaults.get(kept), source = contextDefaults.get(from);
  if (target && source && target !== source) target.value = source.value;
}

export function createReactive(invoke, live, values) {
  const call = (op, ...args) => {
    if (!live()) throw new Error("the app was disposed");
    return invoke(op, args);
  };
  const boundaryKey = {}, caught = new Map();
  let delivering = false;
  if (values) values.after = () => {
    if (delivering) return;
    delivering = true;
    try {
      while (caught.size) {
        const pending = [...caught]; caught.clear();
        for (const [boundary, error] of pending) if (untracked(boundary) === undefined) boundary.set([error]);
      }
    } finally { delivering = false; }
  };
  const protect = fn => {
    try { return fn(); }
    catch (error) {
      const boundary = call(112, boundaryKey, undefined);
      if (!boundary) throw error;
      if (!caught.has(boundary)) caught.set(boundary, error);
    }
  };
  const guarded = fn => (...args) => protect(() => fn(...args));
  const finalizers = new FinalizationRegistry(handle => {
    values?.accessors.delete(values.accessorKey(handle[0], handle[1]));
    if (live()) call(114, handle);
  });
  const accessor = handle => {
    const [id, gen] = handle;
    const read = values?.readSignal
      ? () => { if (!live()) throw new Error("the app was disposed"); return values.readSignal(id, gen); }
      : () => call(101, handle);
    finalizers.register(read, handle);
    values?.accessors.set(values.accessorKey(id, gen), new WeakRef(read));
    values?.reconcile();
    return read;
  };
  // A Rust value mirrored to JS (`new_signal`, its node made by Rust): the
  // accessor, and a writer holding only the handle, so it keeps nothing
  // alive and says `false` once JS let the accessor go.
  if (values) values.rustSignal = handle => {
    const [id, gen] = handle;
    const read = accessor(handle), key = values.accessorKey(id, gen);
    const write = values.writeSignal
      ? value => {
          if (!live() || !values.accessors.get(key)?.deref()) return false;
          values.writeSignal(id, gen, value);
          return true;
        }
      : value => {
          if (!live() || !values.accessors.get(key)?.deref()) return false;
          call(102, handle, value);
          return true;
        };
    return [read, write];
  };
  const signal = (value, options) => {
    const handle = call(100, value, options?.equals);
    const [id, gen] = handle;
    const read = accessor(handle);
    values?.signals.add(read);
    // A retained setter keeps its accessor (and therefore its graph handle) alive.
    read.set = values?.writeSignal
      ? value => { void read; if (!live()) throw new Error("the app was disposed"); return values.writeSignal(id, gen, value); }
      : value => { void read; return call(102, handle, value); };
    read.update = update => untracked(() => read.set(update(read())));
    return read;
  };
  const computed = (fn, options) => { const read = accessor(call(103, guarded(fn), undefined, options?.equals)); values?.memos.add(read); return read; };
  const renderEffect = (fn, initial) => call(104, guarded(fn), initial, false);
  const effect = fn => call(104, guarded(() => { const dispose = fn(); if (typeof dispose === "function") cleanup(dispose); }), undefined, true);
  const cleanup = fn => {
    // Native cleanup returns its argument and simply releases it when
    // no owner exists; module-level registration is not an exception.
    if (!call(110)) return fn;
    const boundary = call(112, boundaryKey, undefined);
    call(109, () => {
      try { return fn(); }
      catch (error) { if (!boundary) throw error; if (!caught.has(boundary)) caught.set(boundary, error); }
    });
    return fn;
  };
  const batch = fn => call(107, fn);
  const untracked = fn => call(108, fn);
  // `fn()`, the object of props `fn` gives, for the one of them that is read:
  // what `fn` itself reads it reads for all of them (`shared_reads` in
  // `nsh-core/src/reactive.rs`).
  const sharedReads = fn => call(115, fn);
  // `tracked`: the computation running it follows what `fn` reads, and what
  // `fn` makes outlives its next run.
  const root = (fn, tracked = false) => call(105, handle => fn(() => { if (handle && live()) call(106, handle); }), tracked);
  const getOwner = () => call(110);
  const runWithOwner = (owner, fn) => call(111, owner, fn);
  // Calls a listener as QuickJS calls it: under no owner and with no
  // listener, so what it makes outlives the view or subscription it was
  // added on (a press switching the page that holds its button), while a
  // failure goes to the error boundary of `owner`, the owner it was added
  // under, as `catch_listener_failure` sends it.
  const listen = (owner, fn) => {
    try { return runWithOwner(null, fn); }
    catch (error) {
      const boundary = owner == null ? undefined : runWithOwner(owner, () => call(112, boundaryKey, undefined));
      if (!boundary) throw error;
      if (!caught.has(boundary)) caught.set(boundary, error);
    }
  };
  const memoize = value => typeof value === "function" ? computed(() => memoize(value())) : Array.isArray(value) ? value.map(memoize) : value;
  // A memo of `props.children`, made under the owner that set a context for
  // them (`children_memo` in nsh-js). Tracked: a lone child's getter holds
  // the app's expression as written (`{items().map(..)}`), with no effect of
  // its own. That owner does not run again, which would set the context
  // again on top of itself. A function among the children gets a memo here,
  // so that it runs under the context too, however late it is called.
  const readChildren = props => computed(() => memoize(props.children));
  const context = defaultValue => {
    const key = {}, fallback = { value: defaultValue };
    const read = () => call(112, key, fallback.value);
    contextDefaults.set(read, fallback);
    read.Provider = props => {
      const parent = getOwner();
      return root(dispose => {
        if (parent) runWithOwner(parent, () => cleanup(dispose));
        call(113, key, props.value);
        return readChildren(props);
      });
    };
    return read;
  };
  const ErrorBoundary = props => {
    const failed = signal(undefined);
    return computed(() => {
      const state = failed();
      // A function is called with the error and the reset whatever it
      // declares (`(...args)` and defaults count none); an element shows.
      if (state) return untracked(() => typeof props.fallback === "function" ? props.fallback(state[0], () => failed.set(undefined)) : props.fallback);
      return computed(() => {
        call(113, boundaryKey, failed);
        return readChildren(props);
      });
    });
  };
  // `linkedSignal(fn)`: `fn()`, computed again when what it reads changes,
  // that can also be set; a value set holds until the source changes again
  // (a new run of `fn`, even one giving an equal value). As in nsh-js.
  const linkedSignal = (fn, options) => {
    if (typeof fn !== "function") throw new TypeError("linkedSignal: fn is not a function");
    let runs = 0;
    const source = computed(() => ({ value: fn(), run: ++runs }));
    const local = signal(undefined, { equals: false });
    const value = computed(() => { const s = source(), l = local(); return l !== undefined && l.run === s.run ? l.value : s.value; }, options);
    const read = () => value();
    const set = next => { local.set({ value: next, run: untracked(source).run }); };
    Object.defineProperties(read, { set: { value: set }, update: { value: f => set(f(untracked(value))) } });
    return read;
  };
  // `Loading`: its children, or its fallback while a resource made under
  // them loads its first value. A count signal in the children's context
  // (`loadingKey`) counts those loads (`holdLoading`); once shown, the
  // children stay.
  const loadingKey = {};
  const Loading = props => {
    const count = signal(0);
    const view = computed(() => {
      call(113, loadingKey, count);
      return readChildren(props);
    });
    // Built now, hidden, so their resources start loading.
    untracked(view);
    // The fallback is made once: a count going from 2 to 1 keeps it.
    let shown = false, fallback, made = false;
    return computed(() => {
      if (!shown) {
        if (count() > 0) return untracked(() => {
          if (!made) { made = true; const f = props.fallback; fallback = typeof f === "function" ? f() : f; }
          return fallback;
        });
        shown = true;
      }
      return view;
    });
  };
  // Counts a first load in the nearest `Loading`; the function returned
  // lets it go (once). None when no boundary is above.
  const holdLoading = () => {
    const count = call(112, loadingKey, undefined);
    if (!count) return undefined;
    untracked(() => count.set(count() + 1));
    let held = true;
    return () => { if (held && live()) { held = false; untracked(() => count.set(Math.max(0, count() - 1))); } };
  };
  const split = (props, ...groups) => {
    const used = new Set();
    const picks = groups.map(keys => {
      const pick = {};
      for (const key of keys) {
        used.add(key);
        Object.defineProperty(pick, key, { enumerable: true, get: () => props[key] });
      }
      return pick;
    });
    const rest = {};
    for (const key of Object.keys(props)) {
      if (!used.has(key)) Object.defineProperty(rest, key, { enumerable: true, get: () => props[key] });
    }
    return [...picks, rest];
  };
  const api = { signal, computed, effect, cleanup, batch, untracked, root, context, split,
    getOwner, runWithOwner, renderEffect, ErrorBoundary, protect, linkedSignal, Loading };
  // For `resource` and `dom`, not app exports.
  Object.defineProperty(api, "holdLoading", { value: holdLoading });
  Object.defineProperty(api, "sharedReads", { value: sharedReads });
  // For the runtime's listeners, not an app export.
  Object.defineProperty(api, "listen", { value: listen });
  return api;
}
