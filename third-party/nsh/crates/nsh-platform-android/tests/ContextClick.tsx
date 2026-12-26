// A mouse's secondary button (a tablet's, a Chromebook's): views that listen to `onContextMenu` (and the views
// inside them) hear it in place of a press; `ContextMenu` opens its system menu; a view nothing around listens
// for is pressed as before; a text field and a web view keep the click.
import { mount, signal, Text, View, WebView } from "nsh";
import { ContextMenu, Input } from "nsh/base";

const said = signal<string[]>([]);
const say = (line: string) => said.set([...said(), line]);

mount(() => (
  <View style={{ flex: 1, paddingTop: 40, padding: 16, gap: 12 }}>
    <View
      testID="listener"
      onContextMenu={(e) => say(`listener menu ${e.pointerType} ${Math.round(e.position.x)}`)}
      onPress={() => say("listener pressed")}
      style={{ padding: 16, gap: 8, backgroundColor: "#e5e7eb" }}
    >
      <View testID="spot" style={{ height: 40 }} />
      <View testID="child" onPress={() => say("child pressed")} style={{ height: 40, backgroundColor: "#cbd5e1" }} />
      <Input testID="field" placeholder="field" style={{ height: 44, borderWidth: 1 }} />
      <View testID="page" style={{ height: 60 }}>
        <WebView html="<p>page</p>" style={{ flex: 1 }} />
      </View>
    </View>
    <View testID="plain" onPress={() => say("plain pressed")} style={{ height: 50, backgroundColor: "#e5e7eb" }} />
    <ContextMenu
      items={[{ id: "star", label: "Star" }]}
      onSelect={({ id }) => say(`chose ${id}`)}
      trigger={
        <View testID="note" style={{ padding: 16, borderWidth: 1 }}>
          <Text>note</Text>
        </View>
      }
    />
    <Text>{said().join(", ")}</Text>
  </View>
));
