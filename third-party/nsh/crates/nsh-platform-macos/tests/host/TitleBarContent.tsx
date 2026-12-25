// A title bar made again around content the app keeps, when the height of
// the window's title bar changes (#7518). `TitleBarContent.test.tsx` runs
// it on the macOS host.
import { mount, signal, Text, View } from "nsh";
import { Button, TitleBar } from "nsh/base";
import { Window, currentWindow, titleBar } from "nsh/desktop";

function App() {
  const window = currentWindow();
  window?.set({ titleBar: { style: "hidden", height: 44 } });
  const presses = signal(0);
  const content = (
    <View style={{ flex: 1, height: "100%", flexDirection: "row", alignItems: "center" }}>
      <Button onPress={() => presses.set(presses() + 1)} accessibilityLabel="Header button" style={{ paddingHorizontal: 12, height: 28, justifyContent: "center" }}>
        <Text>Header</Text>
      </Button>
    </View>
  );
  const bar = (height: number, content: JSX.Element) => <TitleBar style={{ height }}>{content}</TitleBar>;
  return (
    <View style={{ flex: 1 }}>
      <View>{bar(titleBar().height, content)}</View>
      <Button onPress={() => window?.set({ titleBar: { style: "hidden", height: 60 } })} accessibilityLabel="Grow">
        <Text>Grow</Text>
      </Button>
      <Text>{`Presses: ${presses()}`}</Text>
      <Text>{`Height: ${titleBar().height}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
