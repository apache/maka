// A follow-end list (`maintainVisibleContentPosition`) whose rows grow on
// a timer once "Stream" is pressed: while a gesture owns the scroll
// offset the list does not chase its end; released, it follows again.
import { List, Text, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const rows = signal(20);
  const off = signal(0);
  const started = signal(false);
  const stream = () => {
    if (started()) return;
    started.set(true);
    setInterval(() => rows.set(rows() + 1), 600);
  };
  return (
    <View style={{ flex: 1, paddingTop: 64, gap: 8 }}>
      <Text>Rows: {rows()}</Text>
      <Text>Off: {off()}</Text>
      <View testID="stream" onPress={stream}>
        <Text>Stream</Text>
      </View>
      <List
        testID="feed"
        each={Array.from({ length: rows() }, (_, i) => i)}
        initialScrollAtEnd
        maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 80 }}
        onScroll={(e) => off.set(e.offset.y)}
        style={{ height: 200 }}
      >
        {(item) => (
          <View testID={`row${item()}`} style={{ height: 40 }}>
            <Text>Row {item()}</Text>
          </View>
        )}
      </List>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
