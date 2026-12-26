// The browser runtime's environment without nsh.wasm:
// `node --test crates/nsh-platform-web/web/browser/environment.test.mjs`.
// A stand-in reactive graph records what the environment writes.
import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createEnvironment } from "./environment.js";

/** The environment on signals that count their writes (`writes`); `invoke`
 * stands in for the engine's calls. */
function environment(invoke = () => undefined, wake = () => {}) {
  const writes = [];
  const reactive = {
    signal(value) {
      const read = () => value;
      read.set = next => { writes.push(next); value = next; };
      read.update = update => read.set(update(value));
      return read;
    },
    untracked: fn => fn(),
    batch: fn => fn(),
    context: fn => fn,
  };
  const env = createEnvironment(reactive, invoke, { rootProp() {} }, wake);
  return { env, writes };
}

/** The locale settings the engine sends, `changes` over Vienna's. */
const settings = (changes = {}) => ({
  languages: ["de-AT", "en-US"], timeZone: "Europe/Vienna", hourCycle: "h23", shortDatePattern: "dd.MM.yy",
  firstDayOfWeek: 1, measurementSystem: "metric", temperatureUnit: "celsius", ...changes,
});

/** What the engine sends (`set_environment` in `src/browser/engine.rs`). */
const engine = (changes = {}) => ({
  horizontalSizeClass: "compact", verticalSizeClass: "regular",
  window: { width: 390, height: 844 }, safeArea: { top: 0, right: 0, bottom: 0, left: 0 }, reservedRegions: [],
  titleBar: { height: 0, left: 0, right: 0 }, keyboard: { height: 0, duration: 250 },
  colorScheme: "light", accentColor: null, fontScale: 1, rtl: false, reduceMotion: false, pixelRatio: 2, screenReader: false,
  locale: "de-AT", host: false, lifecycle: "active", shaders: true, wakeCount: 0, localeSettings: settings(),
  network: { online: true, kind: "wifi", expensive: false, constrained: false, cellularData: "unknown" },
  platform: { name: "web", os: "web", version: "0.0", idiom: "desktop", desktop: true, appleKeyboard: false },
  ...changes,
});

/** The names a native module of nsh-js exports (`const <list>: &[Item]` in `src/env.rs`). */
function declared(source, list) {
  const start = source.indexOf(`pub(crate) const ${list}: &[Item] = &[`);
  assert.ok(start >= 0, `env.rs has no ${list}`);
  const items = source.slice(start, source.indexOf("\n];\n", start));
  return [...items.matchAll(/\(\s*"(\w+)",\s*Export::/g)].map(m => m[1]);
}

test("the environment serves every export of nsh/device and nsh/accessibility", async () => {
  const source = await readFile(new URL("../../../nsh-js/src/env.rs", import.meta.url), "utf8");
  const { env } = environment();
  const modules = { "nsh/device": declared(source, "DEVICE_EXPORTS"), "nsh/accessibility": declared(source, "ACCESSIBILITY_EXPORTS") };
  assert.ok(modules["nsh/device"].includes("lifecycle") && modules["nsh/accessibility"].includes("reduceMotion"), JSON.stringify(modules));
  // `runtime.js` serves `env.api` as `nsh`'s and `env.modules` as the
  // namespaces of those names: each has exactly what `env.rs` declares,
  // the same values as `nsh`'s.
  assert.deepEqual(Object.keys(env.modules ?? {}).sort(), Object.keys(modules).sort());
  for (const [specifier, names] of Object.entries(modules)) {
    const namespace = env.modules[specifier];
    assert.deepEqual(Object.keys(namespace).sort(), [...names].sort(), `the browser runtime's \`${specifier}\``);
    for (const name of names) {
      assert.ok(name in env.api, `the browser runtime's \`nsh\` has no \`${name}\``);
      assert.notEqual(namespace[name], undefined, `${specifier}'s \`${name}\``);
      assert.equal(namespace[name], env.api[name], `${specifier}'s \`${name}\` is nsh's`);
    }
  }
});

test("the input modality is the engine's, none before any input", () => {
  const { env, writes } = environment();
  assert.equal(env.api.inputModality(), null);
  env.setInputModality("pointer");
  assert.equal(env.modules["nsh/device"].inputModality(), "pointer");
  env.setInputModality("keyboard");
  assert.equal(env.api.inputModality(), "keyboard");
  // A report of the same input writes nothing; the environment leaves it.
  env.setInputModality("keyboard");
  env.update(engine());
  assert.equal(env.api.inputModality(), "keyboard");
  assert.deepEqual(writes.slice(0, 2), ["pointer", "keyboard"]);
  assert.equal(writes.filter(value => value === "keyboard").length, 1);
});

test("the browser reports no system wakes", () => {
  const { env } = environment();
  assert.equal(env.api.wakeCount(), 0);
  env.update(engine({ lifecycle: "background" }));
  env.update(engine({ lifecycle: "active" }));
  assert.equal(env.modules["nsh/device"].wakeCount(), 0);
});

test("setTheme hands the theme to the engine and reads the tokens again once it took", () => {
  const calls = [];
  const theme = { cssVars: { light: { brand: "#e11d48" } } };
  const { env, writes } = environment((op, args) => {
    calls.push([op, args]);
    if (op === 406 && args[0]?.cssVars?.light?.brand === "#zz") throw new TypeError("setTheme: `brand`: #zz is no color");
  });
  env.api.setTheme(theme);
  env.api.setTheme(null);
  assert.deepEqual(calls, [[406, [theme]], [406, [null]]]);
  // One write of the tokens' version per theme taken.
  assert.deepEqual(writes, [1, 2]);
  // The engine's refusal reaches the app, and what read a token stays.
  assert.throws(() => env.api.setTheme({ cssVars: { light: { brand: "#zz" } } }), TypeError);
  assert.deepEqual(writes, [1, 2]);
});

test("setFontScale shows the app's text size at once and hands it to the engine", () => {
  const calls = [];
  const { env, writes } = environment((op, args) => calls.push([op, args]));
  env.update(engine({ fontScale: 1 }));
  writes.length = 0;
  env.api.setFontScale(1.3);
  assert.equal(env.api.fontScale(), 1.3);
  // The engine widens its f32 back to a JS number. Neither that echo
  // nor another report should retrigger an effect watching the preset.
  env.update(engine({ fontScale: Math.fround(1.3) }));
  env.update(engine({ fontScale: Math.fround(1.3) }));
  assert.equal(env.api.fontScale(), 1.3);
  assert.deepEqual(writes, [1.3]);
  // `"system"` reaches the engine as `null`; its next report carries the
  // system's text size.
  env.modules["nsh/device"].setFontScale("system");
  // Even the same f32 now belongs to the system.
  env.update(engine({ fontScale: Math.fround(1.3) }));
  assert.equal(env.api.fontScale(), Math.fround(1.3));
  env.update(engine({ fontScale: 2 }));
  assert.equal(env.api.fontScale(), 2);
  assert.deepEqual(calls, [[410, [1.3]], [410, [null]]]);
  for (const scale of [0, -1, NaN, Infinity, 1e300, "1.3", null, undefined]) {
    assert.throws(() => env.api.setFontScale(scale), TypeError, String(scale));
  }
  assert.equal(calls.length, 2);
});

test("the lifecycle is the engine's", () => {
  const { env } = environment();
  // Before the engine reports, the native environment's default.
  assert.equal(env.api.lifecycle(), "active");
  env.update(engine({ lifecycle: "background" }));
  assert.equal(env.api.lifecycle(), "background");
  env.update(engine({ lifecycle: "inactive" }));
  assert.equal(env.api.lifecycle(), "inactive");
});

test("the accent color is the engine's, in the shade of the appearance shown", () => {
  const { env } = environment();
  assert.equal(env.api.accentColor(), null);
  const accentColor = { light: "#005FB8", dark: "#60CDFF" };
  env.update(engine({ accentColor }));
  assert.equal(env.modules["nsh/device"].accentColor(), "#005FB8");
  env.update(engine({ accentColor, colorScheme: "dark" }));
  assert.equal(env.api.accentColor(), "#60CDFF");
  env.api.setColorScheme("light");
  assert.equal(env.api.accentColor(), "#005FB8");
  env.api.setColorScheme("system");
  env.update(engine({ colorScheme: "dark" }));
  assert.equal(env.api.accentColor(), null);
});

test("the network is the engine's", () => {
  const { env, writes } = environment();
  // Before the engine reports, the native environment's default: unknown,
  // which counts as online.
  assert.deepEqual(env.api.network(), {
    online: true, kind: "unknown", expensive: false, constrained: false, cellularData: "unknown",
  });
  env.update(engine());
  assert.equal(env.modules["nsh/device"].network().kind, "wifi");
  const offline = { online: false, kind: "none", expensive: false, constrained: false, cellularData: "unknown" };
  env.update(engine({ network: offline }));
  assert.deepEqual(env.api.network(), offline);
  // The same route again writes nothing.
  const before = writes.length;
  env.update(engine({ network: { ...offline } }));
  assert.equal(writes.length, before);
});

test("the reserved regions are the engine's", () => {
  const { env, writes } = environment();
  // None before the engine reports, as natively.
  assert.deepEqual(env.api.reservedRegions(), []);
  const fold = () => [{ kind: "division", bounds: { origin: { x: 460, y: 0 }, size: { width: 31, height: 669 } } }];
  env.update(engine({ reservedRegions: fold() }));
  assert.deepEqual(env.modules["nsh/device"].reservedRegions(), fold());
  // The same regions again write nothing, down to their bounds' origins.
  const before = writes.length;
  env.update(engine({ reservedRegions: fold() }));
  assert.equal(writes.length, before);
  env.update(engine());
  assert.deepEqual(env.api.reservedRegions(), []);
});

test("whether shaders draw is the engine's", () => {
  const { env } = environment();
  // Before the engine reports, the native environment's default.
  assert.equal(env.api.shadersAvailable(), true);
  env.update(engine());
  assert.equal(env.api.shadersAvailable(), true);
  env.update(engine({ shaders: false }));
  assert.equal(env.api.shadersAvailable(), false);
});

test("the locale settings are the engine's", () => {
  const { env } = environment();
  // Before the engine reports, the native environment's defaults: en-US's
  // in UTC.
  assert.deepEqual(env.api.localeSettings(), {
    languages: ["en-US"], timeZone: "UTC", hourCycle: "h12", shortDatePattern: "M/d/yy",
    firstDayOfWeek: 7, measurementSystem: "us", temperatureUnit: "fahrenheit",
  });
  env.update(engine());
  assert.deepEqual(env.api.localeSettings(), settings());
});

test("a part is written only when it changed", () => {
  const { env, writes } = environment();
  env.update(engine());
  writes.length = 0;
  // The same values, in new objects and arrays, as each report has them.
  env.update(engine());
  assert.deepEqual(writes, []);
  env.update(engine({ lifecycle: "background" }));
  assert.deepEqual(writes, ["background"]);
  writes.length = 0;
  env.update(engine({ lifecycle: "inactive", locale: "fr-FR" }));
  assert.deepEqual(writes, ["fr-FR", "inactive"]);
  writes.length = 0;
  const tokyo = settings({ timeZone: "Asia/Tokyo" });
  env.update(engine({ lifecycle: "inactive", locale: "fr-FR", localeSettings: tokyo }));
  assert.deepEqual(writes, [tokyo]);
  // The same settings, in a new object with a new array of languages.
  writes.length = 0;
  env.update(engine({ lifecycle: "inactive", locale: "fr-FR", localeSettings: settings({ timeZone: "Asia/Tokyo" }) }));
  assert.deepEqual(writes, []);
  // A language fewer is a change, though the ones left are the same.
  const fewer = settings({ timeZone: "Asia/Tokyo", languages: ["de-AT"] });
  env.update(engine({ lifecycle: "inactive", locale: "fr-FR", localeSettings: fewer }));
  assert.deepEqual(writes, [fewer]);
});

test("setup hands over what appInfo reports, as the build wrote it", () => {
  const { env } = environment();
  assert.deepEqual(env.api.appInfo(), { id: null, name: null, version: null, build: null, development: false });
  env.setup(null, null, null, null, JSON.stringify({ id: "com.example.notes", name: "Notes", version: "1.2.0", build: 4, development: true }));
  assert.deepEqual(env.api.appInfo(), { id: "com.example.notes", name: "Notes", version: "1.2.0", build: 4, development: true });
  // The entry's own setup, without the fifth argument, keeps it.
  env.setup(null, null, null, null);
  assert.equal(env.api.appInfo().version, "1.2.0");
});

test("platform.select checks platform.name before platform.os and reads a built-in OS key once", () => {
  const { env } = environment();
  assert.equal(env.api.platform.name, "web");
  let reads = 0;
  assert.equal(env.api.platform.select({ get web() { reads += 1; return undefined; }, desktop: "d", default: "-" }), "d");
  assert.equal(reads, 1);
  assert.equal(env.api.platform.select({ web: null, default: "-" }), null);
  assert.equal(env.api.platform.select(null), undefined);

  env.update(engine({
    platform: { name: "miniprogram", os: "ios", version: "18.0", idiom: "phone", desktop: false, appleKeyboard: true },
  }));
  assert.equal(env.api.platform.name, "miniprogram");
  assert.equal(env.api.platform.select({ miniprogram: "mp", ios: "i", mobile: "m", native: "n", default: "d" }), "mp");
  assert.equal(env.api.platform.select({ miniprogram: undefined, ios: "i", mobile: "m", default: "d" }), "i");
  assert.equal(env.api.platform.select({ web: "w", mobile: "m", default: "d" }), "m");
  assert.equal(env.api.platform.select({ web: "w", native: "n", default: "d" }), "n");
});

test("select taken out of platform picks the same value as platform.select before and after an update", () => {
  const { env } = environment();
  const { platform } = env.api;
  const { select } = platform;
  const web = { web: "w", desktop: "d", default: "-" };
  assert.equal(select(web), platform.select(web));

  env.update(engine({
    platform: { name: "miniprogram", os: "ios", version: "18.0", idiom: "phone", desktop: false, appleKeyboard: true },
  }));
  const miniprogram = { miniprogram: "mp", ios: "i", mobile: "m", native: "n", default: "d" };
  assert.equal(select(miniprogram), platform.select(miniprogram));
});

test("size classes follow the engine, with no write for a resize inside one class", () => {
  const { env, writes } = environment();
  env.update(engine());
  assert.equal(env.api.horizontalSizeClass(), "compact");
  assert.equal(env.api.verticalSizeClass(), "regular");
  writes.length = 0;
  env.update(engine({ window: { width: 599, height: 844 } }));
  assert.deepEqual(writes, [{ width: 599, height: 844 }]);
  env.update(engine({ window: { width: 844, height: 390 }, horizontalSizeClass: "regular", verticalSizeClass: "compact" }));
  assert.equal(env.api.horizontalSizeClass(), "regular");
  assert.equal(env.api.verticalSizeClass(), "compact");
});

test("setAppearance syncs Rust's color scheme override to colorScheme and accentColor", () => {
  const rootProps = [];
  const writes = [];
  const reactive = {
    signal(value) {
      const read = () => value;
      read.set = next => { writes.push(next); value = next; };
      read.update = update => read.set(update(value));
      return read;
    },
    untracked: fn => fn(),
    batch: fn => fn(),
    context: fn => fn,
  };
  const env = createEnvironment(reactive, () => undefined, { rootProp: (name, value) => rootProps.push([name, value]) }, () => {});
  env.update(engine({ colorScheme: "dark", accentColor: { light: "#005FB8", dark: "#60CDFF" } }));
  assert.equal(env.api.colorScheme(), "dark");
  assert.equal(env.api.accentColor(), "#60CDFF");
  rootProps.length = 0;
  writes.length = 0;

  // Switching to light from Rust updates JS without writing the root prop back.
  env.setAppearance("light");
  assert.equal(env.api.colorScheme(), "light");
  assert.equal(env.api.accentColor(), "#005FB8");
  assert.deepEqual(rootProps, []);
  assert.deepEqual(writes, ["light"]);

  // A repeat report or a system environment update keeps the override.
  env.setAppearance("light");
  env.update(engine({ colorScheme: "dark", accentColor: { light: "#005FB8", dark: "#60CDFF" } }));
  assert.equal(env.api.colorScheme(), "light");
  assert.deepEqual(writes, ["light"]);

  // Returning to "system" follows the system scheme again.
  env.setAppearance("system");
  assert.equal(env.api.colorScheme(), "dark");
  assert.equal(env.api.accentColor(), "#60CDFF");
  assert.deepEqual(writes, ["light", "dark"]);
});

// What the engine is to show takes a pump, which nothing makes after a timer
// of the browser's.
test("setting the theme or the font scale wakes the engine", () => {
  const log = [];
  const { env } = environment(op => { log.push(op); }, () => log.push("wake"));
  env.api.setFontScale(1.5);
  assert.deepEqual(log, [410, "wake"]);
  log.length = 0;
  env.api.setTheme({ cssVars: {} });
  assert.deepEqual(log, [406, "wake"]);
  // Reading a token queues nothing.
  log.length = 0;
  env.api.token("primary");
  assert.deepEqual(log, [402]);
});
