// Run with --target android: an image whose box has no size yet still loads,
// so an app can size the box from the natural size `onLoad` reports.
import { expect, open, test } from "nsh/test";

test("an image without a size loads and reports its natural size", async () => {
  const app = await open("./ImageUnsized.tsx");
  await app.waitFor("Photo 4×2");
  await app.waitFor("Drawing 40×20");
  for (const id of ["id:photo", "id:drawing"]) {
    const frame = app.layout(id)!;
    expect(Math.round(frame.width)).toBe(120);
    expect(Math.round(frame.height)).toBe(60);
  }
});
