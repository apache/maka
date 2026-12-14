// Runs a Rust test binary built for wasm32-wasip1 under Node's WASI, as cargo's
// runner (`CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/.github/ci/wasi-test.mjs"`
// from the repository: cargo runs the binary in the package's directory).
//
// nsh-platform-web compiles only for wasm32, so its unit tests cannot run on
// the host. They test what the runtime encodes for the page and never reach
// the page: the imports it declares (the player's functions) are there only
// so the module instantiates, and a test that calls one fails, naming it,
// rather than running on a made-up answer.
import { readFile } from "node:fs/promises";
import { WASI } from "node:wasi";

const [file, ...args] = process.argv.slice(2);
const wasi = new WASI({
  version: "preview1",
  args: [file, ...args],
  env: process.env,
  returnOnExit: true,
});
const module = await WebAssembly.compile(await readFile(file));
const imports = { wasi_snapshot_preview1: wasi.wasiImport };
for (const entry of WebAssembly.Module.imports(module)) {
  if (entry.module === "wasi_snapshot_preview1") continue;
  if (entry.kind !== "function") {
    throw new Error(`unsupported import ${entry.module}.${entry.name} (${entry.kind})`);
  }
  (imports[entry.module] ??= {})[entry.name] = () => {
    throw new Error(`${entry.module}.${entry.name} called: unit tests run without the page`);
  };
}
process.exitCode = wasi.start(await WebAssembly.instantiate(module, imports));
