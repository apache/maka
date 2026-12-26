// Run with --target android: a page's download reaches `onDownload` and is written to the app's data, as on iOS,
// macOS, Linux and Windows.
import { open, test } from "nsh/test";

test("a page's data: download is offered, started and finished with its bytes", async () => {
  const app = await open("./WebViewDownload.tsx");
  await app.waitFor("text:/finished download.txt 13 request/", { timeout: 10000 });
});
