import { expect, open, test } from "nsh/test";

for (const mode of ["controlled", "uncontrolled"]) {
  test(`${mode} carousel keeps slide identity and follows the RTL track with its keys`, async () => {
    const app = await open("./App.tsx", { platform: "macos", width: 500, height: 350, reducedMotion: true });
    if (mode === "uncontrolled") await app.press("id:uncontrolled");
    const check = (index: number) => {
      expect(app.texts()).toContain(`Index ${index}`);
      const track = app.layout("id:track")!;
      const slide = app.layout(`id:slide-${index}`)!;
      expect(slide.x + slide.width / 2 - (track.x + track.width / 2)).toBe(0);
    };
    await app.press("id:focus");
    await app.keyboard.press("end");
    check(3);
    await app.press("id:flip");
    check(3);
    expect(app.accessibility("id:next")!.disabled).toBe(true);
    await app.press("id:focus");
    await app.keyboard.press("right");
    check(2);
    await app.keyboard.press("left");
    check(3);
    await app.keyboard.press("home");
    check(0);
    await app.press("id:next");
    check(1);
    await app.press("id:previous");
    check(0);
  });
}
