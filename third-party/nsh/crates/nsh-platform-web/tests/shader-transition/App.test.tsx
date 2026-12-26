// A `ShaderTransition` starts and turns around on the web. The standard
// clock panics in WebAssembly, which took the whole runtime down as the
// first one mounted. Run with
// `nsh test crates/nsh-platform-web/tests/shader-transition --target web`.
import { open, test } from "nsh/test";

test("a shader transition mounts, runs and turns around", async () => {
  const app = await open("./App.tsx", { width: 400, height: 400 });
  await app.waitFor("text:Page 1");
  await app.press("text:Next");
  await app.waitFor("text:Page 2");
  // Back while the first run goes: it turns around.
  await app.press("text:Previous");
  await app.waitFor("text:Page 1");
});
