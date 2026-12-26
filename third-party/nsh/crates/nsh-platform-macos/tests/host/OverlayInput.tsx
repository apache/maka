// A combobox in an anchored overlay, which the macOS host shows in a panel of
// its own, with whether its list is open written under the anchor.
// `OverlayInput.test.tsx` runs it on the macOS host.
import { mount, Overlay, signal, Text, View, type ViewRef } from "nsh";
import { Combobox } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const anchor = signal<ViewRef | undefined>(undefined);
  const open = signal(false);
  return (
    <View style={{ flex: 1, padding: 16, gap: 8, backgroundColor: "white" }}>
      <View ref={(ref) => anchor.set(ref)} style={{ width: 120, height: 24 }}>
        <Text>Anchor</Text>
      </View>
      <Text>{`List: ${open() ? "open" : "closed"}`}</Text>
      <If when={anchor()}>
        <Overlay
          anchor={anchor()}
          placement="bottom"
          align="start"
          offset={40}
          style={{ width: 280, padding: 8, backgroundColor: "#eeeeee" }}
        >
          <Combobox
            inputTestID="combo"
            placeholder="Fruit"
            items={[
              { value: "apple", title: "Apple" },
              { value: "pear", title: "Pear" },
            ]}
            open={open()}
            onOpenChange={(event) => open.set(event.open)}
            style={{ width: 264, height: 28 }}
          />
        </Overlay>
      </If>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
