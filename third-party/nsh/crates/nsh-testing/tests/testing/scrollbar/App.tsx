// A scroll view whose `maximumZoomScale` a signal drives: while it can
// zoom it keeps the platform's indicator even with `Scrollbar.setTheme`;
// back at 1:1 the built-in bar takes its place, pinned over the viewport
// however far the content scrolls.
import { mount, signal, Scroll, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Scrollbar } from "nsh/base";

function App() {
  const max = signal(3);
  const offset = signal(0);
  Scrollbar.setTheme({
    mode: "always",
    vertical: {
      class: "absolute inset-y-0 right-0 w-[10px]",
      thumbClass: "w-full",
      accessibilityLabel: "Bar",
    },
  });
  return (
    <View style={{ flex: 1 }}>
      <Scroll
        testID="content"
        maximumZoomScale={max()}
        onScroll={(e) => offset.set(e.offset.y)}
        style={{ width: 300, height: 200 }}
      >
        <View style={{ height: 1000 }} />
      </Scroll>
      <View
        testID="unzoom"
        role="button"
        onPress={() => max.set(1)}
        style={{ width: 80, height: 30 }}
      >
        <Text>Unzoom</Text>
      </View>
      <Text>{`Offset ${offset()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
