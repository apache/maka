import { open, test } from "nsh/test";

// A page in the surface's own window that is a scroll view of inputs: with the
// keyboard up, the input typed into ends just above it, and a field above it
// in sight stays put when it takes the focus, whether the scroll view only
// gets the keyboard inset ("plain") or the app pads the page by
// `env(keyboard-inset-height)` ("padded"), which must not leave room for the
// keyboard twice.
const FIXTURE = "./fixtures/keyboard-padded-page.tsx";

// Only a real phone (`--target ios` or `android`) shows a software keyboard.
// Headless and browser runs take `host.handlers`, which a real platform
// rejects (`ERR_NSH_TEST_UNSUPPORTED`); the fixture calls none.
async function phone() {
  try {
    await open(FIXTURE, { host: { handlers: { unused: null } } });
    return null;
  } catch (err) {
    if ((err as { code?: string }).code !== "ERR_NSH_TEST_UNSUPPORTED") throw err;
  }
  const app = await open(FIXTURE);
  if (!app.shows("text:/^Platform: (ios|android) /")) return null;
  return app;
}

for (const mode of ["plain", "padded"]) {
  test(`a ${mode} page reveals the input just above the keyboard`, async () => {
    const app = await phone();
    if (!app) return;
    await app.press(`id:mode-${mode}`);
    await app.waitFor(`text:/mode: ${mode} /`);
    await app.host.send("test:pick");
    await app.waitFor("text:/^target: field-/");
    const target = app.texts().find(t => t.startsWith("target: "))!.slice("target: ".length);
    await app.type(`id:${target}`, "abc");
    await app.waitFor("text:/keyboard: up/");
    await app.host.send("test:measure");
    await app.waitFor("text:layout: ok");
    // With the keyboard up, the field above, in sight, takes the focus.
    await app.host.send("test:remember");
    await app.waitFor("text:/^remembered: field-/");
    const above = app.texts().find(t => t.startsWith("remembered: "))!.slice("remembered: ".length);
    await app.type(`id:${above}`, "def");
    await app.host.send("test:still");
    await app.waitFor("text:layout: ok");
  });
}
