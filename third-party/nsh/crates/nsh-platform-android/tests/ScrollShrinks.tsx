// A list at its end whose content and height change under a layout animation.
import { LayoutAnimation, List, mount, signal, Text, View } from "nsh";

const rows = Array.from({ length: 20 }, (_, i) => i);

function App() {
  const height = signal(400);
  const last = signal(2050);
  const follows = signal(true);
  const place = signal("");
  const resize = (to: number) => {
    LayoutAnimation.configureNext(LayoutAnimation.create(200, "linear"));
    height.set(to);
  };
  const Button = (props: { id: string; onPress: () => void }) => (
    <View testID={props.id} onPress={props.onPress} style={{ padding: 8, backgroundColor: "#ddd" }}>
      <Text>{props.id}</Text>
    </View>
  );
  return (
    <View style={{ paddingTop: 40, gap: 8 }}>
      <Text>{place()}</Text>
      <Button id="shrink" onPress={() => {
        resize(200);
        last.set(1050);
      }} />
      <Button id="grow-and-shrink" onPress={() => {
        resize(600);
        setTimeout(() => resize(200), 30);
      }} />
      <Button id="append" onPress={() => {
        follows.set(false);
        last.set(last() + 500);
      }} />
      <List
        each={rows}
        style={{ height: height() }}
        initialScrollAtEnd
        maintainVisibleContentPosition={follows() ? { autoscrollToBottomThreshold: 48 } : undefined}
        onScroll={(e) => {
          const content = e.contentSize.height;
          place.set(`${Math.round(content - e.size.height - e.offset.y)} from the end of ${Math.round(content / 100) * 100}`);
        }}
      >
        {(row) => <View style={{ height: row() === 19 ? last() : 50 }}><Text>{`row ${row()}`}</Text></View>}
      </List>
    </View>
  );
}

mount(() => <App />);
