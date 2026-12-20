// The browser host's standard modules without a browser or nsh.wasm:
// `node --test crates/nsh-platform-web/web/browser/standard.test.mjs`.
import test from "node:test";
import assert from "node:assert/strict";
import { createStandard } from "./standard.js";

test("buffer exports the same binary-string helpers and limits by name and by default", () => {
  const mod = createStandard(() => {}, () => true).get("buffer");
  const { atob, btoa, constants } = mod;
  assert.equal(mod.default.Buffer, mod.Buffer);
  assert.equal(mod.default.atob, atob);
  assert.equal(mod.default.btoa, btoa);
  assert.equal(mod.default.constants, constants);
  assert.equal(mod.default.btoa("\x00\xff"), "AP8=");
  assert.equal(atob("AP8="), "\x00\xff");
  assert.throws(() => btoa("中"), { name: "InvalidCharacterError" });
  assert.equal(constants.MAX_LENGTH, mod.kMaxLength);
  assert.ok(constants.MAX_STRING_LENGTH > 0);
});

function setup() {
  const calls = [];
  let nextId = 0;
  const invoke = (op, args) => {
    calls.push([op, args]);
    if (op === 900 || op === 906) return ++nextId;
    return [];
  };
  const modules = createStandard(invoke, () => true);
  return { calls, crypto: modules.get("crypto"), zlib: modules.get("zlib") };
}

const memoryBytes = view => new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
const assertBytes = (actual, expected) => assert.deepEqual(Array.from(actual), Array.from(expected));
const uint16 = () => new Uint16Array([0x1234, 0xabcd]);
const dataView = () => new DataView(Uint8Array.from([0x12, 0x34, 0xab, 0xcd]).buffer);
const middleView = () => new Uint16Array(Uint8Array.from([0xff, 0xee, 0x12, 0x34, 0xab, 0xcd, 0xdd]).buffer, 2, 2);

function hashUpdate(input, encoding) {
  const { calls, crypto } = setup();
  crypto.createHash("sha256").update(input, encoding).digest();
  return calls.find(([op]) => op === 903)[1][1];
}

function hmacKey(key) {
  const { calls, crypto } = setup();
  crypto.createHmac("sha256", key).digest();
  return calls.find(([op]) => op === 900)[1][1];
}

function gzipInput(input) {
  const { calls, zlib } = setup();
  zlib.gzipSync(input);
  return calls.find(([op]) => op === 901)[1][1];
}

test("a hash update reads the bytes in memory of a Uint16Array", () => {
  const input = uint16();
  assertBytes(hashUpdate(input), memoryBytes(input));
});

test("a hash update reads the bytes in memory of a DataView", () => {
  const input = dataView();
  assertBytes(hashUpdate(input), memoryBytes(input));
});

test("a hash update reads only a view that starts in the middle of its buffer", () => {
  const input = middleView();
  assertBytes(hashUpdate(input), memoryBytes(input));
});

test("an HMAC key uses the bytes in memory of a Uint16Array", () => {
  const input = uint16();
  assertBytes(hmacKey(input), memoryBytes(input));
});

test("an HMAC key uses the bytes in memory of a DataView", () => {
  const input = dataView();
  assertBytes(hmacKey(input), memoryBytes(input));
});

test("an HMAC key uses only a view that starts in the middle of its buffer", () => {
  const input = middleView();
  assertBytes(hmacKey(input), memoryBytes(input));
});

test("gzipSync reads the bytes in memory of a Uint16Array", () => {
  const input = uint16();
  assertBytes(gzipInput(input), memoryBytes(input));
});

test("gzipSync reads the bytes in memory of a DataView", () => {
  const input = dataView();
  assertBytes(gzipInput(input), memoryBytes(input));
});

test("gzipSync reads only a view that starts in the middle of its buffer", () => {
  const input = middleView();
  assertBytes(gzipInput(input), memoryBytes(input));
});

test("randomFillSync fills a whole ArrayBuffer", () => {
  const { crypto } = setup();
  const target = new ArrayBuffer(32);
  assert.strictEqual(crypto.randomFillSync(target), target);
  assert.ok(new Uint8Array(target).some(byte => byte !== 0));
});

test("randomFillSync with an offset leaves the bytes before it at zero", () => {
  const { crypto } = setup();
  const target = new ArrayBuffer(32);
  crypto.randomFillSync(target, 8);
  const bytes = new Uint8Array(target);
  assert.ok(bytes.subarray(0, 8).every(byte => byte === 0));
  assert.ok(bytes.subarray(8).some(byte => byte !== 0));
});

test("randomFill with a callback fills a whole ArrayBuffer", async () => {
  const { crypto } = setup();
  const target = new ArrayBuffer(32);
  const result = await new Promise((resolve, reject) => {
    crypto.randomFill(target, (error, value) => { if (error) reject(error); else resolve(value); });
  });
  assert.strictEqual(result, target);
  assert.ok(new Uint8Array(target).some(byte => byte !== 0));
});

test("randomUUID makes a version 4 UUID without a browser randomUUID", () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "crypto");
  let next = 0;
  Object.defineProperty(globalThis, "crypto", {
    configurable: true,
    value: { getRandomValues(target) { for (let i = 0; i < target.length; i++) target[i] = next++; return target; } },
  });
  try {
    const { crypto } = setup();
    assert.match(crypto.randomUUID(), /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  } finally {
    Object.defineProperty(globalThis, "crypto", descriptor);
  }
});

test("randomUUID still makes a version 4 UUID after the app realm installs it on crypto", () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "crypto");
  let next = 0;
  const native = { getRandomValues(target) { for (let i = 0; i < target.length; i++) target[i] = next++; return target; } };
  Object.defineProperty(globalThis, "crypto", { configurable: true, value: native });
  try {
    const { crypto } = setup();
    // `realm.js` publishes the module's fallback on the same Crypto object
    // the module captured, in insecure contexts such as plain HTTP on a phone.
    globalThis.crypto.randomUUID = crypto.randomUUID;
    assert.match(globalThis.crypto.randomUUID(), /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  } finally {
    Object.defineProperty(globalThis, "crypto", descriptor);
  }
});

test("randomUUID calls the browser method with the Crypto object as receiver", () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "crypto");
  const native = {
    getRandomValues(target) { throw new Error("the browser randomUUID is expected here"); },
    randomUUID() {
      assert.strictEqual(this, native);
      return "11111111-1111-4111-8111-111111111111";
    },
  };
  Object.defineProperty(globalThis, "crypto", { configurable: true, value: native });
  try {
    const { crypto } = setup();
    assert.equal(crypto.randomUUID(), "11111111-1111-4111-8111-111111111111");
  } finally {
    Object.defineProperty(globalThis, "crypto", descriptor);
  }
});

test("a hash update still decodes a string with an encoding", () => {
  assertBytes(hashUpdate("6869", "hex"), [0x68, 0x69]);
});

test("a hash update still copies a Uint8Array", () => {
  const input = Uint8Array.from([0x12, 0x34, 0xab, 0xcd]);
  assertBytes(hashUpdate(input), memoryBytes(input));
});

test("a hash update still reads a whole ArrayBuffer", () => {
  const input = Uint8Array.from([0x12, 0x34, 0xab, 0xcd]).buffer;
  assertBytes(hashUpdate(input), new Uint8Array(input));
});

test("randomFillSync of a Uint8Array subarray leaves the rest of its buffer alone", () => {
  const { crypto } = setup();
  const buffer = new Uint8Array(24);
  const target = buffer.subarray(8, 16);
  assert.strictEqual(crypto.randomFillSync(target), target);
  assert.ok(buffer.subarray(0, 8).every(byte => byte === 0));
  assert.ok(target.some(byte => byte !== 0));
  assert.ok(buffer.subarray(16).every(byte => byte === 0));
});

test("both UTF-16BE labels preserve byte order, ranges, and the original storage", () => {
  const { Buffer } = createStandard(() => {}, () => true).get("buffer");
  for (const label of ["utf16be", "UTF-16BE"]) {
    assert.equal(Buffer.isEncoding(label), true);
    const text = "A中🌍";
    assert.equal(Buffer.byteLength(text, label), 8);
    assert.equal(Buffer.from(text, label).toString("hex"), "00414e2dd83cdf0d");
    const target = Buffer.alloc(10, "A", label);
    assert.equal(target.write(text, 1, 8, label), 8);
    assert.equal(target.toString(label, 1, 9), text);
    assert.equal(target.toString("hex"), "0000414e2dd83cdf0d41");
    assert.equal(Buffer.from([0xfe, 0xff, 0]).toString(label), "\ufeff\ufffd");
  }
});
