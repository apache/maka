import { mount, type ListRef, List, View } from "nsh";
const items = Array.from({ length: 20 }, (_, i) => i);
function App() {
  let ref: ListRef | undefined;
  return (
    <View testID="root" style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 12, paddingLeft: 8 }}>
      <View testID="b5" onPress={() => ref?.scrollToOffset({ offset: 5, animated: false })} style={{ position: "absolute", left: 8, top: 0, width: 30, height: 10 }} />
      <View testID="b300" onPress={() => ref?.scrollToOffset({ offset: 300, animated: false })} style={{ position: "absolute", right: 8, top: 0, width: 30, height: 10 }} />
      <View testID="box" style={{ direction: "rtl", width: 300, height: 90, marginTop: 8 }}>
        <List ref={(r) => { ref = r; }} horizontal each={items} estimatedItemSize={100} scrollbar={false} fadingEdgeLength={{ start: 60, end: 10 }} style={{ width: 300, height: 90, backgroundColor: "#eeeeee" }}>{() => <View style={{ width: 100, height: 90, backgroundColor: "#e01020" }} />}</List>
      </View>
    </View>
  );
}
mount(App);
