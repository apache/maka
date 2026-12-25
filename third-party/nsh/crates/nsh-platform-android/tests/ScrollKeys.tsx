// The page of scroll-keys.test.tsx: a scroll view with nothing in it to focus.
// F1 to F3 show the other pages, as a button would be a stop for the arrows.
import { keymap, List, mount, Scroll, signal, Text, View } from "nsh";
import { Dialog, Input } from "nsh/base";

const page = signal("text");
const y = signal(0);
const x = signal(0);
const pressed = signal(0);
const text = signal("");
const inDialog = signal(0);
const cells = Array.from({ length: 60 }, (_, i) => i);

keymap.bind("f1", () => page.set("controls"));
keymap.bind("f2", () => page.set("rtl"));
keymap.bind("f3", () => page.set("dialog"));

function Tall() {
  return (
    <Scroll style={{ flex: 1 }} onScroll={e => y.set(e.offset.y)}>
      <View style={{ height: 3000 }} />
    </Scroll>
  );
}

function App() {
  return (
    <View style={{ flex: 1 }}>
      <Text>{`y:${Math.round(y())}`}</Text>
      <Text>{`x:${Math.round(x())}`}</Text>
      <Text>{`pressed:${pressed()}`}</Text>
      <Text>{`dialog:${Math.round(inDialog())}`}</Text>
      {page() === "controls" && (
        <View>
          <View testID="button" onPress={() => pressed.set(pressed() + 1)} style={{ height: 40 }}>
            <Text>button</Text>
          </View>
          <Input testID="field" value={text()} onChange={e => text.set(e.value)} style={{ height: 40 }} />
        </View>
      )}
      {page() === "rtl" ? (
        <View style={{ flex: 1, direction: "rtl" }}>
          <List horizontal each={cells} estimatedItemSize={80} style={{ flex: 1 }} onScroll={e => x.set(e.offset.x)}>
            {() => <View style={{ width: 80, height: 300 }} />}
          </List>
        </View>
      ) : (
        <Tall />
      )}
      <Dialog open={page() === "dialog"} animation="none" onOpenChange={e => !e.open && page.set("text")}>
        <View style={{ width: 300, height: 300, backgroundColor: "#ffffff" }}>
          <Scroll style={{ flex: 1 }} onScroll={e => inDialog.set(e.offset.y)}>
            <View style={{ height: 3000 }} />
          </Scroll>
        </View>
      </Dialog>
    </View>
  );
}

mount(() => <App />);
