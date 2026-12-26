// Browser promises and AbortSignals; generation/state decisions stay in core.
export function createResource(invoke, reactive, live, wake) {
  const finalizers = new FinalizationRegistry(id => { if (live()) invoke(807, [id]); });
  function resource(source, fetcher, options) {
    const sourced = typeof fetcher === "function";
    if (!sourced) { options = fetcher; fetcher = source; }
    return make(sourced, source, fetcher, options, false);
  }
  // `computed(async fn)`: a resource whose fetcher's reads (before its first
  // `await`) are tracked, so it loads again when they change.
  resource.tracked = (fetcher, options) => make(false, undefined, fetcher, options, true);
  return resource;

  function make(sourced, source, fetcher, options, tracked) {
    if (typeof fetcher !== "function") throw new TypeError("resource: the fetcher is not a function");
    const initial = options != null && "initialValue" in Object(options);
    // Every call to the core reads its ID from this object, so whatever can
    // still make one (the effect, a load, the accessor's methods) keeps the
    // resource: a bare `void read` would, but bundling drops it.
    const handle = { id: invoke(800, [initial]) };
    finalizers.register(handle, handle.id);
    const value = reactive.signal(initial ? options.initialValue : undefined);
    const error = reactive.signal(undefined), state = reactive.signal(initial ? "ready" : "unresolved"), trigger = reactive.signal(0);
    const read = () => value();
    let refetching = false;
    let controller;
    // A first load holds the nearest `<Loading>` until it ends or the resource goes.
    let release = initial ? undefined : reactive.holdLoading?.();
    const letGo = () => { const r = release; release = undefined; r?.(); };
    if (release) reactive.cleanup(letGo);
    const settle = (run, ok, result) => {
      if (!live()) return;
      const next = invoke(ok ? 804 : 805, [handle.id, run]);
      if (next === undefined) return;
      controller = undefined; // A load that ended is not aborted later.
      reactive.batch(() => { if (ok) value.set(result); error.set(ok ? undefined : result); state.set(next); });
      letGo();
      wake();
    };
    Object.assign(read, {
      loading: () => ["pending", "refreshing"].includes(state()), error: () => error(), state: () => state(),
      refetch() { refetching = true; trigger.update(n => n + 1); },
      mutate(next) { const status = invoke(806, [handle.id]); reactive.batch(() => { value.set(next); error.set(undefined); state.set(status); }); letGo(); return next; },
    });
    const sourceKey =
      sourced && typeof source === "function" && typeof source.set !== "function" && typeof reactive.computed === "function"
        ? reactive.computed(source)
        : source;
    reactive.renderEffect(() => {
      trigger();
      const key = sourced ? (typeof sourceKey === "function" ? sourceKey() : sourceKey) : undefined;
      reactive.cleanup(() => { invoke(803, [handle.id]); controller?.abort(); });
      const begin = reactive.untracked(() => {
        const refreshing = refetching; refetching = false;
        if (sourced && (key === undefined || key === null || key === false)) { state.set(invoke(802, [handle.id])); letGo(); return undefined; }
        const [run, status] = invoke(801, [handle.id]);
        controller = new AbortController();
        state.set(status);
        return { run, info: { signal: controller.signal, refetching: refreshing } };
      });
      if (!begin) return;
      const { run, info } = begin;
      let result;
      try {
        // A tracked fetcher's reads load it again; a resource's are not tracked.
        result = tracked ? fetcher(info) : reactive.untracked(() => sourced ? fetcher(key, info) : fetcher(info));
      } catch (error) { reactive.untracked(() => settle(run, false, error)); return; }
      reactive.untracked(() => {
        const then = result != null && (typeof result === "object" || typeof result === "function") ? result.then : null;
        if (typeof then === "function") Promise.resolve(result).then(value => settle(run, true, value), error => settle(run, false, error));
        else settle(run, true, result);
      });
    });
    return read;
  }
}
