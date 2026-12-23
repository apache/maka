// A terminal that switches to read-only and uses its own default colors.
import { Text, View, signal } from "nsh";
import { Terminal, type TerminalRef } from "nsh/base";

export default function BaseTerminalOptions() {
  let term: TerminalRef | undefined;
  const readOnly = signal(false);
  const sent = signal("");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Terminal
        ref={(ref) => (term = ref)}
        accessibilityLabel="Console"
        readOnly={readOnly()}
        palette={{ foreground: "#dddddd", background: "#112233" }}
        onData={({ data }) => sent.set(sent() + data)}
        style={{ height: 120 }}
      />
      <Text>{() => `Sent [${sent().replaceAll("\x1b", "<ESC>")}]`}</Text>
      <View
        testID="term-lock"
        onPress={() => {
          readOnly.set(true);
          term?.write("Read-only output\r\n\x1b[7mInverse\x1b[0m");
        }}
        style={{ height: 24 }}
      />
      <View testID="term-focus" onPress={() => term?.focus()} style={{ height: 24 }} />
    </View>
  );
}
