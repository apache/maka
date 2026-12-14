import { expect, open, test } from "nsh/test";

// Escape in a focused field: on the desktops and the web it is reported and
// leaves the field, as the platforms' fields do; an overlay over the field
// closes first. In the newest dialog or sheet the field's Escape closes it
// at once on macOS, Linux and the web (#5445); Windows still leaves the
// field first and closes on the next Escape.
for (const platform of ["macos", "windows", "linux", "web"] as const) {
  test(`escape leaves a field outside any dialog on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.type("id:outside", "hi");
    await app.keyboard.press("escape");
    expect(app.shows("text:log: outside Escape, outside blur")).toBe(true);
    await app.keyboard.press("escape");
    expect(app.shows("text:log: outside Escape, outside blur")).toBe(true);
  });

  test(`escape closes a popover over a field in a dialog first on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open-dialog");
    await app.waitFor("In dialog");
    await app.press("id:open-popover");
    await app.waitFor("In popover");
    await app.type("id:popover-field", "hi");
    await app.keyboard.press("escape");
    await app.waitFor("In popover", { state: "gone" });
    expect(app.shows("In dialog")).toBe(true);
    // The dialog's field, focused when it opened, has lost the focus by then.
    expect(app.shows("text:log: dialog-field blur, popover closed")).toBe(true);
  });
}

// Windows: the first Escape leaves the field, the next closes the dialog.
for (const platform of ["windows"] as const) {
  test(`escape leaves a field in a dialog, then closes it, on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open-dialog");
    await app.waitFor("In dialog");
    await app.type("id:dialog-field", "hi");
    await app.keyboard.press("escape");
    expect(app.shows("text:log: dialog-field Escape, dialog-field blur")).toBe(true);
    expect(app.shows("In dialog")).toBe(true);
    await app.keyboard.press("escape");
    await app.waitFor("In dialog", { state: "gone" });
    expect(app.shows("text:log: dialog-field Escape, dialog-field blur, dialog cancel")).toBe(true);
  });

  test(`escape leaves a field in a sheet, then closes it, on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open-sheet");
    await app.waitFor("In sheet");
    await app.type("id:sheet-field", "hi");
    await app.keyboard.press("escape");
    expect(app.shows("text:log: sheet-field Escape, sheet-field blur")).toBe(true);
    expect(app.shows("In sheet")).toBe(true);
    await app.keyboard.press("escape");
    await app.waitFor("In sheet", { state: "gone" });
    expect(app.shows("text:log: sheet-field Escape, sheet-field blur, sheet closed")).toBe(true);
  });

}

// macOS, Linux and the web: one Escape in the field closes the dialog, as
// their native dialogs do.
for (const platform of ["macos", "linux", "web"] as const) {
  test(`escape in a field in a dialog closes it on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open-dialog");
    await app.waitFor("In dialog");
    await app.type("id:dialog-field", "hi");
    await app.keyboard.press("escape");
    await app.waitFor("In dialog", { state: "gone" });
    expect(app.shows("text:log: dialog-field Escape, dialog cancel")).toBe(true);
  });

  test(`escape in a field in a sheet closes it on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open-sheet");
    await app.waitFor("In sheet");
    await app.type("id:sheet-field", "hi");
    await app.keyboard.press("escape");
    await app.waitFor("In sheet", { state: "gone" });
    expect(app.shows("text:log: sheet-field Escape, sheet closed")).toBe(true);
  });
}

// A phone's field does nothing with a hardware keyboard's Escape: it keeps
// the focus and the dialog stays.
for (const platform of ["ios", "android"] as const) {
  test(`escape in a field in a dialog does nothing on ${platform}`, async () => {
    const app = await open("./App.tsx", { platform });
    await app.press("id:open-dialog");
    await app.waitFor("In dialog");
    await app.type("id:dialog-field", "hi");
    await app.keyboard.press("escape");
    expect(app.shows("In dialog")).toBe(true);
    expect(app.shows("text:log: ")).toBe(true);
  });
}
