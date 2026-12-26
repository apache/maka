import { List, mount, signal, Text, View, type ListRef, type ViewRef } from "nsh";

const rows = Array.from({ length: 200 }, (_, i) => `Row ${i}`);

/** Selectable views whose texts are not mounted in the order they are read, with more text after them. */
function App() {
  let list!: ListRef;
  let recycled!: ViewRef;
  let reversed!: ViewRef;
  const selected = signal("");
  const heard = ({ text }: { text: string }) => selected.set(text);
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", padding: 16, paddingTop: 60, gap: 16 }}>
      <View ref={reversed} selectable onSelectionChange={heard}>
        <View style={{ flexDirection: "column-reverse", backgroundColor: "#eeeeee" }}>
          <Text>Second</Text>
          <Text>First</Text>
        </View>
        <Text>Third</Text>
      </View>
      <View ref={recycled} selectable onSelectionChange={heard}>
        <List ref={list} each={rows} keyExtractor={(row: string) => row} style={{ height: 240, backgroundColor: "#eeeeee" }}>
          {(row: () => string) => <View style={{ height: 40 }}><Text>{row()}</Text></View>}
        </List>
        <Text>After the list</Text>
      </View>
      <View testID="reversed" onPress={() => reversed.selectAll()}><Text>Select reversed</Text></View>
      <View testID="scroll" onPress={() => list.scrollToIndex({ index: 53, animated: true })}><Text>Scroll</Text></View>
      <View testID="recycled" onPress={() => recycled.selectAll()}><Text>Select recycled</Text></View>
      <Text testID="selected">{`Selected: ${selected().replaceAll("\n", " / ")}`}</Text>
    </View>
  );
}

mount(App);
