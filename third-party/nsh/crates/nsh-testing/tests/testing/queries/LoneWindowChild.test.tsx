import { expect, open, test } from "nsh/test";

for (const platform of ["macos", "ios"] as const) {
  test(`a window's lone child follows what its expression reads (${platform})`, async () => {
    const app = await open("./LoneWindowChild.tsx", { platform });
    expect(app.texts()).toContain("Window 0");
    await app.press("id:bump");
    expect(app.texts()).toContain("Window 1");
    expect(app.texts()).not.toContain("Window 0");
  });
}
