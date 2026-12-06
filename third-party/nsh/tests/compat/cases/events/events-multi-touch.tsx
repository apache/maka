// A case of the API's test suite (docs/dev/compatibility.md): several
// fingers on one view through the responder system. The view takes the
// touches and logs, as text, which fingers each event is about and which
// are down, by their identifiers, and where they are in it.
import { type GestureResponderEvent, Text, View, signal } from "nsh";

function ids(list: GestureResponderEvent["touches"]) {
  return list.map((t) => t.identifier).join(",");
}

export default function MultiTouch() {
  const log = signal<string[]>([]);
  const note = (line: string) => log.update((l) => [...l, line]);
  const touches = (name: string) => (e: GestureResponderEvent) =>
    note(`${name} ${ids(e.changedTouches)}/${ids(e.touches)}`);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <View
        testID="plot"
        style={{ height: 200 }}
        onStartShouldSetResponder={(_, g) => {
          note(`ask n=${g.numberActiveTouches} x0=${g.x0}`);
          return true;
        }}
        onResponderGrant={() => {
          note("grant");
          return true;
        }}
        onResponderStart={touches("start")}
        onResponderMove={(e) =>
          note(`move ${e.touches.map((t) => `${t.identifier}@${t.locationX},${t.locationY}`).join(" ")}`)
        }
        onResponderEnd={touches("end")}
        onResponderRelease={() => note("release")}
        onResponderTerminate={() => note("terminate")}
        onTouchCancel={touches("cancel")}
      />
      <Text>{() => log().join("; ")}</Text>
    </View>
  );
}
