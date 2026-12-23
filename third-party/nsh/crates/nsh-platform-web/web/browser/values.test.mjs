import test from "node:test";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import { Values, EXCEPTION } from "./values.js";

test("owned handles keep identity and reject stale generations", () => {
  const values = new Values();
  const object = { count: 1 };
  const first = values.put(object);
  values.retain(first);
  values.release(first);
  assert.equal(values.get(first), object);
  values.release(first);
  const second = values.put({ count: 2 });
  assert.notEqual(first, second);
  assert.throws(() => values.get(first), ReferenceError);
  assert.equal(values.retained, 1);
  values.release(second);
  assert.equal(values.retained, 0);
});

test("call frames release temporaries even when reentrant calls throw", () => {
  const values = new Values();
  assert.throws(() => values.with([{}, () => {}], outer => {
    values.with([values.get(outer[0])], inner => {
      assert.equal(values.get(inner[0]), values.get(outer[0]));
      throw new Error("callback failed");
    });
  }), /callback failed/);
  assert.equal(values.retained, 0);
});

test("getters preserve thrown errors across the Wasm boundary", () => {
  const values = new Values();
  const memory = new WebAssembly.Memory({ initial: 1 });
  const { value } = values.imports(() => memory);
  const error = new TypeError("getter failure");
  const id = values.put({ get name() { throw error; } });
  new TextEncoder().encodeInto("name", new Uint8Array(memory.buffer));
  const result = value(9, id, 0, 4, 0);
  assert.equal(result, EXCEPTION);
  assert.throws(() => values.result(result), e => e === error);
  assert.equal(values.error, null);
  values.release(id);
  assert.equal(values.retained, 0);
});

test("memory growth refreshes the view and property writes cannot change prototypes", () => {
  const values = new Values();
  const memory = new WebAssembly.Memory({ initial: 1 });
  const { value } = values.imports(() => memory);
  memory.grow(1);
  const text = "long-lived 🦀";
  const bytes = new TextEncoder().encode(text);
  new Uint8Array(memory.buffer, 70000, bytes.length).set(bytes);
  assert.equal(values.result(value(19, 0, 70000, bytes.length, 0)), text);
  values.with([{}, "__proto__", { polluted: true }], ([object, key, proto]) => {
    assert.equal(value(24, object, key, proto, 0), 0);
    assert.equal(Object.getPrototypeOf(values.get(object)), Object.prototype);
    assert.equal(values.get(object).__proto__, values.get(proto));
  });
  assert.equal(values.retained, 0);
});

test("exhausted generations rest until the next accounting and disposal invalidates delayed work", () => {
  const values = new Values();
  values.slots.push({ value: {}, refs: 1, generation: 4095 });
  const last = ((4095 << 20) | 4) >>> 0;
  values.release(last);
  // Not reused while a call into Wasm may still hold the released id.
  const next = values.put({});
  assert.equal(next, 5);
  assert.throws(() => values.get(last), ReferenceError);
  values.release(next);
  // The next accounting runs outside every call: the slot starts over.
  values.collect(() => {});
  assert.deepEqual([values.put({}), values.put({})], [4, ((1 << 20) | 5) >>> 0]);
  assert.throws(() => values.get(last), ReferenceError);
  assert.equal(values.slots.length, 6);
  values.dispose();
  values.dispose();
  values.release(next);
  assert.throws(() => values.get(next), /disposed/);
  assert.throws(() => values.put({}), /disposed/);
  assert.equal(values.retained, 0);
});


test("ids past generation 2048 are released when Wasm passes them as negative i32", () => {
  const values = new Values();
  values.slots.push({ value: undefined, refs: 0, generation: 2048 });
  values.freeSlots.push(4);
  const id = values.put({});
  assert.equal(id, ((2048 << 20) | 4) >>> 0);
  values.release(id | 0);
  assert.equal(values.retained, 0);
  assert.equal(values.put({}), ((2049 << 20) | 4) >>> 0);
});

test("bytes and dates cross app realms without relying on instanceof", () => {
  const values = new Values();
  const memory = new WebAssembly.Memory({ initial: 1 });
  const { value } = values.imports(() => memory);
  const foreign = runInNewContext("({ bytes: new Uint8Array([1, 2, 255]), date: new Date(123456) })");
  values.with([foreign.bytes, foreign.date, new Uint16Array(2), {}], ([bytes, date, wrong, object]) => {
    assert.equal(value(5, bytes, 0, 0, 0), 3);
    value(6, bytes, 0, 3, 0);
    assert.deepEqual([...new Uint8Array(memory.buffer, 0, 3)], [1, 2, 255]);
    assert.equal(value(11, date, 0, 0, 0), 123456);
    assert.ok(Number.isNaN(value(5, wrong, 0, 0, 0)));
    assert.ok(Number.isNaN(value(11, object, 0, 0, 0)));
  });
});

test("every value operation has a code of its own", async () => {
  // Two cases of one code: only the first runs (op 48 made a function
  // where Rust asked for an object's keys).
  const { readFile } = await import("node:fs/promises");
  const source = await readFile(new URL("./values.js", import.meta.url), "utf8");
  const codes = [...source.matchAll(/^\s*case (\d+):/gm)].map(m => Number(m[1]));
  assert.deepEqual(codes.filter((code, i) => codes.indexOf(code) !== i), []);
  const values = new Values();
  const memory = new WebAssembly.Memory({ initial: 1 });
  const { value } = values.imports(() => memory);
  values.makeFunction = () => { throw new Error("not a function's id"); };
  const keys = value(50, values.put({ a: 1, b: 2 }), 0, 0, 0);
  assert.equal(values.get(keys), "a\0b");
});

test("accessor keys are exact numbers, and strings past the generations a number holds", () => {
  const values = new Values();
  const keys = new Set();
  for (const owner of [0, 1, 2 ** 32 - 1]) {
    for (const generation of [0, 1, 2 ** 21 - 1]) {
      const key = values.accessorKey(owner, generation);
      assert.equal(typeof key, "number");
      assert.ok(Number.isSafeInteger(key));
      keys.add(key);
    }
  }
  assert.equal(keys.size, 9);
  assert.equal(values.accessorKey(7, 2 ** 21), `7:${2 ** 21}`);
  assert.notEqual(values.accessorKey(7, 2 ** 21), values.accessorKey(7, 2 ** 21 - 1));
});

test("an accounting waits twenty times as long as the last one took, and at least 100 ms", () => {
  const values = new Values();
  values.lastCollect = 1000;
  values.lastCollectCost = 0.5;
  assert.equal(values.collectDelay(1000), 100);
  assert.equal(values.collectDelay(1060), 40);
  assert.equal(values.collectDelay(1200), 0);
  // A 10 ms accounting is followed by 190 ms without one: a twentieth of the time.
  values.lastCollectCost = 10;
  assert.equal(values.collectDelay(1010), 190);
});

test("signed wasm i32 handles and high-bit u32 IDs normalize to unsigned across value ops", () => {
  const memory = new WebAssembly.Memory({ initial: 1 });
  const values = new Values();
  const seen = { makeNode: [], attach: [], settle: [], wrap: [], makeFunction: [] };
  values.makeNode = (id, text) => {
    seen.makeNode.push([id, text]);
    const node = { id, text };
    values.nodes.set(id, new WeakRef(node));
    values.nodeIds.set(node, id);
    return node;
  };
  values.attach = (_p, id) => { seen.attach.push(id); };
  values.settle = (id) => { seen.settle.push(id); };
  values.wrap = (id, gen) => { seen.wrap.push([id, gen]); return () => {}; };
  values.makeFunction = (id) => { seen.makeFunction.push(id); return () => {}; };
  const { value } = values.imports(() => memory);

  // Advance slot 4 past generation 2048 so its handle crosses bit 31 into signed negative i32.
  let lastSigned = 0;
  for (let i = 0; i < 2050; i++) {
    const id = values.put({ i });
    const signed = id | 0;
    lastSigned = signed;
    assert.equal(values.retain(signed), id);
    assert.equal(value(16, signed, 0, 0, 0), id);
    assert.equal(value(17, signed, 0, 0, 0), 0);
    assert.equal(value(17, signed, 0, 0, 0), 0);
    assert.equal(value(17, signed, 0, 0, 0), 0);
  }
  assert.ok(lastSigned < 0, "expected generation >= 2048 handle to be negative as i32");
  assert.equal(values.retained, 0);

  // High-bit u32 IDs (>= 2^31) across node, promise, accessor, function, edge, and pack ops.
  const highNode = 0x80000005;
  const highPromise = 0x80000006;
  const highOwner = 0x80000007;
  const highGen = 0x80000008;
  const highFn = 0x80000009;

  const nodeHandle = value(39, highNode | 0, 0, 0, 0);
  assert.ok(nodeHandle > 0);
  assert.equal(value(14, nodeHandle | 0, 0, 0, 0), highNode);
  const lookedUp = value(15, highNode | 0, 0, 0, 0);
  assert.equal(values.get(lookedUp), values.get(nodeHandle));

  value(34, nodeHandle | 0, highPromise | 0, 0, 0);
  value(35, nodeHandle | 0, highPromise | 0, 0, 0);
  const wrapped = value(28, highOwner | 0, highGen | 0, 0, 0);
  const fnHandle = value(48, highFn | 0, 0, 0, 0);
  values.edges = [];
  value(46, 1, highOwner | 0, highGen | 0, nodeHandle | 0);
  assert.deepEqual(seen.makeNode, [[highNode, false]]);
  assert.deepEqual(seen.attach, [highPromise]);
  assert.deepEqual(seen.settle, [highPromise]);
  assert.deepEqual(seen.wrap, [[highOwner, highGen]]);
  assert.deepEqual(seen.makeFunction, [highFn]);
  assert.deepEqual(values.edges, [[1, highOwner, highGen, nodeHandle]]);

  for (const h of [nodeHandle, lookedUp, wrapped, fnHandle]) values.release(h);
  // Release puts slot 4 back on the LIFO free list after slot 5..7, so release nodeHandle last to reuse slot 4 (gen >= 2048).
  const reuse = [];
  let objId = 0;
  let reads = 0;
  const obj = { get label() { reads++; return "hello"; } };
  while ((objId | 0) >= 0) {
    if (objId) reuse.push(objId);
    objId = values.put(obj);
  }
  assert.ok((objId | 0) < 0);
  const needed = value(49, objId | 0, 0, 4, 1);
  assert.ok(needed < 0);
  const written = value(49, objId | 0, 0, -needed, 1);
  assert.equal(written, -needed);
  assert.equal(reads, 1);

  for (const h of [...reuse, objId]) values.release(h);
  assert.equal(values.retained, 0);
});

test("JSON FFI ops 53 and 54 round-trip values, enforce limits, and evaluate getters once", () => {
  const memory = new WebAssembly.Memory({ initial: 4 });
  const values = new Values();
  const { value } = values.imports(() => memory);
  const enc = new TextEncoder();
  const dec = new TextDecoder();

  // Op 53: JSON.parse from Wasm memory (own "__proto__" key stays a data property)
  const input = '{"a":1,"b":[true,null,"hi"],"__proto__":{"safe":true}}';
  const inputBytes = enc.encode(input);
  new Uint8Array(memory.buffer, 0, inputBytes.length).set(inputBytes);
  const parsedId = value(53, 0, 0, inputBytes.length, 0);
  const parsed = values.get(parsedId);
  assert.equal(parsed.a, 1);
  assert.deepEqual(parsed.b, [true, null, "hi"]);
  assert.deepEqual(Object.getOwnPropertyDescriptor(parsed, "__proto__").value, { safe: true });
  values.release(parsedId);

  // Op 54: bounded JSON serialization with buffer-growth retry and single getter eval
  let getterCalls = 0;
  const payload = {
    keep: "hello",
    num: 42,
    badNum: NaN,
    big: 123n,
    skipUndef: undefined,
    skipFn: () => {},
    skipSym: Symbol("x"),
    arr: [undefined, () => {}, Symbol("y"), Infinity, 7],
    get computed() {
      getterCalls++;
      return "x".repeat(600);
    },
  };
  const h = values.put(payload);
  const first = value(54, h, 0, 64, 1 << 20);
  assert.ok(first < 0, "expected negative required length when buffer is too small");
  const len = -first;
  const written = value(54, h, 0, len, 1 << 20);
  assert.equal(written, len);
  assert.equal(getterCalls, 1);
  const out = JSON.parse(dec.decode(new Uint8Array(memory.buffer, 0, written)));
  assert.deepEqual(out, {
    keep: "hello",
    num: 42,
    badNum: null,
    big: null,
    arr: [null, null, null, null, 7],
    computed: "x".repeat(600),
  });
  values.release(h);

  // Depth limit (> 64) throws RangeError
  let deep = 1;
  for (let i = 0; i < 65; i++) deep = [deep];
  const deepId = values.put(deep);
  assert.equal(value(54, deepId, 0, 4096, 1 << 20), 0xffffffff);
  assert.ok(values.error instanceof RangeError);
  values.error = null;
  values.hasError = false;
  values.release(deepId);

  // Entry limit throws RangeError
  const bigArr = values.put([1, 2, 3, 4, 5]);
  assert.equal(value(54, bigArr, 0, 4096, 4), 0xffffffff);
  assert.ok(values.error instanceof RangeError);
  values.error = null;
  values.hasError = false;
  values.release(bigArr);

  assert.equal(values.retained, 0);
});

test("boundary calls leave weakened slots weak while retain and op 29 promote surgically", () => {
  const memory = new WebAssembly.Memory({ initial: 1 });
  const values = new Values();
  const { value } = values.imports(() => memory);

  const domParent = {}, domChild = {};
  const sigPeer = () => {}, sigPayload = {};
  const classPeerA = {}, cbA = () => 1;
  const classPeerB = {}, cbB = () => 2;

  values.nodes.set(2, new WeakRef(domParent));
  values.accessors.set(values.accessorKey(10, 0), new WeakRef(sigPeer));
  values.classPeers.set(1, new WeakRef(classPeerA));
  values.classPeers.set(2, new WeakRef(classPeerB));
  values.instances.set(classPeerA, 1);
  values.instances.set(classPeerB, 2);

  const domId = values.put(domChild);
  const sigId = values.put(sigPayload);
  const cbAId = values.put(cbA);
  const cbBId = values.put(cbB);

  values.collect(() => {
    values.edges.push([2, 2, 0, domId]);
    values.edges.push([1, 10, 0, sigId]);
    values.edges.push([0, 1, 0, cbAId]);
    values.edges.push([0, 2, 0, cbBId]);
  });

  // All four traced slots are weakened after accounting.
  for (const id of [domId, sigId, cbAId, cbBId]) {
    assert.equal(values.slot(id).value, undefined);
    assert.ok(values.slot(id).weak);
  }

  // Unrelated boundary entries do not re-strengthen any weakened slots.
  values.boundary(() => {}, () => {}, false);
  values.boundary(() => {}, () => {}, true);
  for (const id of [domId, sigId, cbAId, cbBId]) {
    assert.equal(values.slot(id).value, undefined);
    assert.ok(values.slot(id).weak);
  }

  // Retaining one value promotes only that slot.
  values.retain(sigId);
  assert.equal(values.slot(sigId).value, sigPayload);
  assert.equal(values.slot(sigId).weak, undefined);
  assert.equal(values.slot(domId).value, undefined);
  assert.equal(values.slot(cbAId).value, undefined);
  assert.equal(values.slot(cbBId).value, undefined);

  // Looking up class instance A (op 29) promotes only A's traced callbacks.
  const peerAHandle = values.put(classPeerA);
  assert.equal(value(29, peerAHandle, 0, 0, 0), 1);
  values.release(peerAHandle);
  assert.equal(values.slot(cbAId).value, cbA);
  assert.equal(values.slot(cbAId).weak, undefined);
  assert.equal(values.slot(cbBId).value, undefined);
  assert.equal(values.slot(domId).value, undefined);

  values.release(sigId);
  for (const id of [domId, sigId, cbAId, cbBId]) values.release(id);
  values.dispose();
});
