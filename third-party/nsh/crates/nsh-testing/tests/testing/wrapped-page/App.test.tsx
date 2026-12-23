import { expect, open, test } from "nsh/test";

// A system header (iOS) and a drawn one (Linux, whose `header` is laid out at the page's size).
for (const platform of ["ios", "linux"] as const) {
  test(`a page in a context provider or a fragment is the stack's page (${platform})`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.waitFor("text:Body provided, theme dark");
    expect(app.layout("id:page-provided")!.height).toBeGreaterThan(0);
    if (platform === "linux") await app.waitFor("text:Header provided");
    await app.press("text:Push");
    await app.waitFor("text:Body fragment, theme none");
    expect(app.layout("id:page-fragment")!.height).toBeGreaterThan(0);
  });
}
