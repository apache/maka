import { type TouchPointer, expect, open, test } from "nsh/test";

test("touch puts several fingers down, each with its own identifier, tick by tick", async () => {
  const app = await open("./App.tsx", { platform: "ios" });
  await app.press("id:case-events-multi-touch");
  const fingers: TouchPointer[] = [
    { id: 1, actions: [{ type: "down", target: "id:plot", position: { x: 100, y: 50 } }, { type: "move", position: { x: 60, y: 50 } }] },
    { id: 2, actions: [{ type: "pause" }, { type: "down", target: "id:plot", position: { x: 300, y: 50 } }] },
  ];
  await app.touch(fingers);
  await app.touch([{ id: 1, actions: [{ type: "up" }] }, { id: 2, actions: [{ type: "cancel" }] }]);
  expect(app.texts()).toContain(
    "ask n=1 x0=100; grant; start 1/1; start 2/1,2; move 1@60,50 2@300,50; end 1/2; cancel 2/; terminate",
  );
});
