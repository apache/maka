// A case of the API's test suite (docs/dev/compatibility.md): `TextView`'s
// search matches, as the app passes them: ranges of its plain text
// (`TextView.plainText`, UTF-16) and the current one, and the ref's
// `revealRange`, on a match and on text outside one, called without a throw.
// The matches' backgrounds and the scroll are drawn and done natively,
// which this platform does not show: `nsh-base`'s tests and the gallery's
// check them (as `core-reveal` checks only the call).
import { Scroll, Text, View, signal } from "nsh";
import { TextView, type TextViewRef } from "nsh/base";

const MARKDOWN = `${"A line of filler text that wraps. ".repeat(40)}\n\nThe needle is here ☕.`;

function App() {
  let view: TextViewRef | undefined;
  const called = signal("none");
  const text = TextView.plainText(TextView.parse(MARKDOWN));
  const at = text.indexOf("needle");
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Text>{`Called: ${called()}`}</Text>
      <Text>{`Needle at: ${at}`}</Text>
      <Scroll style={{ height: 100 }}>
        <TextView
          ref={(r) => (view = r)}
          markdown={MARKDOWN}
          searchMatches={[{ start: at, end: at + "needle".length }]}
          currentSearchMatch={0}
        />
      </Scroll>
      <View
        testID="reveal"
        onPress={() => {
          view?.revealRange({ start: at, end: at + "needle".length });
          view?.revealRange({ start: 0, end: 0 });
          called.set("revealRange");
        }}
        style={{ height: 20 }}
      />
    </View>
  );
}

export default App;
