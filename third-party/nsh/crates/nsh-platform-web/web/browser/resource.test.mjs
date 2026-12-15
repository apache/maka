// The browser host's resource facade without a browser or nsh.wasm:
// `node --test crates/nsh-platform-web/web/browser/resource.test.mjs`.
import test from "node:test";
import assert from "node:assert/strict";
import { createResource } from "./resource.js";

function load(fetcher) {
  let cleanup;
  const invoke = op => {
    if (op === 800) return 1;
    if (op === 801) return [1, "pending"];
    if (op === 804) return "ready";
    if (op === 805) return "errored";
  };
  const signal = initial => {
    let value = initial;
    const read = () => value;
    read.set = next => { value = next; };
    read.update = update => { value = update(value); };
    return read;
  };
  const reactive = {
    signal,
    batch: fn => fn(),
    untracked: fn => fn(),
    renderEffect: fn => fn(),
    cleanup: fn => { cleanup = fn; },
  };
  createResource(invoke, reactive, () => true, () => {})(fetcher);
  return () => cleanup();
}

test("the signal of a load that resolved is not aborted when the resource goes away", async () => {
  let signal;
  const stop = load(info => { signal = info.signal; return Promise.resolve("done"); });
  await new Promise(resolve => setImmediate(resolve));
  stop();
  assert.equal(signal.aborted, false);
});

test("the signal of a load that returned a plain value is not aborted when the resource goes away", () => {
  let signal;
  const stop = load(info => { signal = info.signal; return "done"; });
  stop();
  assert.equal(signal.aborted, false);
});

test("the signal of a load that failed is not aborted when the resource goes away", async () => {
  let signal;
  const stop = load(info => { signal = info.signal; return Promise.reject(new Error("failed")); });
  await new Promise(resolve => setImmediate(resolve));
  stop();
  assert.equal(signal.aborted, false);
});

test("the signal of a load that still runs is aborted when the resource goes away", () => {
  let signal;
  const stop = load(info => { signal = info.signal; return new Promise(() => {}); });
  stop();
  assert.equal(signal.aborted, true);
});

test("a function source returning the same value does not abort or reload", () => {
  let runs = 0;
  let current = null;
  let listener = null;
  const subs = new Set();
  const signal = initial => {
    let value = initial;
    const listeners = new Set();
    const read = () => { if (listener) listeners.add(listener); return value; };
    read.set = next => {
      if (Object.is(value, next)) return;
      value = next;
      for (const fn of [...listeners]) fn();
    };
    read.update = update => read.set(update(value));
    return read;
  };
  const computed = fn => {
    let value;
    let initialized = false;
    const out = signal(undefined);
    const recompute = () => {
      const prev = listener;
      listener = recompute;
      let next;
      try { next = fn(); } finally { listener = prev; }
      if (!initialized || !Object.is(value, next)) {
        initialized = true;
        value = next;
        out.set(next);
      }
    };
    recompute();
    return () => out();
  };
  const renderEffect = fn => {
    let cleanup;
    const run = () => {
      cleanup?.();
      cleanup = undefined;
      const prev = listener;
      const prevCleanup = current;
      listener = run;
      current = c => { cleanup = c; };
      try { fn(); } finally { listener = prev; current = prevCleanup; }
    };
    subs.add(run);
    run();
  };
  const invoke = op => {
    if (op === 800) return 1;
    if (op === 801) return [++runs, "pending"];
    if (op === 802) return "unresolved";
    if (op === 804) return "ready";
    if (op === 805) return "errored";
  };
  const reactive = {
    signal,
    computed,
    batch: fn => fn(),
    untracked: fn => { const prev = listener; listener = null; try { return fn(); } finally { listener = prev; } },
    renderEffect,
    cleanup: fn => current?.(fn),
  };
  const route = signal("settings");
  const seen = [];
  const signals = [];
  const res = createResource(invoke, reactive, () => true, () => {})(
    () => route().startsWith("settings"),
    (key, info) => { seen.push(key); signals.push(info.signal); return new Promise(() => {}); },
  );
  assert.deepEqual(seen, [true]);
  assert.equal(signals[0].aborted, false);

  // Upstream signal changes, but derived source stays `true`: must not abort or reload.
  route.set("settings/badges");
  assert.deepEqual(seen, [true]);
  assert.equal(signals[0].aborted, false);

  // Explicit refetch still reloads.
  res.refetch();
  assert.deepEqual(seen, [true, true]);
  assert.equal(signals[0].aborted, true);
  assert.equal(signals[1].aborted, false);

  // Derived source changes to `false`: aborts and does not call fetcher.
  route.set("home");
  assert.deepEqual(seen, [true, true]);
  assert.equal(signals[1].aborted, true);

  // Derived source changes back to `true`: reloads once.
  route.set("settings/account");
  assert.deepEqual(seen, [true, true, true]);
});
