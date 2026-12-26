import { mount, Scroll, type ScrollRef, signal, Text, View } from "nsh";

const rows = Array.from({ length: 200 }, (_, i) => `Row ${i + 1}`);

/** A long scroll view scrolled by the app, listing where it came to rest. */
function App() {
  const ends = signal<number[]>([]);
  let ref: ScrollRef | undefined;
  const to = (y: number) => ref?.scrollTo({ y, animated: true });
  const start = (scroll: () => void) => () => {
    ends.set([]);
    scroll();
  };
  return (
    <View style={{ flex: 1, paddingTop: 80 }}>
      <Text>{`ends:${ends().join(",")}`}</Text>
      <Text onPress={start(() => to(3000))}>Go</Text>
      <Text
        onPress={start(() => {
          to(6000);
          setTimeout(() => to(1000), 100);
        })}
      >
        Turn
      </Text>
      <Text
        onPress={start(() => {
          to(6000);
          setTimeout(() => ref?.scrollTo({ y: 2000, animated: false }), 100);
          setTimeout(() => to(4000), 700);
        })}
      >
        Jump
      </Text>
      <Scroll
        ref={(r) => (ref = r)}
        style={{ flex: 1 }}
        onScrollEnd={({ offset }) => ends.update((all) => [...all, Math.round(offset.y)])}
      >
        <Each of={rows}>{(row) => <Text style={{ height: 50 }}>{row()}</Text>}</Each>
      </Scroll>
    </View>
  );
}

mount(() => <App />);
