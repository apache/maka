// A case of the API's test suite (docs/dev/compatibility.md): the look and
// the input props of `Terminal` of `nsh/base`: the app's font
// (`fontFamily`, `fontSize`) and row height (`lineHeight`), the cursor's
// class and style (`cursorClass`, `cursorStyle`), how many lines scrolled
// off the top are kept (`scrollback`), the bell a program rings
// (`onBell`), and what a keyboard composes sent as it changes
// (`sendComposing`).
import { Text, View, signal } from "nsh";
import { Terminal, type TerminalRef } from "nsh/base";

export default function BaseTerminalProps() {
  let term: TerminalRef | undefined;
  const typed = signal("");
  const bells = signal(0);
  const read = signal("");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Terminal
        testID="term-props"
        ref={(r) => (term = r)}
        accessibilityLabel="Live shell"
        fontFamily="Courier"
        fontSize={20}
        lineHeight={30}
        scrollback={2}
        cursorClass="bg-[#00ff00]"
        cursorStyle={{ opacity: 0.5 }}
        sendComposing
        onData={({ data }) => typed.set(typed() + data)}
        onBell={() => bells.set(bells() + 1)}
        style={{ height: 180 }}
      />
      <Text>{() => `Live [${typed()}]`}</Text>
      <Text>{() => `Bells ${bells()}`}</Text>
      <Text>{() => `Kept ${read()}`}</Text>
      <View
        testID="term-fill"
        onPress={() => term?.write("l1\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6\r\nl7\r\nl8\r\nl9\r\nend\x07")}
        style={{ height: 20 }}
      />
      <View
        testID="term-read"
        onPress={async () => {
          const lines = ((await term?.text()) ?? "").split("\n");
          read.set(`${lines.length} ${lines[0]}`);
        }}
        style={{ height: 20 }}
      />
    </View>
  );
}
