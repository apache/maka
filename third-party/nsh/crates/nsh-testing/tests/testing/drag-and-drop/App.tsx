import { List, mount, signal, Text, View } from "nsh";

// A source above a virtualized list of 81 rows, each a drop destination
// for the source's card but the odd rows, which refuse it (`canDrop`).
// Lines below say what the rows heard: a drag held near the
// list's bottom edge scrolls it, and the rows it renders on the way are
// destinations at once.
const rows = Array.from({ length: 81 }, (_, i) => i);

function App() {
  const log = signal("none");
  const over = signal("none");
  return (
    <View style={{ flex: 1 }}>
      <View
        testID="source"
        dragValue={{ id: 7, kind: "card" }}
        dragPreview={<Text>Moving card</Text>}
        class="data-dragging:opacity-50"
        style={{ height: 40 }}
      >
        <Text>Card</Text>
      </View>
      <List testID="list" each={rows} estimatedItemSize={40} style={{ height: 400 }}>
        {(row) => (
          <View
            testID={`row-${row()}`}
            canDrop={(v) => row() % 2 === 0 && (v as { kind: string }).kind === "card"}
            onDragOver={({ y, height }) => over.set(`${row()}:${y < height / 2 ? "top" : "bottom"}`)}
            onDrop={({ value }) => log.set(`${(value as { id: number }).id} on ${row()}`)}
            style={{ height: 40 }}
          >
            <Text>{`Row ${row()}`}</Text>
          </View>
        )}
      </List>
      <Text>{`Dropped: ${log()}`}</Text>
      <Text>{`Over: ${over()}`}</Text>
    </View>
  );
}

mount(App);
