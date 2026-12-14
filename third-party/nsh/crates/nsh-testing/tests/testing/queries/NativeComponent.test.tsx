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
  await app.press("Untitle");
  expect(app.nativeProps("id:wifi")!.props).toEqual({ checked: true });
});

test("a view that is not a native component is rejected", async () => {
  const app = await open("./NativeComponent.tsx");
  expect(() => app.nativeProps("id:plain")).toThrow(/not a native component/);
  await expect(app.nativeEvent("id:plain", "change")).rejects.toThrow(/not a native component/);
});
