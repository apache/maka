// A slider's ref gives the keyboard to the adjustable thumb. A range
// has two stops, addressed in value order.
import { Text, View } from "nsh";
import { Slider, type SliderRef } from "nsh/base";

const parts = {
  class: "w-[200px]",
  trackClass: "h-[20px] justify-center",
  indicatorClass: "h-[4px]",
  thumbClass: "size-[10px] focus:opacity-50",
};

export default function App() {
  let volume!: SliderRef;
  let range!: SliderRef;
  let disabled!: SliderRef;
  return (
    <View style={{ flex: 1, padding: 20, gap: 8 }}>
      <Slider {...parts} ref={volume} defaultValue={50} accessibilityLabel="Volume" />
      <Slider
        {...parts}
        ref={range}
        defaultValue={[20, 80]}
        accessibilityLabel="Maximum"
        startAccessibilityLabel="Minimum"
      />
      <Slider {...parts} ref={disabled} disabled accessibilityLabel="Disabled" />
      <View testID="focus-volume" onPress={() => volume.focus()}><Text>Focus volume</Text></View>
      <View testID="focus-start" onPress={() => range.focus("start")}><Text>Focus minimum</Text></View>
      <View testID="focus-end" onPress={() => range.focus("end")}><Text>Focus maximum</Text></View>
      <View testID="focus-disabled" onPress={() => {
        range.focus();
        disabled.focus();
      }}>
        <Text>Try disabled after focusing the range</Text>
      </View>
    </View>
  );
}
