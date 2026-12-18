import { mount, platform, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// A feed: a page that refreshes when pulled down, with a sideways row of
// cards near its top.
function App() {
  const refreshing = signal(false);
  const refreshes = signal(0);
  const row = signal(0);
  const refresh = () => {
    refreshing.set(true);
    setTimeout(() => {
      refreshes.set(refreshes() + 1);
      refreshing.set(false);
    }, 300);
  };
  return (
    <View style={{ flex: 1, paddingTop: 80 }}>
      <Text>{`refreshes: ${refreshes()}`}</Text>
      <Text>{row() > 0 ? "row: scrolled" : "row: at start"}</Text>
      <Text>{`Platform: ${platform.os}`}</Text>
      <Scroll testID="page" refreshing={refreshing()} onRefresh={refresh} style={{ flex: 1 }}>
        <Scroll testID="row" horizontal scrollbar={false} onScroll={(e) => row.set(e.offset.x)} style={{ height: 160 }}>
          {Array.from({ length: 20 }, (_, i) => (
            <View style={{ width: 140, height: 160, marginRight: 10, justifyContent: "center", alignItems: "center" }}>
              <Text>{`Card ${i + 1}`}</Text>
            </View>
          ))}
        </Scroll>
        {Array.from({ length: 30 }, (_, i) => (
          <View style={{ height: 60, justifyContent: "center", paddingHorizontal: 16 }}>
            <Text>{`Row ${i + 1}`}</Text>
          </View>
        ))}
      </Scroll>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
