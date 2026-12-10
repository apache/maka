// A controlled DockArea whose layout goes from one group to a split and
// back: the first panel's render (its JS holder) moves to another group's
// placeholder, keeping the Rust components made in it (#4655).
import { mount, signal, Text, View } from "nsh";
import { Button, DockArea, type DockAreaLayout, Editor } from "nsh/base";
import { Window } from "nsh/desktop";

const single: DockAreaLayout = { center: { type: "tabs", panels: ["a"], activeIndex: 0 } };
const split: DockAreaLayout = {
  center: {
    type: "split",
    axis: "horizontal",
    children: [
      { type: "tabs", panels: ["a"], activeIndex: 0 },
      { type: "tabs", panels: ["b"], activeIndex: 0 },
    ],
  },
};

function App() {
  const layout = signal<DockAreaLayout>(single);
  const panels = () => (layout().center.type === "split" ? ["a", "b"] : ["a"]);
  const viewPresses = signal(0);
  const buttonPresses = signal(0);
  const text = signal("hello");
  return (
    <View style={{ width: 1000, height: 700 }}>
      <DockArea
        class="flex-1"
        compact={false}
        layout={layout()}
        panels={panels().map((id) => ({ id, closable: false, zoomable: false }))}
        renderTab={(tab) => <Text>{`Tab ${tab.panel}`}</Text>}
        renderPanel={({ id }) => {
          if (id === "b") return <Text>Panel b</Text>;
          return (
            <View class="flex-1 flex-col gap-2 p-2">
              <View class="flex-row gap-2">
                <View testID="plain-view" role="button" class="h-6 w-24" onPress={() => viewPresses.update((n) => n + 1)}>
                  <Text>{`View presses: ${viewPresses()}`}</Text>
                </View>
                <Button testID="count" onPress={() => buttonPresses.update((n) => n + 1)}>
                  <Text>{`Button presses: ${buttonPresses()}`}</Text>
                </Button>
                <Button testID="toggle" onPress={() => layout.set(layout().center.type === "split" ? single : split)}>
                  <Text>Toggle split</Text>
                </Button>
              </View>
              <Text>{`Text: ${text()}`}</Text>
              <Editor testID="editor" class="flex-1" defaultValue="hello" onChange={({ value }) => text.set(value)} />
            </View>
          );
        }}
      />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
