// A case of the API's test suite (docs/dev/compatibility.md): the rows and
// the keys of `DataTable` of `nsh/base`. One table with rows and titles of
// the app's heights (`rowHeight`, `headerHeight`), cells in the app's font
// (`fontFamily`), rows that do not
// select (`rowSelectable`), its columns in view reported
// (`onVisibleColumnsChange`) and a column's width a drag of its edge sets
// (`onColumnResize`); one with row numbers (`rowHeader`) whose arrow keys
// stop at the ends (`loopSelection`).
import { Text, View, signal } from "nsh";
import { DataTable } from "nsh/base";

const columns = [{ key: "name", title: "Name", width: 120 }];
const data = [{ name: "apple" }, { name: "fig" }, { name: "red\u2028\u2029pear" }];

export default function BaseDataTableRows() {
  const selected = signal("none");
  const cols = signal("none");
  const width = signal("none");
  const keyed = signal("none");
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 390, height: 200 }}>
        <DataTable
          columns={columns}
          data={data}
          rowHeight={40}
          headerHeight={50}
          fontFamily="Menlo"
          rowSelectable={false}
          onSelectionChange={({ selection: s }) => selected.set(s ? `row ${s.row}` : "cleared")}
          onVisibleColumnsChange={({ range: r }) => cols.set(`${r.start}-${r.end}`)}
          onColumnResize={({ key, width: w }) => width.set(`${key} ${Math.round(w)}`)}
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 160 }}>
        <DataTable
          columns={[{ key: "name", title: "Kind", width: 120 }]}
          data={[{ name: "kiwi" }, { name: "lime" }, { name: "plum" }]}
          rowHeader
          loopSelection={false}
          onSelectionChange={({ selection: s }) => keyed.set(s ? `row ${s.row}` : "cleared")}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Selected: ${selected()}`}</Text>
      <Text>{() => `Columns: ${cols()}`}</Text>
      <Text>{() => `Width: ${width()}`}</Text>
      <Text>{() => `Keyed: ${keyed()}`}</Text>
    </View>
  );
}
