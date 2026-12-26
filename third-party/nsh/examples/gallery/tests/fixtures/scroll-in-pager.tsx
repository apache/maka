import { List, mount, platform, Scroll, type ScrollRef, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// A paging list whose pages each hold a horizontal scroll view wider than
// the screen (a table's columns): the inner view takes the drags it can
// move for, and a drag past its edge goes on to page.
function App() {
  let first: ScrollRef | undefined;
  const width = signal(0);
  const page = signal(0);
  const x = signal(0);
  const max = signal(0);
  const settle = (offset: { x: number }) => page.set(Math.round(offset.x / width()));
  return (
    <View style={{ flex: 1, paddingTop: 80 }} onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <Text>{`page: ${page()}`}</Text>
      <Text>{`columns: ${Math.round(x())} of ${Math.round(max())}`}</Text>
      <Text>{`Platform: ${platform.os}`}</Text>
      <View role="button" onPress={() => first?.scrollToEnd({ animated: false })} style={{ height: 44, justifyContent: "center" }}>
        <Text>Columns to the end</Text>
      </View>
      <List
        testID="pager"
        horizontal
        pagingEnabled
        scrollbar={false}
        each={[0, 1, 2]}
        estimatedItemSize={400}
        style={{ height: 240 }}
        onMomentumEnd={({ offset }) => settle(offset)}
        onScrollEnd={({ offset }) => settle(offset)}
      >
        {(n) => (
          <View style={{ width: width(), height: 240, flexDirection: "row" }}>
            <View style={{ width: 100, justifyContent: "center", paddingLeft: 12 }}>
              <Text>{`Name ${n()}`}</Text>
            </View>
            <Scroll
              ref={(r: ScrollRef) => {
                if (n() === 0) first = r;
              }}
              testID={`columns-${n()}`}
              horizontal
              scrollbar={false}
              style={{ flex: 1 }}
              onScroll={(e) => {
                if (n() !== page()) return;
                x.set(e.offset.x);
                max.set(e.contentSize.width - e.size.width);
              }}
            >
              <View style={{ flexDirection: "row" }}>
                {[1, 2, 3, 4, 5, 6].map((c) => (
                  <View style={{ width: 120, justifyContent: "center", alignItems: "center", backgroundColor: c % 2 ? "#d8e2f0" : "#f0e2d8" }}>
                    <Text>{`Page ${n()} col ${c}`}</Text>
                  </View>
                ))}
              </View>
            </Scroll>
          </View>
        )}
      </List>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
