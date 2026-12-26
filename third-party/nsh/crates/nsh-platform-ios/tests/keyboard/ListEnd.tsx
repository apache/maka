import { Input } from "nsh/base";
import { Keyboard, keyboardFrame, List, type ListRef, mount, signal, Text, View } from "nsh";

const rows = Array.from({ length: 24 }, (_, i) => i);

/** A chat aligned to its bottom, over the keyboard. Its composer floats
 * over the list, which keeps its last row clear of it with an end padding
 * as tall: the composer grows by the bottom safe area as the keyboard
 * leaves, after the list did. */
function App() {
  const composer = signal(0);
  const fromEnd = signal(0);
  let offset = 0;
  let list!: ListRef;
  const open = () => keyboardFrame().height > 0;
  return (
    <View style={{ flex: 1, paddingTop: 64, paddingBottom: "env(keyboard-inset-height)", backgroundColor: "#ffffff" }}>
      <View testID="up" onPress={() => list.scrollToOffset({ offset: offset - 10, animated: false })}>
        <Text>Up 10</Text>
      </View>
      <View testID="dismiss" onPress={() => Keyboard.dismiss()}>
        <Text>Dismiss</Text>
      </View>
      <Text>{`keyboard:${open() ? "up" : "down"}`}</Text>
      <Text>{`from end:${fromEnd()}`}</Text>
      <View style={{ flex: 1 }}>
        <List
          ref={(r: ListRef) => (list = r)}
          each={rows}
          alignment="bottom"
          maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 40 }}
          keyboardShouldPersistTaps="handled"
          style={{ flex: 1 }}
          contentStyle={{ paddingBottom: composer() }}
          onScroll={(e) => {
            offset = e.offset.y;
            fromEnd.set(Math.round(e.contentSize.height - e.size.height - e.offset.y));
          }}
        >
          {(row) => (
            <View style={{ height: 44 }}>
              <Text>{`row ${row()}`}</Text>
            </View>
          )}
        </List>
        <View
          onLayout={(e) => composer.set(e.bounds.size.height)}
          style={{ position: "absolute", left: 0, right: 0, bottom: 0, paddingBottom: open() ? 0 : 83, backgroundColor: "#ddffdd" }}
        >
          <Input testID="message" style={{ height: 44 }} />
        </View>
      </View>
    </View>
  );
}

mount(App);
