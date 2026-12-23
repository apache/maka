// Rust parses shortcuts; the platform consumes matched keys synchronously.
// At a module's top level, unbinding waits for hot module replacement to run
// the module again (`hot.undoOnRerun`).
// Named actions (`bind(keystroke, action | null)`, `onAction`) follow the
// native keymap: a keystroke reaches the table only while its action has a
// handler, and the newest handler runs with `{ action, args, keystroke }`.
const ACTION_IDS = 0xf0000000;

export function createKeymap(invoke, reactive, dom, platform, wake, hot) {
  let next = 1, entries = [], nextHandler = 1, actionKeys = [];
  const actions = new Map(), handlers = [];
  const call = (op, args) => {
    try { const result = invoke(op, args); wake(); return result; }
    catch (error) { throw new TypeError(error.message); }
  };
  const send = list => {
    // Contexts come from the focus chain; as on native, only bindings
    // without one fire for now.
    const keys = [...actions.values()].filter(b => b.context == null && b.name != null && handlers.some(h => h.name === b.name)).map(b => b.text);
    const table = keys.map((text, i) => [text, ACTION_IDS + i, undefined, false, false, false, false]);
    const result = call(451, [[...table, ...list.map(e => [e.text, e.id, e.when, e.repeat, e.passThrough, e.forFocus, e.overFocused])], !!platform.appleKeyboard]);
    actionKeys = keys;
    return result;
  };
  const undo = remove => {
    if (reactive.getOwner()) reactive.cleanup(remove);
    else hot?.undoOnRerun(remove);
  };
  dom.rootProp("onKeyCommand", id => {
    if (id >= ACTION_IDS) {
      const keystroke = actionKeys[id - ACTION_IDS];
      const action = [...actions.values()].find(b => b.context == null && b.text === keystroke)?.name;
      const handler = [...handlers].reverse().find(h => h.name === action);
      if (handler) handler.handler({ action, args: undefined, keystroke });
      return;
    }
    const entry = entries.find(entry => entry.id === id);
    if (entry) entry.handler({ keystroke: entry.text });
  });
  return {
    label(text) { return call(450, [String(text), !!platform.appleKeyboard]); },
    bind(first, handler, options) {
      if ((first === null || typeof first !== "object") && (typeof handler === "string" || handler === null)) {
        if (first == null) throw new TypeError("keymap.bind: expected a keystroke or object of handlers");
        if (handler === "") throw new TypeError("keymap.bind: an action name cannot be empty");
        if (options != null && typeof options !== "object") throw new TypeError("keymap.bind: options must be an object");
        const text = String(first), context = options?.context == null ? undefined : String(options.context);
        // Rust's label names the parsed key, so every spelling of it shares one entry.
        const key = `${context ?? ""}\0${call(450, [text, !!platform.appleKeyboard])}`;
        const before = actions.has(key), previous = actions.get(key);
        actions.delete(key); actions.set(key, { text, name: handler, context });
        try { send(entries); }
        catch (error) { actions.delete(key); if (before) actions.set(key, previous); throw error; }
        return undefined;
      }
      let pairs;
      if (first !== null && typeof first === "object") { pairs = Object.entries(first); options = handler; }
      else {
        if (first == null) throw new TypeError("keymap.bind: expected a keystroke or object of handlers");
        pairs = [[String(first), handler]];
      }
      if (options != null && typeof options !== "object") throw new TypeError("keymap.bind: options must be an object");
      const when = options?.when, repeat = !!options?.repeat, passThrough = !!options?.passThrough, forFocus = !!options?.forFocus, overFocused = options?.overFocused === "pointer" ? "pointer" : !!options?.overFocused;
      if (when !== undefined && when !== "always" && when !== "notEditing") throw new TypeError("keymap.bind: when must be always or notEditing");
      if (typeof options?.overFocused === "string" && overFocused !== "pointer") throw new TypeError("keymap.bind: overFocused must be a boolean or pointer");
      const added = pairs.map(([text, handler]) => {
        if (typeof handler !== "function") throw new TypeError(`keymap.bind: the handler of ${JSON.stringify(text)} is not a function`);
        if (next >= 0xffffffff) throw new RangeError("shortcut IDs exhausted");
        return { text, handler, id: next++, when, repeat, passThrough, forFocus, overFocused };
      });
      const updated = [...entries, ...added];
      send(updated); entries = updated;
      let removed = false;
      const unbind = () => {
        if (removed) return;
        const remaining = entries.filter(entry => !added.includes(entry));
        send(remaining); entries = remaining; removed = true;
        hot?.forgetUndo(unbind);
      };
      undo(unbind);
      return unbind;
    },
    onAction(name, handler) {
      if (typeof name !== "string" || name === "") throw new TypeError("keymap.onAction: expected an action name");
      if (typeof handler !== "function") throw new TypeError("keymap.onAction: the handler is not a function");
      const entry = { id: nextHandler++, name, handler };
      handlers.push(entry); send(entries);
      let removed = false;
      const remove = () => {
        if (removed) return;
        handlers.splice(handlers.indexOf(entry), 1); send(entries); removed = true;
        hot?.forgetUndo(remove);
      };
      undo(remove);
      return remove;
    },
  };
}
