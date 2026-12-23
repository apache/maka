import { expect, open, test } from "nsh/test";
import { fileURLToPath } from "url";
import { helperPath, helperSiblingUrl, helperUrl } from "./helper.ts";

test("import.meta.url in a test file is a valid file URL", () => {
  const url = new URL(import.meta.url);
  expect(url.protocol).toBe("file:");
  expect(url.pathname.endsWith("/tests/MetaUrl.test.ts")).toBe(true);

  const sibling = new URL("./sibling.txt", import.meta.url);
  expect(sibling.protocol).toBe("file:");
  expect(sibling.pathname.endsWith("/tests/sibling.txt")).toBe(true);

  const filePath = fileURLToPath(import.meta.url);
  expect(filePath.replace(/\\/g, "/").endsWith("/tests/MetaUrl.test.ts")).toBe(true);
  expect(fileURLToPath(sibling).replace(/\\/g, "/").endsWith("/tests/sibling.txt")).toBe(true);
});

test("import.meta.url in an imported helper resolves relative to the helper", () => {
  const url = new URL(helperUrl);
  expect(url.protocol).toBe("file:");
  expect(url.pathname.endsWith("/tests/helper.ts")).toBe(true);

  const sibling = new URL(helperSiblingUrl);
  expect(sibling.protocol).toBe("file:");
  expect(sibling.pathname.endsWith("/tests/sibling.txt")).toBe(true);
  expect(helperSiblingUrl).toBe(new URL("./sibling.txt", import.meta.url).href);

  expect(helperPath.replace(/\\/g, "/").endsWith("/tests/helper.ts")).toBe(true);
});

test("import.meta.url in a headless app matches its platform", async () => {
  const mobile = await open("../App.tsx");
  await mobile.waitFor("text:url: asset:/App.tsx");

  const desktop = await open("../App.tsx", { platform: "macos" });
  await desktop.waitFor("text:scheme: file:");
  await desktop.waitFor("text:ends: /App.tsx");
});
