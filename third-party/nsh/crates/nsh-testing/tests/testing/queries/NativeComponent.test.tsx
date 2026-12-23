import { expect, open, test } from "nsh/test";

test("a native component's name and last props are read, and its events emitted", async () => {
  const app = await open("./NativeComponent.tsx");
  expect(app.nativeProps("id:wifi")).toEqual({
    name: "acme.toggle",
    props: { checked: false, title: "Wi-Fi" },
  });
  expect(app.nativeProps("id:missing")).toBeNull();
  await app.nativeEvent("id:wifi", "change", { checked: true });
  expect(app.shows("text:on")).toBe(true);
  expect(app.nativeProps("id:wifi")!.props.checked).toBe(true);
  expect(app.nativeCommands("id:wifi")).toEqual([{ name: "ack", args: { checked: true } }]);
  await app.press("Untitle");
  expect(app.nativeProps("id:wifi")!.props).toEqual({ checked: true });
});

test("native commands are read idempotently and isolated per view", async () => {
  const app = await open("./NativeComponent.tsx");
  expect(app.nativeCommands("id:wifi")).toEqual([]);
  expect(app.nativeCommands("id:bt")).toEqual([]);
  await app.press("Pulse");
  await app.press("Seek");
  await app.press("Scan");
  const expected = [
    { name: "pulse", args: null },
    { name: "seek", args: { seconds: 3 } },
  ];
  expect(app.nativeCommands("id:wifi")).toEqual(expected);
  expect(app.nativeCommands("id:wifi")).toEqual(expected);
  expect(app.nativeCommands("id:bt")).toEqual([{ name: "scan", args: null }]);
  expect(app.nativeCommands("id:missing")).toBeNull();
});

test("unmounting discards commands and ignores stale-ref calls", async () => {
  const app = await open("./NativeComponent.tsx");
  await app.press("Pulse");
  expect(app.nativeCommands("id:wifi")).toHaveLength(1);

  await app.press("ToggleMount");
  expect(app.nativeCommands("id:wifi")).toBeNull();
  // Calling command() on the stale ref while unmounted is ignored.
  await app.press("Pulse");
  expect(app.nativeCommands("id:wifi")).toBeNull();

  await app.press("ToggleMount");
  expect(app.nativeCommands("id:wifi")).toEqual([]);
});

test("non-native and ambiguous selectors are rejected", async () => {
  const app = await open("./NativeComponent.tsx");
  expect(() => app.nativeProps("id:plain")).toThrow(/not a native component/);
  expect(() => app.nativeCommands("id:plain")).toThrow(/not a native component/);
  await expect(app.nativeEvent("id:plain", "change")).rejects.toThrow(/not a native component/);

  await app.press("ToggleDup");
  expect(() => app.nativeCommands("id:wifi")).toThrow(/matches 2 views/);
});
