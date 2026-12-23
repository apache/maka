import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { DataTable, type DataTableColumn } from "nsh/base";

// A table whose rows select, over selectable text; what each has selected
// is written under them (#6664).
function App() {
  const columns: DataTableColumn[] = [
    { key: "name", title: "Name", width: 120 },
    { key: "cell", title: "Cell", width: 160 },
  ];
  const rows = [
    { name: "Row 1", cell: "Cell A" },
    { name: "Row 2", cell: "Cell B" },
  ];
  const selected = signal("");
  const row = signal("none");
  return (
    <View style={{ flex: 1 }}>
      <DataTable
        columns={columns}
        data={rows}
        rowSelectable
        style={{ height: 160 }}
        onSelectionChange={({ selection }) => row.set(String(selection?.row ?? "none"))}
      />
      <View selectable style={{ flex: 1, padding: 16 }} onSelectionChange={({ text }) => selected.set(text)}>
        <Text>Selectable text outside table</Text>
      </View>
      <Text>{() => `Selected: ${selected()}`}</Text>
      <Text>{() => `Row: ${row()}`}</Text>
    </View>
  );
}

mount(() => (
  <Window id="main" title="DataTable Focus" width={500} height={400}>
    <App />
  </Window>
));
