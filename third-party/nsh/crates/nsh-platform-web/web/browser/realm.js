// Loaded as an external ES module in the app's own same-origin realm.
// Native import(), including top-level await and module cycles, remains
// the browser's module loader. No eval or Function compilation is used.
import { createChunkLoader } from "./loader.js";
const host = globalThis.__nsh_browser_realm;
if (host.sandbox) {
  // Runs inside a dedicated opaque-origin <iframe sandbox="allow-scripts"> with strict CSP.
  // Narrow __nsh_browser_realm to only what facade modules read before executing plugin code.
  Object.defineProperty(globalThis, "__nsh_browser_realm", {
    configurable: false,
    writable: false,
    enumerable: false,
    value: Object.freeze({ modules: host.modules, watch: host.watch }),
  });
} else {
  Object.defineProperty(globalThis, "__nsh_import", { value: createChunkLoader(host.base, host.live, host.import ? url => host.import(host.resolve(url)) : url => import(host.resolve(url)), host.prepareChunk) });
  // Hot updates of development bundles are modules too, imported here.
  host.setImporter(host.import ?? (url => import(url)));
}
if (host.spaceBridge) Object.defineProperty(globalThis, "SpaceBridge", { value: host.spaceBridge, writable: false, enumerable: true, configurable: false });
if (!host.sandbox && host.modules.get("process")) Object.defineProperty(globalThis, "process", { value: host.modules.get("process").default, writable: true, configurable: true });
if (host.modules.get("buffer")) Object.defineProperty(globalThis, "Buffer", { value: host.modules.get("buffer").Buffer, writable: true, configurable: true });
if (!host.sandbox && host.modules.get("crypto")) {
  // Keep browser WebCrypto and extend only this app realm with NSH utilities.
  for (const name of ["createHash", "createHmac", "randomBytes", "randomInt", "randomFill", "randomFillSync"]) globalThis.crypto[name] = host.modules.get("crypto")[name];
  // Browsers omit randomUUID outside secure contexts, such as plain HTTP on a phone.
  if (!globalThis.crypto.randomUUID) globalThis.crypto.randomUUID = host.modules.get("crypto").randomUUID;
}
try {
  await import(host.entry);
  host.ready();
} catch (error) {
  host.failed(error);
}
