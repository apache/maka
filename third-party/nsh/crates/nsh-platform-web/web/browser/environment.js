/** Whether `a` and `b` are the same value, or objects (arrays) with the
 * same members, compared `depth` levels down. */
function same(a, b, depth) {
  if (a === b) return true;
  if (depth === 0 || !a || !b || typeof a !== "object" || typeof b !== "object") return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(key => same(a[key], b[key], depth - 1));
}

/** `appInfo()`'s object from the build's JSON, its fields typed as
 * nsh-js's `AppInfo` reads them. */
function readAppInfo(json) {
  let info = {};
  try { info = JSON.parse(json) ?? {}; } catch {}
  const text = value => typeof value === "string" ? value : null;
  return {
    id: text(info.id), name: text(info.name), version: text(info.version),
    build: Number.isFinite(info.build) ? info.build : null, development: info.development === true,
  };
}

export function createEnvironment(reactive, invoke, dom, wake) {
  // Queues work for the core, which only a pump of the engine takes: the app may be in a timer of the browser's,
  // which nothing pumps after.
  const write = (op, args) => { const result = invoke(op, args); wake(); return result; };
  const initial = { window: { width: 0, height: 0 }, safeArea: { top: 0, right: 0, bottom: 0, left: 0 },
    reservedRegions: [],
    titleBar: { height: 0, left: 0, right: 0 }, keyboard: { height: 0, duration: 0.25 },
    colorScheme: "light", accentColor: null, fontScale: 1, pixelRatio: 1, locale: "en-US", reduceMotion: false, screenReader: false, host: false,
    lifecycle: "active", shaders: true, wakeCount: 0,
    network: { online: true, kind: "unknown", expensive: false, constrained: false, cellularData: "unknown" },
    horizontalSizeClass: "compact", verticalSizeClass: "compact",
    localeSettings: { languages: ["en-US"], timeZone: "UTC", hourCycle: "h12", shortDatePattern: "M/d/yy",
      firstDayOfWeek: 7, measurementSystem: "us", temperatureUnit: "fahrenheit" } };
  const fields = Object.fromEntries(Object.entries(initial).map(([name, value]) => [name, reactive.signal(value)]));
  const tokens = reactive.signal(0);
  // What the user last gave the page input with, as the engine reports it
  // (`setInputModality`): none before any.
  const inputModality = reactive.signal(null);
  const insets = reactive.context(() => fields.safeArea());
  const platform = { name: "web", os: "web", version: "0.0", idiom: "desktop", desktop: true, catalyst: false,
    select(spec) {
      if (!spec || typeof spec !== "object") return undefined;
      const keys = platform.name !== platform.os ? [platform.name, platform.os] : [platform.os];
      keys.push(platform.desktop ? "desktop" : "mobile");
      if (platform.os !== "web") keys.push("native");
      keys.push("default");
      for (const key of keys) {
        const value = spec[key];
        if (value !== undefined) return value;
      }
      return undefined;
    } };
  let appearance = "system", systemScheme = "light";
  const setColorScheme = scheme => {
    if (!["light", "dark", "system"].includes(scheme)) throw new TypeError('setColorScheme: expected "light", "dark" or "system"');
    appearance = scheme;
    dom.rootProp("appearance", scheme);
    fields.colorScheme.set(scheme === "system" ? systemScheme : scheme);
  };
  // nsh-js's `setFontScale` (`env.rs`), checked as the f32 the core keeps:
  // shown at once; the engine keeps it over what it reports, and reports
  // the system's again for "system".
  let requestedFontScale = null;
  const setFontScale = scale => {
    const f32 = typeof scale === "number" ? Math.fround(scale) : NaN;
    if (scale !== "system" && !(f32 > 0 && f32 < Infinity)) throw new TypeError('setFontScale: expected a finite number above 0 or "system"');
    requestedFontScale = scale === "system" ? null : scale;
    if (requestedFontScale !== null && reactive.untracked(fields.fontScale) !== scale) fields.fontScale.set(scale);
    write(410, [requestedFontScale]);
  };
  // The exports nsh-js's `env.rs` declares for `nsh/device` and
  // `nsh/accessibility` (`DEVICE_EXPORTS`, `ACCESSIBILITY_EXPORTS`), which
  // `nsh` serves too: one object each, so the namespaces the runtime
  // serves under those names (`modules`) are the same values as `nsh`'s.
  // `environment.test.mjs` holds both to `env.rs`.
  const device = {
    horizontalSizeClass: () => fields.horizontalSizeClass(),
    verticalSizeClass: () => fields.verticalSizeClass(),
    windowSize: () => fields.window(), colorScheme: () => fields.colorScheme(), setColorScheme,
    // The engine reports a shade for each appearance; the one shown is read.
    accentColor: () => {
      const accent = fields.accentColor();
      return accent ? accent[fields.colorScheme()] : null;
    },
    // What the engine reports; a page has none to report (an empty list).
    reservedRegions: () => fields.reservedRegions(),
    fontScale: () => fields.fontScale(), setFontScale, pixelRatio: () => fields.pixelRatio(), locale: () => fields.locale(),
    localeSettings: () => fields.localeSettings(), lifecycle: () => fields.lifecycle(), platform,
    shadersAvailable: () => fields.shaders(),
    // The engine's count; a page has no system sleep to hear, so it stays 0.
    wakeCount: () => fields.wakeCount(),
    // The page's `navigator.onLine` and `navigator.connection`, as the
    // engine reports them.
    network: () => fields.network(),
    // A browser page has no performance monitor (its developer tools measure it),
    // so no stats either.
    fpsEnabled: () => false,
    perfStats: () => null,
    inputModality: () => inputModality(),
  };
  const accessibility = { reduceMotion: () => fields.reduceMotion(), screenReaderEnabled: () => fields.screenReader() };
  // nsh-js's `appInfo` (`env.rs`): what the build wrote, handed over by
  // `setup` before the app's modules run.
  let appInfo = readAppInfo("{}");
  const api = {
    ...device, ...accessibility,
    appInfo: () => appInfo,
    safeArea: () => fields.safeArea(), safeAreaInsets: () => insets(), keyboardFrame: () => fields.keyboard(),
    screenReader: () => fields.screenReader(),
    token(name) { tokens(); return invoke(402, [name, fields.colorScheme() === "dark"]); },
    // nsh-js's `setTheme` (`env.rs`): the engine checks and applies it, or
    // throws its `TypeError`; what read a token follows once it took.
    setTheme(theme) { write(406, [theme]); tokens.update(value => value + 1); },
  };
  return {
    api, insets, host: () => fields.host(), titleBar: () => fields.titleBar(),
    modules: { "nsh/device": device, "nsh/accessibility": accessibility },
    update(next) {
      systemScheme = next.colorScheme;
      Object.assign(platform, { ...next.platform, version: "0.0", catalyst: false });
      reactive.batch(() => {
        for (const [name, signal] of Object.entries(fields)) {
          let value = name === "colorScheme" && appearance !== "system" ? appearance : next[name];
          // Keep the exact JS preset when the engine echoes its f32.
          // A different scale (for instance from Rust) still wins.
          if (name === "fontScale" && requestedFontScale !== null) {
            if (value === Math.fround(requestedFontScale)) value = requestedFontScale;
            else requestedFontScale = null;
          }
          const previous = reactive.untracked(signal);
          // A part is written when it changed: a value, or an object's
          // member (the locale settings' languages: one of them, or their
          // number; a reserved region's bounds, down to its origin).
          if (!same(value, previous, 4)) signal.set(value);
        }
      });
      dom.rootProp("layoutDirectionRtl", next.rtl);
    },
    changedTokens() { tokens.update(value => value + 1); },
    setInputModality(modality) { if (reactive.untracked(inputModality) !== modality) inputModality.set(modality); },
    setAppearance(scheme) {
      if (!["light", "dark", "system"].includes(scheme) || appearance === scheme) return;
      appearance = scheme;
      const next = scheme === "system" ? systemScheme : scheme;
      if (reactive.untracked(fields.colorScheme) !== next) fields.colorScheme.set(next);
    },
    // `setLocale`'s language, shown at once; the engine's next environment
    // carries it too.
    showLocale(tag) {
      reactive.batch(() => {
        const settings = reactive.untracked(fields.localeSettings);
        fields.localeSettings.set({ ...settings, languages: [tag, ...settings.languages.filter(l => l !== tag)] });
        fields.locale.set(tag);
      });
    },
    setup(tailwind, theme, scheme, statusBar, app) {
      if (typeof tailwind === "string") dom.rootProp("tailwindTheme", tailwind);
      if (typeof theme === "string") { dom.rootProp("uiTheme", theme); invoke(403, [theme]); tokens.update(value => value + 1); }
      if (["light", "dark", "system"].includes(scheme)) setColorScheme(scheme);
      if (typeof statusBar === "string") write(405, [statusBar]);
      if (typeof app === "string") appInfo = readAppInfo(app);
    },
  };
}
