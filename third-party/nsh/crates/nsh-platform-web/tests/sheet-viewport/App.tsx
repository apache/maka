import { host, mount, signal, Text, View } from "nsh";
import { Sheet, type SheetDetent } from "nsh/base";

mount(() => {
  const open = signal(false);
  const detent = signal<SheetDetent>({ height: 496 });
  const dimensions = signal("");
  return (
    <View style={{ flex: 1, padding: 12 }}>
      <View role="button" onPress={() => host.call("embed")} style={{ height: 28 }}><Text>Embed</Text></View>
      <View role="button" onPress={() => open.set(true)} style={{ height: 28 }}><Text>Open</Text></View>
      <Text>{dimensions()}</Text>
      <Sheet open={open()} detents={[{ height: 496 }, "large"]} detent={detent()} onOpenChange={({open}) => open.set(open)}>
        <View testID="sheet-body" style={{ flex: 1 }}>
          <View role="button" onPress={() => detent.set("large")} style={{ height: 28 }}><Text>Large</Text></View>
          <View role="button" onPress={async () => dimensions.set(`Geometry ${(await host.call("sheetGeometry") as number[]).join(" ")}`)} style={{ height: 28 }}><Text>Sample</Text></View>
        </View>
      </Sheet>
    </View>
  );
});
