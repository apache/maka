import { mount, Overlay, Scroll, signal, Text, View } from "nsh";
import type { Bounds } from "nsh";

function App() {
  const selection = signal("none");
  const caret = signal<Bounds | undefined>(undefined);
  const toolbar = signal("none");
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 60 }}>
      <Scroll testID="page" style={{ height: 400, flexGrow: 0 }}>
        <View style={{ height: 150 }} />
        <View
          selectable
          testID="area"
          // The test's long press goes to views that listen to touches.
          onTouchStart={() => {}}
          style={{ marginLeft: 30, width: 250 }}
          onSelectionChange={({ text, start, bounds, pageBounds }) => {
            caret.set(pageBounds);
            selection.set(JSON.stringify({ text, start, bounds, pageBounds }));
          }}
        >
          <Text testID="first">First</Text>
          <Text testID="second" style={{ marginTop: 20, alignSelf: "flex-start" }}>
            Second
          </Text>
        </View>
        <View style={{ height: 900 }} />
      </Scroll>
      <Text>{`Selection: ${selection()}`}</Text>
      <Text>{`Toolbar: ${toolbar()}`}</Text>
      <If when={caret()}>
        <Overlay anchor={caret()!} placement="top" align="start" onPosition={({ bounds }) => toolbar.set(JSON.stringify(bounds))}>
          <Text>Quote</Text>
        </Overlay>
      </If>
    </View>
  );
}

mount(App);
