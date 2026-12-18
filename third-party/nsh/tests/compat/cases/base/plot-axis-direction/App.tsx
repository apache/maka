import { mount, signal, Text, View } from "nsh";
import { Plot, PlotAxis } from "nsh/base/plot";

mount(() => {
  const rtl = signal(false);
  return (
    <View style={{ flex: 1, alignItems: "center", padding: 32, gap: 16, backgroundColor: "#ffffff" }}>
      <View testID="flip" onPress={() => rtl.set(!rtl())} style={{ height: 24, width: 100 }}>
        <Text>Flip direction</Text>
      </View>
      <View style={{ direction: rtl() ? "rtl" : "ltr" }}>
        <Plot testID="plot" style={{ width: 200, height: 100, backgroundColor: "#dddddd" }}
          data={[{ x: 0, y: 0 }, { x: 1, y: 10 }]} x="x" y="y"
          yScale={{ type: "linear", domain: [0, 10] }}>
          <PlotAxis placement="left" tickValues={[5]} format={() => "Left outside"} />
          <PlotAxis placement="left" labelPlacement="inside" tickValues={[5]} format={() => "Left inside"} />
          <PlotAxis placement="right" tickValues={[5]} format={() => "Right outside"} />
          <PlotAxis placement="right" labelPlacement="inside" tickValues={[5]} format={() => "Right inside"} />
        </Plot>
      </View>
    </View>
  );
});
