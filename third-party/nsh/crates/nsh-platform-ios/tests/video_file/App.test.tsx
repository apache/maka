// A local video plays on iOS from an absolute path as from a `file:` URL
// (AVPlayer gets `fileURLWithPath`, as on macOS). The path is from the
// repository's root, where `nsh test` runs:
// `nsh test crates/nsh-platform-ios/tests/video_file --target ios`
import { open, test } from "nsh/test";

test("a video in the data directory plays from its path and its file URL", async () => {
  const app = await open("./App.tsx");
  await app.waitFor("text:path: duration 3.0", { timeout: 20_000 });
  await app.waitFor("text:url: duration 3.0", { timeout: 20_000 });
});

test("a revoked Blob still seeks but cannot be loaded again", async () => {
  const app = await open("./Blob.tsx");
  await app.waitFor("text:retry: unknown or revoked video Blob URL", { timeout: 20_000 });
});
