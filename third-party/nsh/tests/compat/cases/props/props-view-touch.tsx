// A case of the API's test suite (docs/dev/compatibility.md): the touch
// settings of every element as the platform receives them: the style
// `pointerEvents`, the props `hitSlop` (a number for every side, or some
// sides), `delayLongPress`, `panActivation` (offsets, a direction, an
// edge) and `focusable` (`false` on a
// pressable, `true` on a view that takes no presses). Its script
// checks each.
import { View } from "nsh";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <View testID="none" style={{ pointerEvents: "none", height: 20 }} />
      <View testID="box-none" style={{ pointerEvents: "box-none", height: 20 }} />
      <View testID="class-box-none" class="pointer-events-box-none h-5">
        <View testID="class-box-none-child" class="h-2" />
      </View>
      <View testID="slop" hitSlop={10} onPress={() => {}} style={{ height: 20 }} />
      <View
        testID="slop-sides"
        hitSlop={{ top: 4, left: 2 }}
        onPress={() => {}}
        style={{ height: 20 }}
      />
      <View testID="long" delayLongPress={800} onLongPress={() => {}} style={{ height: 20 }} />
      <View
        testID="pan"
        panActivation={{ activeOffsetX: 20, failOffsetY: 10 }}
        onTouchStart={() => {}}
        style={{ height: 20 }}
      />
      <View
        testID="pan-way"
        panActivation={{ direction: "right", activeOffsetX: 16 }}
        onPanStart={() => {}}
        style={{ height: 20 }}
      />
      <View
        testID="pan-edge"
        panActivation={{ edge: "left" }}
        onPanStart={() => {}}
        style={{ height: 20 }}
      />
      <View testID="unfocusable" focusable={false} onPress={() => {}} style={{ height: 20 }} />
      <View testID="stop" focusable style={{ height: 20 }} />
      <View testID="plain" onPress={() => {}} style={{ height: 20 }} />
    </View>
  );
}

export default App;
