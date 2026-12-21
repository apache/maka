import { List, mount, signal, Text, View } from "nsh";
import type { ListRef } from "nsh";

// The last row fills the window on its own. No new item needs the cells
// left behind when we scroll into it.
const rows = [0, 1, 2, 3];
const height = signal(60);
const seen = signal("");
let list: ListRef | undefined;

mount(() => (
  <View>
    <View onPress={() => height.set(height() === 60 ? 120 : 60)}>
      <Text>Resize</Text>
    </View>
    <View onPress={() => {
      seen.set("");
      list?.scrollTo({ y: 0, animated: false });
    }}>
      <Text>Top</Text>
    </View>
    <Text>Seen:{seen()}</Text>
    <List
      ref={list}
      testID="list"
      each={rows}
      estimatedItemSize={40}
      style={{ height: 200 }}
      onViewableItemsChange={({ viewableItems }) => {
        seen.set(`${seen()}[${viewableItems.map((row) => row.index)}]`);
      }}
    >
      {(i) => (
        <View testID={`row${i()}`} style={{ height: i() === 0 ? height() : i() === 3 ? 700 : 40 }} />
      )}
    </List>
  </View>
));
