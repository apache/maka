// The keyboard's context menu key on a focused `ContextMenu` trigger: its system menu opens.
import { mount, signal, Text, View } from "nsh";
import { ContextMenu } from "nsh/base";

const said = signal("nothing");

mount(() => (
  <View style={{ flex: 1, paddingTop: 40, padding: 16, gap: 12 }}>
    <ContextMenu
      items={[{ id: "star", label: "Star" }]}
      onSelect={({ id }) => said.set(`chose ${id}`)}
      trigger={
        <View testID="note" focusable onFocus={() => said.set("note focused")} style={{ padding: 16, borderWidth: 1 }}>
          <Text>note</Text>
        </View>
      }
    />
    <Text>{said()}</Text>
  </View>
));
