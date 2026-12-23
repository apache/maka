import { open, test } from "nsh/test";

// UIKit and AppKit tell of the caret an edit leaves before its text; Android,
// GTK, Win32 and the web tell of the text first.
const orders = {
  ios: "selection,text",
  macos: "selection,text",
  android: "text,selection",
  windows: "text,selection",
  linux: "text,selection",
  web: "text,selection",
} as const;

for (const [platform, order] of Object.entries(orders)) {
  test(`an edit on ${platform} reports ${order}`, async () => {
    const app = await open("./App.tsx", { platform: platform as keyof typeof orders });
    await app.type("id:field", "a");
    await app.waitFor(`text:events: ${order}`);
  });
}
