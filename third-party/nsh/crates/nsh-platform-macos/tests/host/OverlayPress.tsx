// A popover whose content closes it: a press in its panel leaves the
// keyboard with the window it belongs to. `OverlayPress.test.tsx` runs it on
// the macOS host.
import { mount, signal, Text, View } from "nsh";
import { currentWindow, Window } from "nsh/desktop";
import { Popover } from "nsh/base";

function App() {
  const open = signal(false);
  const kept = signal(0);
  const main = currentWindow();
  return (
    <View style={{ flex: 1, padding: 20, gap: 12 }}>
      <Text>{`Focused: ${main.state()?.focused}`}</Text>
      <Text>{`Open: ${open()}`}</Text>
      <Text>{`Kept: ${kept()}`}</Text>
      <Popover
        open={open()}
        onOpenChange={(event) => open.set(event.open)}
        trigger={
          <View style={{ minHeight: 44 }}>
            <Text>Options</Text>
          </View>
        }
      >
        <View onPress={() => kept.set(kept() + 1)} style={{ minHeight: 44 }}>
          <Text>Keep</Text>
        </View>
        <View onPress={() => open.set(false)} style={{ minHeight: 44 }}>
          <Text>Done</Text>
        </View>
      </Popover>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
