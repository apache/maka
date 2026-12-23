// The packaged page's script (`start.js`) with a stand-in page and runtime:
// `node --test crates/nsh-cli/src/web/start.test.mjs`.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("start.js", import.meta.url), "utf8");
const base = "https://app.example/";

/** An element of the stand-in page: what `start.js` sets on it. */
function element(tag) {
  const listeners = {};
  return {
    tag,
    hidden: false,
    attributes: {},
    children: [],
    listeners,
    setAttribute(name, value) {
      this.attributes[name] = value;
    },
    replaceChildren(...children) {
      this.children = children;
    },
    addEventListener(type, listener) {
      listeners[type] = listener;
    },
    focus() {
      globalThis.document.activeElement = this;
    },
  };
}

let runs = 0;

/** A response to `fetch`: its `bytes` when `ok`, else its HTTP `status`. */
function response(url, { status = 200, bytes = [] } = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    url,
    arrayBuffer: async () => new Uint8Array(bytes).buffer,
  };
}

/**
 * Runs `start.js` on a page that starts `app` with a runtime whose
 * `createPlayer` is `createPlayer`, and resolves with what it did: the
 * player's options, the files it requested and the status element. `app`
 * replaces the page's fields of it, and `fetch` answers its requests.
 */
async function start({ prefetched, createPlayer, app: fields = {}, fetch: answer = (url) => Promise.resolve(response(url)) }) {
  const app = {
    id: "app",
    // A data URL is absolute: the page's base leaves it as it is.
    runtime: `data:text/javascript,${encodeURIComponent("export const createPlayer = (...args) => globalThis.createTestPlayer(...args);")}`,
    wasm: "nsh.0123456789.wasm",
    code: "app.0123456789.js",
    assets: {},
    data: {},
    chunks: {},
    chunkFonts: {},
    sides: {},
    fonts: [],
    ...fields,
  };
  const status = element("div");
  const elements = {
    "nsh-app": { textContent: JSON.stringify(app) },
    status,
    app: element("div"),
  };
  const requested = [];
  let reloads = 0;
  globalThis.document = {
    baseURI: base,
    activeElement: null,
    getElementById: (id) => elements[id] ?? null,
    createElement: element,
  };
  globalThis.location = { reload: () => reloads++ };
  globalThis.fetch = (url) => {
    requested.push(url);
    return answer(url);
  };
  if (prefetched) globalThis.fetches = prefetched;
  else delete globalThis.fetches;
  let options;
  globalThis.createTestPlayer = async (container, opts) => {
    options = opts;
    return createPlayer(container, opts);
  };
  try {
    // A new URL each run: a module is evaluated once per URL.
    runs += 1;
    await import(`data:text/javascript,${encodeURIComponent(`${source}\n// run ${runs}`)}`);
  } finally {
    delete globalThis.createTestPlayer;
  }
  return { options, requested, status, reloads: () => reloads };
}

/** A runtime whose player starts every app. */
const startingPlayer = () => ({
  views: new Map(),
  loadSides: () => Promise.resolve(),
  prefetchSides() {},
  preloadSides() {},
  runModule: () => Promise.resolve(),
});

test("the page takes the responses the head's script requested", async () => {
  const wasm = Promise.resolve({ ok: true, url: "prefetched" });
  const { options, requested, status } = await start({
    prefetched: new Map([[`${base}nsh.0123456789.wasm`, wasm]]),
    createPlayer: startingPlayer,
  });
  assert.equal(options.wasm, wasm);
  assert.deepEqual(requested, []);
  assert.equal(status.hidden, true);
});

test("the app starts when the head's script did not run", async () => {
  const { options, requested, status } = await start({ createPlayer: startingPlayer });
  assert.equal((await options.wasm).url, `${base}nsh.0123456789.wasm`);
  assert.deepEqual(requested, [`${base}nsh.0123456789.wasm`]);
  assert.equal(options.prefetched(`${base}side.0123456789.wasm`), undefined);
  assert.equal(status.hidden, true);
  assert.notEqual(status.className, "failed");
});

test("the page keeps the spinner while the entry's side modules and code load", async () => {
  const hidden = {};
  const loading = async (part) => {
    await Promise.resolve();
    hidden[part] = document.getElementById("status").hidden;
  };
  const { status } = await start({
    createPlayer: () => ({
      ...startingPlayer(),
      loadSides: () => loading("sides"),
      runModule: () => loading("entry"),
    }),
  });
  assert.deepEqual(hidden, { sides: false, entry: false });
  assert.equal(status.hidden, true);
});

test("an error the player reports while starting stays visible when the entry returns", async () => {
  const { status } = await start({
    createPlayer: (container, options) => ({
      ...startingPlayer(),
      runModule: async () => options.onError("Failed to mount"),
    }),
  });
  assert.equal(status.hidden, false);
  assert.equal(status.className, "failed");
  assert.equal(status.children[0].textContent, "This app could not start.");
});

test("a page that could not load the app offers to load it again", async () => {
  const { status, reloads } = await start({
    createPlayer: () => {
      throw new Error("nsh-bindgen.0123456789.js: Failed to fetch");
    },
  });
  assert.equal(status.hidden, false);
  assert.equal(status.className, "failed");
  assert.equal(status.attributes.role, "alert");
  const [heading, button, detail] = status.children;
  assert.equal(heading.textContent, "This app could not be loaded.");
  assert.equal(button.tag, "button");
  assert.equal(button.type, "button");
  assert.equal(button.textContent, "Reload");
  assert.equal(globalThis.document.activeElement, button);
  assert.equal(detail.textContent, "nsh-bindgen.0123456789.js: Failed to fetch");
  button.listeners.click();
  assert.equal(reloads(), 1);
});

test("a font whose first download was answered with HTTP 503 is downloaded again by the next prepare", async () => {
  const font = "nsh.font.woff2";
  const fontUrl = `${base}${font}`;
  let downloads = 0;
  const { options } = await start({
    createPlayer: startingPlayer,
    app: { assets: { [font]: font }, chunkFonts: { lazy: [font] } },
    fetch: (url) => {
      if (url !== fontUrl) return Promise.resolve(response(url));
      downloads += 1;
      return Promise.resolve(downloads === 1 ? response(url, { status: 503 }) : response(url, { bytes: [1, 2, 3] }));
    },
  });
  await assert.rejects(options.prepareChunk("lazy"), /HTTP 503/);
  await options.prepareChunk("lazy");
  assert.equal(downloads, 2);
  assert.deepEqual([...options.readAsset(`asset:/${font}`)], [1, 2, 3]);
});

test("a font whose first download failed to connect is downloaded again by the next prepare", async () => {
  const font = "nsh.font.woff2";
  const fontUrl = `${base}${font}`;
  let downloads = 0;
  const { options } = await start({
    createPlayer: startingPlayer,
    app: { assets: { [font]: font }, chunkFonts: { lazy: [font] } },
    fetch: (url) => {
      if (url !== fontUrl) return Promise.resolve(response(url));
      downloads += 1;
      if (downloads === 1) return Promise.reject(new TypeError("Failed to fetch"));
      return Promise.resolve(response(url, { bytes: [1, 2, 3] }));
    },
  });
  await assert.rejects(options.prepareChunk("lazy"), /Failed to fetch/);
  await options.prepareChunk("lazy");
  assert.equal(downloads, 2);
  assert.deepEqual([...options.readAsset(`asset:/${font}`)], [1, 2, 3]);
});

test("a font that loaded is requested once, also when two chunks that need it are prepared at the same time", async () => {
  const font = "nsh.font.woff2";
  const fontUrl = `${base}${font}`;
  let downloads = 0;
  const { options } = await start({
    createPlayer: startingPlayer,
    app: { assets: { [font]: font }, chunkFonts: { first: [font], second: [font] } },
    fetch: (url) => {
      if (url === fontUrl) downloads += 1;
      return Promise.resolve(response(url, { bytes: [1, 2, 3] }));
    },
  });
  await Promise.all([options.prepareChunk("first"), options.prepareChunk("second")]);
  assert.equal(downloads, 1);
  assert.deepEqual([...options.readAsset(`asset:/${font}`)], [1, 2, 3]);
});
