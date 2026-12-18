import { expect, open, test } from "nsh/test";

const log = (app: { texts(): string[] }) => app.texts().find((t) => t.startsWith("ask")) ?? "";

test("touch: a second finger joins, moves with the first, and lifts while the other stays down", async () => {
  const app = await open("./App.tsx");
  await app.touch([
    { id: 1, actions: [{ type: "down", target: "id:plot", position: { x: 100, y: 50 } }, { type: "move", position: { x: 60, y: 50 } }] },
    { id: 7, actions: [{ type: "pause" }, { type: "down", target: "id:plot", position: { x: 300, y: 50 } }] },
  ]);
  await app.touch([
    { id: 1, actions: [{ type: "move", position: { x: 40, y: 50 } }, { type: "up" }] },
    { id: 7, actions: [{ type: "move", position: { x: 320, y: 50 } }] },
  ]);
  expect(log(app)).toBe("ask n=1 x0=100; grant; start 1/1; start 7/1,7; move 1@60,50 7@300,50; move 1@40,50 7@320,50; end 1/7");
  await app.touch([{ id: 7, actions: [{ type: "up" }] }]);
  expect(log(app)).toBe("ask n=1 x0=100; grant; start 1/1; start 7/1,7; move 1@60,50 7@300,50; move 1@40,50 7@320,50; end 1/7; end 7/; release");
});

test("touch: coincident fingers start one gesture, a third joins, cancel terminates", async () => {
  const app = await open("./App.tsx");
  await app.touch([{ id: 1, actions: [{ type: "down", target: "id:plot" }, { type: "up" }] }]);
  await app.touch([
    { id: 1, actions: [{ type: "down", target: "id:plot", position: { x: 100, y: 50 } }, { type: "pause" }, { type: "cancel" }] },
    { id: 2, actions: [{ type: "down", target: "id:plot", position: { x: 300, y: 50 } }, { type: "pause" }, { type: "cancel" }] },
    { id: 3, actions: [{ type: "pause" }, { type: "down", target: "id:plot", position: { x: 200, y: 150 } }, { type: "cancel" }] },
  ]);
  expect(log(app)).toBe(
    "ask n=1 x0=195; grant; start 1/1; end 1/; release; ask n=2 x0=200; grant; start 1,2/1,2; start 3/1,2,3; cancel 1,2,3/; terminate",
  );
});

test("touch: one finger lifts and another is cancelled in the same tick", async () => {
  const app = await open("./App.tsx");
  await app.touch([
    { id: 1, actions: [{ type: "down", target: "id:plot", position: { x: 100, y: 50 } }, { type: "up" }] },
    { id: 2, actions: [{ type: "down", target: "id:plot", position: { x: 300, y: 50 } }, { type: "cancel" }] },
  ]);
  expect(log(app)).toBe("ask n=2 x0=200; grant; start 1,2/1,2; end 1/2; cancel 2/; terminate");
});

test("touch: rejects misuse", async () => {
  const app = await open("./App.tsx");
  await expect(() => app.touch([{ id: 1, actions: [{ type: "up" }] }])).rejects.toThrow(/not down/);
  await expect(() => app.touch([{ id: 1, actions: [{ type: "move" }] }])).rejects.toThrow(/needs a `position`/);
  await expect(() => app.touch([{ id: 1, actions: [{ type: "up", target: "id:plot" }] }])).rejects.toThrow(/takes no `target`/);
  await expect(() =>
    app.touch([{ id: 1, actions: [{ type: "pause" }] }, { id: 1, actions: [{ type: "pause" }] }]),
  ).rejects.toThrow(/listed twice/);
  await app.touch([{ id: 1, actions: [{ type: "down", target: "id:plot" }] }]);
  await expect(() => app.touch([{ id: 1, actions: [{ type: "down", target: "id:plot" }] }])).rejects.toThrow(/already down/);
  await expect(() => app.drag("id:plot", { x: 10 })).rejects.toThrow(/lift or cancel/);
  await app.touch([{ id: 1, actions: [{ type: "up" }] }]);
});
