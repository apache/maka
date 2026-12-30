// The action column draws its cells with its own renderCell; the name column
// does only while toggled. Native columns do not
// call JavaScript, including after hiding, reordering and recycling slots.
import { Text, View, signal } from "nsh";
import { DataTable, type DataTableCell, type DataTableColumn, type DataTableRef } from "nsh/base";

export default function BaseDataTableRender() {
  const native = signal(true);
  const hidden = signal(false);
  const reversed = signal(false);
  const note = signal("old");
  const pressed = signal("none");
  const selected = signal("none");
  const dumped = signal("none");
  let table!: DataTableRef;
  const renderCell = (cell: DataTableCell) => (
    <View
      testID={`custom-${cell.key}-${cell.row}`}
      style={{ height: 32 }}
      onPress={() => pressed.set(`${cell.key}:${cell.row}`)}
    >
      <Text>{`Custom ${cell.key}:${cell.row} ${cell.text} ${note()}`}</Text>
    </View>
  );
  const columns = (): DataTableColumn[] => {
    const action: DataTableColumn = { key: "action", title: "Action", width: 120, hidden: hidden(), renderCell };
    const name: DataTableColumn = {
      key: "name",
      title: "Name",
      width: 120,
      align: "end",
      renderCell: native() ? undefined : renderCell,
    };
    return reversed() ? [name, action] : [action, name];
  };
  return (
    <View>
      <DataTable
        ref={r => (table = r)}
        columns={columns()}
        data={Array.from({ length: 100 }, (_, row) => ({ action: `go${row}`, name: `fruit${row}`, note: note() }))}
        // Use a scaled scroll range so the jump updates the logical offset
        // without waiting for a native scroll event in the compat runner.
        rowCount={100_000}
        rowHeader={false}
        cellSelectable
        fontFamily="Menlo"
        fontSize={18}
        onSelectionChange={({ selection }) => selected.set(selection ? `${selection.row}:${selection.column}` : "none")}
        style={{ width: 390, height: 180 }}
      />
      <Text>{`Pressed: ${pressed()}`}</Text>
      <Text>{`Selected: ${selected()}`}</Text>
      <Text>{`Dump: ${dumped()}`}</Text>
      <View testID="toggle-render" style={{ height: 20 }} onPress={() => native.set(!native())} />
      <View testID="toggle-hidden" style={{ height: 20 }} onPress={() => hidden.set(!hidden())} />
      <View testID="reverse" style={{ height: 20 }} onPress={() => reversed.set(!reversed())} />
      <View testID="update" style={{ height: 20 }} onPress={() => note.set("new")} />
      <View testID="jump" style={{ height: 20 }} onPress={() => table.scrollToRow(80)} />
      <View testID="top" style={{ height: 20 }} onPress={() => table.scrollToRow(0)} />
      <View
        testID="dump"
        style={{ height: 20 }}
        onPress={async () => {
          const result = await table.dump(0, 1);
          dumped.set(`${result.headers.join(",")} / ${result.rows[0].join(",")}`);
        }}
      />
    </View>
  );
}
