import { mount, signal, Text, View } from "nsh";
import { Slider, type SliderProps } from "nsh/base";

const left = signal(0);
const right = signal(100);
const tall = signal(50);
const off = signal(false);

const look: Partial<SliderProps> = {
  trackStyle: { height: 24, justifyContent: "center" },
  indicatorStyle: { height: 4, backgroundColor: "#cccccc" },
  thumbStyle: { width: 24, height: 24, borderRadius: 12, backgroundColor: "#0969da" },
};

// What SliderBackGestureRegression.java drags, each thumb where the system's back gesture starts.
mount(() => (
  <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 100, paddingHorizontal: 16, gap: 60 }}>
    <Text>{`left ${left()} right ${right()} tall ${tall()} ${off() ? "off" : "on"}`}</Text>
    <Slider value={left()} onChange={({ value }) => left.set(value as number)} accessibilityLabel="Left" disabled={off()} {...look} />
    <Slider value={right()} onChange={({ value }) => right.set(value as number)} accessibilityLabel="Right" {...look} />
    <Slider
      axis="vertical"
      value={tall()}
      onChange={({ value }) => tall.set(value as number)}
      accessibilityLabel="Tall"
      {...look}
      style={{ height: 160, width: 24, marginLeft: -12 }}
      trackStyle={{ width: 24, height: 160, alignItems: "center" }}
      indicatorStyle={{ width: 4, height: 160, backgroundColor: "#cccccc" }}
    />
    <View onPress={() => off.set(!off())} accessibilityLabel="Switch" style={{ alignSelf: "center", width: 80, height: 40, backgroundColor: "#dddddd" }} />
  </View>
));
