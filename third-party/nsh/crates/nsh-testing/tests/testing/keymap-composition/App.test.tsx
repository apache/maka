import { expect, open, test } from "nsh/test";

for (const platform of ["macos", "windows"] as const) {
  test(`keymap bindings do not fire while composing on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.type("id:field", "hel");
    await app.compose("id:field", "ni");
    await app.waitFor("text:composing=[ni]");

    await app.keyboard.press("escape");
    await app.keyboard.press("mod+enter");
    await app.keyboard.press("mod+k");

    expect(app.texts()).toContain("esc=0");
    expect(app.texts()).toContain("modEnter=0");
    expect(app.texts()).toContain("modK=0");
    expect(app.texts()).toContain("escKeys=0");
    expect(app.texts()).toContain("blurs=0");
    expect(app.texts()).toContain("composing=[ni]");
    expect(app.value("id:field")).toBe("hel");
  });

  test(`Return during a composition commits it without firing enter binding on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.type("id:field", "hel");
    await app.compose("id:field", "ni");
    await app.waitFor("text:composing=[ni]");

    await app.keyboard.press("enter");
    await app.waitFor("text:composing=[]");

    expect(app.texts()).toContain("enter=0");
    expect(app.texts()).toContain("submits=0");
    expect(app.texts()).toContain("blurs=0");
    expect(app.value("id:field")).toBe("helni");

    await app.keyboard.press("enter");
    await app.keyboard.press("mod+enter");
    await app.keyboard.press("mod+k");
    await app.keyboard.press("escape");

    expect(app.texts()).toContain("enter=1");
    expect(app.texts()).toContain("modEnter=1");
    expect(app.texts()).toContain("modK=1");
    expect(app.texts()).toContain("esc=1");
    expect(app.texts()).toContain("submits=0");
    expect(app.texts()).toContain("blurs=0");
  });

  test(`keymap bindings fire again after commitComposition on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.type("id:field", "hel");
    await app.compose("id:field", "ni");
    await app.waitFor("text:composing=[ni]");

    await app.press("id:commit");
    await app.waitFor("text:composing=[]");
    expect(app.value("id:field")).toBe("helni");

    await app.keyboard.press("escape");
    await app.keyboard.press("mod+enter");
    await app.keyboard.press("enter");
    await app.keyboard.press("mod+k");

    expect(app.texts()).toContain("esc=1");
    expect(app.texts()).toContain("modEnter=1");
    expect(app.texts()).toContain("enter=1");
    expect(app.texts()).toContain("modK=1");
  });

  test(`keymap bindings fire again after clearing composition on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.type("id:field", "hel");
    await app.compose("id:field", "ni");
    await app.waitFor("text:composing=[ni]");

    await app.compose("id:field", "");
    await app.waitFor("text:composing=[]");
    expect(app.value("id:field")).toBe("hel");

    await app.keyboard.press("escape");
    await app.keyboard.press("mod+enter");
    await app.keyboard.press("enter");
    await app.keyboard.press("mod+k");

    expect(app.texts()).toContain("esc=1");
    expect(app.texts()).toContain("modEnter=1");
    expect(app.texts()).toContain("enter=1");
    expect(app.texts()).toContain("modK=1");
  });
}
