import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { DataTable, type DataTableColumn } from "nsh/base";

// Cells the app draws from a field of their row that no column shows:
// `id:swap` changes that field alone. The cells read a plain array, not the
// signal, so only a new call of `renderCell` shows the new notes.
function App() {
  let rows = [
    { a: "1", note: "x0" },
    { a: "2", note: "x1" },
  ];
  const data = signal(rows);
  const columns: DataTableColumn[] = [{ key: "a", title: "A", width: 160 }];
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <View
        testID="swap"
        style={{ height: 20 }}
        onPress={() => {
          rows = rows.map((row, i) => ({ ...row, note: `y${i}` }));
          data.set(rows);
        }}
      >
        <Text>Swap</Text>
      </View>
      <DataTable
        columns={columns}
        data={data()}
        style={{ flex: 1 }}
        renderCell={(cell) => <Text>{`Note ${rows[cell.row].note}`}</Text>}
      />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
