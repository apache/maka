import { expect, open, test } from "nsh/test";
import { resolve } from "path";
import { pathToFileURL } from "url";

const fixturePath = "tests/testing/paste/sample note.txt";
const fixtureUrl = import.meta.url.startsWith("file:")
  ? new URL("./sample note.txt", import.meta.url).href
  : pathToFileURL(resolve(fixturePath)).href;

test("pastes a file passed as a file: URL with percent-encoded characters", async () => {
  const app = await open("./Files.tsx");
  expect(fixtureUrl.startsWith("file:")).toBe(true);
  expect(fixtureUrl).toContain("sample%20note.txt");
  await app.paste("id:field", { files: [fixtureUrl] });
  await app.waitFor("text:Files: sample note.txt|text/plain|15|hello from file");
});

test("pastes a file passed as a plain filesystem path", async () => {
  const app = await open("./Files.tsx");
  await app.paste("id:field", { files: [fixturePath] });
  await app.waitFor("text:Files: sample note.txt|text/plain|15|hello from file");
});

test("rejects invalid and non-local file: URLs", async () => {
  const app = await open("./Files.tsx");
  await expect(() =>
    app.paste("id:field", { files: ["file://example.com/sample.txt"] }),
  ).rejects.toThrow("local file");
  await expect(() => app.paste("id:field", { files: ["file://[::1"] })).rejects.toThrow(
    "invalid file URL",
  );
});
