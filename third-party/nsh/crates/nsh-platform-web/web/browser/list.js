// The core chooses the visible indices and recycles slots. This facade owns
// only app render closures and their reactive owners, as the QuickJS host does.
export const itemsProps = ["each", "children", "keyExtractor", "estimatedItemSize", "stickyHeaderIndices", "initialScrollIndex", "initialScrollAtEnd", "onViewableItemsChange", "viewabilityConfig", "refreshing", "onRefresh", "onLoadMore", "loadMoreThreshold", "onLoadMoreAtStart", "loadMoreAtStartThreshold", "header", "footer", "empty"];
const own = new Set([...itemsProps.filter(k => !["stickyHeaderIndices", "viewabilityConfig", "refreshing", "onRefresh", "onLoadMore", "onLoadMoreAtStart"].includes(k)), "ref", "separator"]);
// Cap indexed snapshots at 2^22 (~4.19M rows, ~50 MiB of dense per-row geometry
// in nsh-core) so a constant-sized JS snapshot cannot trigger multi-GiB native allocations.
const MAX_SOURCE_LENGTH = 4194304;
const isObject = value => value !== null && (typeof value === "object" || typeof value === "function");
const sourceLength = (source, isArray = Array.isArray(source)) => {
  if (isArray) {
    const count = source.length;
    if (typeof count !== "number" || !Number.isInteger(count) || count < 0 || count > 0xffffffff) {
      throw new RangeError("List array length must be an integer between 0 and 4294967295");
    }
    return count;
  }
  if (!isObject(source)) return 0;
  if (typeof source.at !== "function") throw new TypeError("List source requires an at(index) method");
  const count = source.length;
  if (typeof count !== "number" || !Number.isInteger(count) || count < 0 || count > MAX_SOURCE_LENGTH) {
    throw new RangeError("List source length must be an integer between 0 and 4194304");
  }
  return count;
};
const sourceSpliceFn = (source, isArray = Array.isArray(source)) => {
  if (isArray || !isObject(source)) return undefined;
  const diff = source.spliceFrom;
  if (diff !== undefined && typeof diff !== "function") {
    throw new TypeError("List source spliceFrom must be a function");
  }
  return diff;
};
const sourceItem = (source, index) => Array.isArray(source) ? source[index] : source.at(index);
const indexedSplice = (old, next, spliceFn, oldLen, nextLen) => {
  if (spliceFn) {
    const result = Reflect.apply(spliceFn, next, [old]);
    if (result !== undefined) {
      if (Array.isArray(result) && result.length === 3) {
        const at = result[0], removed = result[1], inserted = result[2];
        const valid = n => typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 0xffffffff;
        if (valid(at) && valid(removed) && valid(inserted) && at + removed <= oldLen && oldLen - removed + inserted === nextLen) {
          return [at, removed, inserted];
        }
      }
      throw new RangeError("Invalid indexed list splice");
    }
  }
  return [0, oldLen, nextLen];
};
export function createLists(invoke, values, reactive, dom, live, wake) {
  const lists = new Map(), rt = dom.rt;
  // `<If>` and `<Each>` are memos, the insert's to track (as QuickJS's `slot`).
  const slot = value => typeof value === "function" && !values.signals.has(value) && !values.memos.has(value) ? reactive.untracked(() => value({})) : value;
  const remove = (parent, entry) => { invoke(306, [parent, entry.node]); entry.dispose(); };
  const render = (props = {}) => {
    const node = rt.element("list"), id = values.nodeIds.get(node);
    const state = { node, props, owner: reactive.getOwner(), cells: new Map(), extras: [], latest: [-1, -1], reported: [-1, -1], timer: null, lastLen: 0, lastIsArray: false };
    lists.set(id, state);
    reactive.cleanup(() => {
      lists.delete(id); clearTimeout(state.timer);
      const entries = [...state.cells.values(), ...state.extras];
      state.cells.clear(); state.extras.length = 0;
      let failure;
      for (const entry of entries) { try { entry.dispose(); } catch (error) { failure ??= { error }; } }
      if (failure) throw failure.error;
    });
    const splices = [];
    // Cells move with their items before their item memos read the new data, as the core moves them
    // (Rust lists' `move_rows`): otherwise each shows the item now at its old index until it is bound again.
    state.items = reactive.computed(previous => {
      const next = props.each, old = previous;
      if (old === next) return next;
      const nextIsArray = Array.isArray(next);
      const nextLen = sourceLength(next, nextIsArray);
      const spliceFn = sourceSpliceFn(next, nextIsArray);
      const oldLen = state.lastLen, oldIsArray = state.lastIsArray;
      let splice = null;
      if (oldLen > 0) {
        let at, removed, inserted;
        if (oldIsArray && nextIsArray) {
          let start = 0, end = oldLen, nextEnd = nextLen;
          const keyed = typeof props.keyExtractor === "function";
          const same = (i, j) => {
            if (old[i] === next[j]) return true;
            if (!keyed) return false;
            try {
              const a = props.keyExtractor(old[i], i), b = props.keyExtractor(next[j], j);
              return a === b;
            } catch { return false; }
          };
          while (start < end && start < nextEnd && same(start, start)) start++;
          while (end > start && nextEnd > start && same(end - 1, nextEnd - 1)) { end--; nextEnd--; }
          at = start; removed = end - start; inserted = nextEnd - start;
        } else {
          [at, removed, inserted] = reactive.untracked(() => indexedSplice(old, next, spliceFn, oldLen, nextLen));
        }
        if (removed !== 0 || inserted !== 0) splice = [at, removed, inserted];
      }
      if (lists.get(id) === state) {
        state.lastLen = nextLen;
        state.lastIsArray = nextIsArray;
        if (splice) {
          splices.push(splice);
          const [at, removed, inserted] = splice;
          const tail = at + removed, shift = inserted - removed;
          reactive.untracked(() => {
            // A removed row's cell past the new end keeps its last item until it is bound. When that item is
            // still in the list (a filter left it, at another index), the cell lets its content go: its row
            // reads the item in its own cell, and one item never lives in two.
            let kept;
            const keyOf = (item, i) => {
              if (typeof props.keyExtractor !== "function") return item;
              try { return props.keyExtractor(item, i); } catch { return {}; }
            };
            for (const [slotId, cell] of state.cells) {
              const i = cell.index();
              if (i >= tail) cell.index.set(i + shift);
              else if (i >= at && i >= nextLen && inserted > 0 && oldIsArray && nextIsArray) {
                kept ??= new Set(next.slice(at, at + inserted).map((item, j) => keyOf(item, at + j)));
                if (kept.has(keyOf(old[i], i))) { state.cells.delete(slotId); remove(node, cell); }
              }
            }
          });
        }
      }
      return next;
    });
    if (!live() || lists.get(id) !== state) return node;
    reactive.renderEffect(() => {
      const next = state.items();
      const len = sourceLength(next);
      if (!live() || lists.get(id) !== state) return;
      for (const splice of splices.splice(0)) rt.prop(node, "splice", splice);
      rt.prop(node, "count", len);
    });
    if (!live() || lists.get(id) !== state) return node;
    const previous = new Map(), bound = new Set();
    reactive.renderEffect(() => {
      const keys = ["viewport", ...Object.keys(props).filter(k => k !== "viewport" && !own.has(k))];
      for (const key of previous.keys()) if (!keys.includes(key)) { rt.prop(node, key, undefined); previous.delete(key); }
      for (const key of keys) {
        if (dom.takesElement(key)) { dom.bindElement(bound, node, key, props); continue; }
        const value = props[key];
        if (!previous.has(key) || previous.get(key) !== value) { rt.prop(node, key, value); previous.set(key, value); }
      }
      for (const [key, fallback] of [["estimatedItemSize", 50], ["loadMoreThreshold", 1], ["loadMoreAtStartThreshold", 1]]) rt.prop(node, key, props[key] ?? fallback);
    });
    const extra = role => reactive.runWithOwner(state.owner, () => reactive.root(dispose => {
      const cell = rt.element("cell");
      try { rt.prop(cell, "slot", role); rt.append(node, cell); rt.insert(cell, () => slot(props[role])); }
      catch (error) { try { dispose(); } catch {} throw error; }
      return { node: cell, dispose };
    }));
    for (const role of ["header", "footer"]) if (role in props) {
      const made = extra(role);
      if (!live() || lists.get(id) !== state) { remove(node, made); return node; }
      state.extras.push(made);
    }
    if ("empty" in props) {
      let empty;
      reactive.renderEffect(() => {
        const len = sourceLength(state.items());
        if (!live() || lists.get(id) !== state) return;
        if (len === 0) {
          if (!empty) {
            const made = extra("empty");
            if (!live() || lists.get(id) !== state) { remove(node, made); return; }
            empty = made; state.extras.push(empty);
          }
        } else if (empty) { remove(node, empty); state.extras.splice(state.extras.indexOf(empty), 1); empty = null; }
      });
      if (!live() || lists.get(id) !== state) return node;
    }
    const report = () => {
      state.timer = null;
      if (!live() || !lists.has(id)) return;
      reactive.untracked(() => {
        const [first, last] = state.latest, [before, after] = state.reported;
        if (first === before && last === after) return;
        const each = state.items(), len = sourceLength(each);
        const keyExtractor = typeof props.keyExtractor === "function" ? props.keyExtractor : null;
        const viewableItems = [], changed = [];
        const readToken = (index, isViewable) => {
          const item = sourceItem(each, index);
          const key = keyExtractor ? Reflect.apply(keyExtractor, props, [item, index]) : String(item?.key ?? item?.id ?? index);
          return { item, key, index, isViewable };
        };
        if (first >= 0) for (let i = first; i <= Math.min(last, len - 1); i++) {
          const tok = readToken(i, true);
          viewableItems.push(tok);
          if (i < before || i > after) changed.push({ item: tok.item, key: tok.key, index: tok.index, isViewable: true });
        }
        if (before >= 0) for (let i = before; i <= Math.min(after, len - 1); i++) if (i < first || i > last) changed.push(readToken(i, false));
        const handler = props.onViewableItemsChange;
        if (!live() || lists.get(id) !== state) return;
        state.reported = [first, last];
        if (typeof handler === "function") Reflect.apply(handler, props, [{ viewableItems, changed }]);
      });
    };
    if ("onViewableItemsChange" in props) dom.listen(node, "onViewableItemsChange", ({ first, last }) => {
      state.latest = [first, last]; clearTimeout(state.timer);
      const delay = props.viewabilityConfig?.minimumViewTime ?? 0;
      if (delay > 0) state.timer = setTimeout(report, delay); else report();
    });
    if (props.initialScrollAtEnd) invoke(314, [id, "scrollToEnd", { animated: false }]);
    else if (typeof props.initialScrollIndex === "number") invoke(314, [id, "scrollToIndex", { index: Math.max(0, props.initialScrollIndex), animated: false }]);
    if (typeof props.ref === "function") reactive.untracked(() => props.ref(node));
    return node;
  };
  const bind = (id, bindings) => {
    const state = lists.get(id);
    if (!state) return;
    let failure;
    try { reactive.batch(() => {
      for (const [slotId, first] of bindings) {
        if (lists.get(id) !== state) break;
        try {
        const existing = state.cells.get(slotId);
        if (existing) { existing.index.set(first); continue; }
        const len = reactive.untracked(() => sourceLength(state.items()));
        if (lists.get(id) !== state) break;
        if (first >= len) continue;
        const entry = reactive.runWithOwner(state.owner, () => reactive.root(dispose => {
          let alive = true;
          reactive.cleanup(() => { alive = false; });
          const index = reactive.signal(first);
          let previous;
          const item = reactive.computed(() => {
            const i = index(), items = state.items(), count = sourceLength(items);
            if (i >= 0 && i < count) previous = sourceItem(items, i);
            return previous;
          });
          if (!live() || !alive || lists.get(id) !== state) { dispose(); return null; }
          const cell = rt.element("cell");
          try {
            rt.prop(cell, "slot", slotId); rt.append(state.node, cell);
            const content = reactive.untracked(() => state.props.children(item, index));
            if (!live() || !alive || lists.get(id) !== state) { dispose(); invoke(306, [state.node, cell]); return null; }
            if ("separator" in state.props) {
              let separator, made = false;
              const owner = reactive.getOwner();
              rt.insert(cell, () => {
                const i = index(), len = sourceLength(state.items());
                if (!live() || !alive || lists.get(id) !== state) return;
                if (i >= len - 1) return content;
                if (!made) {
                  separator = reactive.runWithOwner(owner, () => {
                    const sep = state.props.separator;
                    return !live() || !alive || lists.get(id) !== state ? undefined : slot(sep);
                  });
                  made = true;
                }
                if (!live() || !alive || lists.get(id) !== state) return;
                return state.props.inverted ? [separator, content] : [content, separator];
              });
            } else rt.insert(cell, content);
          } catch (error) { try { dispose(); } catch {} try { invoke(306, [state.node, cell]); } catch {} throw error; }
          return { node: cell, index, dispose };
        }));
        if (!entry) break;
        if (lists.get(id) === state) state.cells.set(slotId, entry); else remove(state.node, entry);
        } catch (error) { failure ??= { error }; }
      }
    }); } catch (error) { failure ??= { error }; }
    if (lists.get(id) === state) for (const [slot, index] of bindings) {
      const cell = state.cells.get(slot);
      if (cell) rt.prop(cell.node, "cellIndex", index);
    }
    wake();
    if (failure) throw failure.error;
  };
  return { render, bind };
}
