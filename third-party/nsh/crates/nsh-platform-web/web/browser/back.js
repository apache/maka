// `BackHandler` in the browser: `module` (the registry's, with `exitApp`)
// with the listeners nsh-js gives it on the other platforms
// (`platform_modules.rs`). The player sends the root's `onBackPress` for
// Escape and the browser's own back while the app listens.
export function createBackHandler(module, reactive, dom, hot) {
  let listeners = [];
  const press = () => {
    // The newest first; when none handles it, back goes on as without them.
    for (const { listener } of [...listeners].reverse()) if (listener()) return;
    dom.rootCommand("back");
  };
  return {
    ...module,
    on(event, listener) {
      if (event !== "press" && event !== "progress") throw new TypeError('BackHandler.on: the event is "press" or "progress"');
      if (typeof listener !== "function") throw new TypeError("BackHandler.on: a function");
      // A browser reports no steps of a back gesture: such a listener hears none.
      if (event === "progress") return () => {};
      const entry = { listener };
      listeners.push(entry);
      if (listeners.length === 1) dom.rootProp("onBackPress", press);
      const remove = () => {
        if (!listeners.includes(entry)) return;
        listeners = listeners.filter(other => other !== entry);
        if (!listeners.length) dom.rootProp("onBackPress", undefined);
        hot?.forgetUndo(remove);
      };
      if (reactive.getOwner()) reactive.cleanup(remove);
      else hot?.undoOnRerun(remove);
      return remove;
    },
  };
}
