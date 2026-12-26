import { DataTable, Input } from "nsh/base";
import { mount, signal, Text, View } from "nsh";

/** Inputs in the cells of a table, whose hit layer takes the presses over
 * them. Their text is centered, so that the middle of each is the middle of
 * its text; the caret of each is shown. */
function App() {
  const caret = signal("none");
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`caret:${caret()}`}</Text>
      <DataTable
        style={{ flex: 1 }}
        rowHeight={60}
        columns={[
          { key: "plain", title: "Plain", width: 150 },
          { key: "select", title: "Selects", width: 150 },
        ]}
        data={[{}]}
        renderCell={(cell) => (
          <Input
            testID={cell.key}
            defaultValue="1234"
            selectTextOnFocus={cell.key === "select"}
            style={{ width: 150, height: 60, textAlign: "center", fontSize: 24 }}
            onSelectionChange={({ start, end }) => caret.set(`${cell.key} ${start}-${end}`)}
          />
        )}
      />
    </View>
  );
}

mount(() => <App />);
