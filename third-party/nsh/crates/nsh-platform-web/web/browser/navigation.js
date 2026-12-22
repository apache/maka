// Route state is held by the shared Rust reactive graph. Stack transitions,
// layout, back handling and modal surfaces remain in the Rust core/platform.
export function createNavigation(reactive, dom, environment, animation) {
  const { signal, computed, effect, untracked, split, batch } = reactive;
  const rt = dom.rt, pages = new WeakMap(), popped = new WeakMap();
  // A stack state can drive several mounted stacks, each with its own page.
  const animations = new WeakMap();
  const except = (props, keys) => split(props, keys)[1];
  // Removing a missing page must not publish a new array to onChange.
  function removeEntry(entries, match) {
    const current = untracked(entries);
    const index = current.findLastIndex(match);
    if (index < 0) return;
    const next = current.slice();
    next.splice(index, 1);
    entries.set(next);
  }
  function createNavStack(routes) {
    if (!Array.isArray(routes)) throw new TypeError("createNavStack: an array of routes");
    const entries = signal(routes.map(route => ({ route })));
    const edit = fn => { const next = untracked(entries).slice(); fn(next); entries.set(next); };
    const pop = count => {
      const current = untracked(entries);
      const keep = Math.max(1, current.length - count);
      if (keep >= current.length) return;
      // Reconcile disposes the outgoing page before its render effects run.
      // Read only its transition while the route still exists.
      const bindings = animations.get(current.at(-1));
      if (bindings) for (const read of bindings) untracked(read);
      entries.set(current.slice(0, keep));
    };
    const state = {
      routes: computed(() => entries().map(entry => entry.route)),
      push(route) { edit(next => next.push({ route })); },
      pop(count = 1) { pop(Math.trunc(Math.max(0, Number(count)) || 0)); },
      popToRoot() { pop(Infinity); },
      replace(route) { edit(next => { next.pop(); next.push({ route }); }); },
      setRoutes(routes) {
        const old = untracked(entries).slice();
        entries.set((Array.isArray(routes) ? routes : []).map(route => {
          const index = old.findIndex(entry => entry && entry.route === route);
          if (index < 0) return { route };
          const entry = old[index]; old[index] = null; return entry;
        }));
      },
      remove(route) { removeEntry(entries, entry => entry.route === route); },
    };
    Object.defineProperty(state, "__nshEntries", { value: entries });
    return state;
  }
  function nativeInsets(topZero) {
    const reported = signal(null);
    return [computed(() => reported() ?? (topZero ? { ...environment.api.safeArea(), top: 0 } : environment.api.safeArea())),
      ({ top, right, bottom, left }) => reported.set({ top, right, bottom, left })];
  }
  const withInsets = (insets, children) => environment.insets.Provider({ value: insets, get children() { return children(); } });
  function NavPage(props) {
    const node = rt.element("screen");
    rt.spread(node, except(props, ["children", "header", "headerLeft", "headerRight", "headerTitle", "animation", "onDismiss", "onBackPress", "onInsets"]));
    // Merged props are a proxy. Read the value through it so a live spread
    // follows the same graph as an explicit animation getter.
    let read;
    if ("animation" in props) read = computed(previous => {
      const value = props.animation;
      if (value !== previous) rt.prop(node, "animation", value);
      return value;
    });
    pages.set(node, read);
    const [insets, onInsets] = nativeInsets(true);
    rt.prop(node, "onInsets", onInsets);
    dom.listen(node, "onDismiss", () => { popped.get(node)?.(); props.onDismiss?.(); });
    if (props.onBackPress != null) rt.prop(node, "onBackPress", () => props.onBackPress?.());
    const parts = [["left", "headerLeft"], ["right", "headerRight"], ["title", "headerTitle"], ["header", "header"]].map(([slot, key]) => computed(() => {
      const content = props[key];
      if (content == null || content === false) return null;
      return untracked(() => { const item = rt.element("headeritem"); rt.prop(item, "headerSlot", slot); rt.insert(item, content); return item; });
    }));
    parts.push(withInsets(insets, () => props.children));
    rt.insert(node, parts);
    return node;
  }
  function NavStack(props) {
    const node = rt.element("stack");
    rt.spread(node, except(props, ["state", "children", "onChange"]));
    // `onChange({ routes })` after each change, not for the first routes.
    let started = false;
    effect(() => {
      const routes = props.state.routes();
      if (!started) { started = true; return; }
      untracked(() => props.onChange?.({ routes }));
    });
    const entries = props.state.__nshEntries;
    const rows = rt.each(entries, (read, index) => {
      const entry = untracked(read);
      const rendered = untracked(() => props.children(entry.route, index));
      const screenFor = rendered => {
        // A context provider or a fragment around the `<NavPage>` renders a
        // list of it: the page is the screen (as nsh-js's `sole_screen`).
        if (Array.isArray(rendered) && rendered.length === 1 && pages.has(rendered[0])) rendered = rendered[0];
        const page = pages.has(rendered) ? rendered : NavPage({ children: rendered });
        const transition = pages.get(page);
        if (transition) {
          let bindings = animations.get(entry);
          if (!bindings) {
            bindings = new Set();
            animations.set(entry, bindings);
          }
          bindings.add(transition);
          reactive.cleanup(() => bindings.delete(transition));
        }
        popped.set(page, () => removeEntry(entries, value => value === entry));
        return page;
      };
      if (typeof rendered !== "function") return screenFor(rendered);
      // A component rendering another gives an accessor around the next one
      // (each made hot is one): read them all, tracked, down to what the
      // innermost rendered, so a `<NavPage>` there is the screen itself and
      // an edit of any of them renders the screen again (as nsh-js's
      // `screen_of_accessor`).
      return computed(() => {
        let value = rendered();
        while (typeof value === "function") value = value();
        return untracked(() => screenFor(value));
      });
    });
    rt.insert(node, rows);
    return node;
  }
  function Dialog(props) {
    let closedByUser = false;
    const tick = signal(0);
    const close = reason => {
      props.onCancel?.({ reason });
      const flag = { backdropPress: "closeOnBackdropPress", swipe: "closeOnSwipe", cancel: "closeOnEscape" }[reason];
      if (props[flag] === false || closedByUser) return;
      batch(() => { props.onOpenChange?.({ open: false, reason }); closedByUser = true; tick.update(n => n + 1); });
    };
    return computed(() => {
      tick();
      if (props.open === false) { closedByUser = false; return null; }
      if (closedByUser) return null;
      return untracked(() => {
        const node = rt.element("modal");
        rt.spread(node, except(props, ["children", "style", "class", "role", "backdropStyle", "backdropClass", "backdropTestID", "open", "animation", "onOpen", "onClose", "onCancel", "onOpenChange"]));
        // A dialog for assistive technologies unless the app says otherwise
        // (`"alertdialog"`), as nsh-js's `dialog_role`.
        rt.bindProp(node, "role", () => props.role ?? "dialog");
        const hasBackdrop = () => props.backdropClass != null || props.backdropStyle != null;
        const slide = hasBackdrop() && (props.animation == null || props.animation === "slide") && props.style?.translate == null && !environment.api.reduceMotion();
        if (slide) rt.prop(node, "animation", "fade"); else rt.bindProp(node, "animation", () => props.animation);
        const [insets, onInsets] = nativeInsets(false);
        rt.prop(node, "onInsets", onInsets);
        dom.listen(node, "onShow", () => props.onOpen?.());
        dom.listen(node, "onDismiss", () => props.onClose?.());
        dom.listen(node, "onRequestClose", e => close(e.reason === "backdropPress" || e.reason === "swipe" ? e.reason : "cancel"));
        const backdrop = rt.cond(hasBackdrop, () => {
          const view = rt.element("view");
          rt.bindProp(view, "class", () => `absolute inset-0 ${typeof props.backdropClass === "string" ? props.backdropClass : ""}`);
          rt.bindProp(view, "style", () => props.backdropStyle);
          rt.bindProp(view, "testID", () => props.backdropTestID);
          rt.prop(view, "onPress", () => close("backdropPress"));
          // The pointer's alone, as nsh-js's `backdrop_part`: no stop of Tab
          // and nothing for assistive technologies, which close the dialog
          // with Escape or its own controls.
          rt.prop(view, "focusable", false);
          rt.prop(view, "accessibilityElementsHidden", true);
          return view;
        });
        const popup = rt.element("view");
        rt.bindProp(popup, "class", () => props.class);
        if (slide) {
          const offset = animation.createAnimatedValue(Math.max(1, environment.api.windowSize().height));
          rt.bindProp(popup, "style", () => [props.style, { translate: [0, offset] }]);
          animation.Animated.timing(offset, { toValue: 0, duration: 320, easing: [0.2, 0.8, 0.2, 1] }).start();
        } else rt.bindProp(popup, "style", () => props.style);
        rt.insert(popup, withInsets(insets, () => props.children));
        rt.insert(node, [backdrop, popup]);
        return node;
      });
    });
  }
  return { createNavStack, NavStack, NavPage, Dialog };
}
