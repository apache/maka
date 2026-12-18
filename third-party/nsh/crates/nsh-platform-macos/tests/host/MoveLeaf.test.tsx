// A leaf moved to another parent while the one it left is still listing
// it: taking it out of that list must not hold its own back-reference
// borrowed, which panicked (RefCell already borrowed) and aborted the app.
import { open, test } from "nsh/test";

test("a text leaf moves between two parents that both stay", async () => {
  const app = await open("./MoveLeaf.tsx", { width: 320, height: 200 });
  await app.waitFor("side=a");
  for (const side of ["b", "a", "b", "a"]) {
    await app.press("id:swap");
    await app.waitFor(`side=${side}`);
  }
  await app.waitFor("moved");
});
