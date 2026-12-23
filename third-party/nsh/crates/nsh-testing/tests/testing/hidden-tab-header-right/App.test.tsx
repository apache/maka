import { expect, open, test } from "nsh/test";

for (const platform of ["android", "ios"] as const) {
  test(`headerRight in a hidden tab shows and hides with the tab (${platform})`, async () => {
    const app = await open("./App.tsx", { platform, width: 400, height: 800 });
    expect(app.shows("id:action-a")).toBe(true);
    expect(app.shows("id:action-b")).toBe(false);

    await app.press("id:action-a");
    expect(app.shows("text:count=1")).toBe(true);

    await app.press("id:tab-b");
    expect(app.shows("id:action-a")).toBe(false);
    expect(app.shows("id:action-b")).toBe(true);

    await app.press("id:action-b");
    expect(app.shows("text:count=2")).toBe(true);

    await app.press("id:tab-a");
    expect(app.shows("id:action-a")).toBe(true);
    expect(app.shows("id:action-b")).toBe(false);

    await app.press("id:action-a");
    expect(app.shows("text:count=3")).toBe(true);
  });
}
