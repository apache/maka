// A case of the API's test suite (docs/dev/compatibility.md): the look and
// the behaviour props of `DataTable` of `nsh/base`. One table with group
// labels over its titles, titles drawn by the app (`renderHeaderCell`),
// cells in the app's font size, striped rows, each part styled by
// `classes` and `styles`, a row of its own class (`rowClasses`), a
// selection the app sets (`selection`) where columns do not select
// (`columnSelectable`); one table with no rows (`empty`), one loading
// (`loading`, `loadingView`) and one asking for more rows (`hasMore`,
// `loadMoreThreshold`).
import { Text, View, signal } from "nsh";
import { DataTable, type DataTableRef } from "nsh/base";

const columns = [
  { key: "name", title: "Name", width: 120 },
  { key: "qty", title: "Qty", width: 80 },
];
const data = [
  { name: "apple", qty: 1 },
  { name: "fig", qty: 2 },
  { name: "pear", qty: 3 },
];

export default function BaseDataTableProps() {
  const selected = signal("none");
  const read = signal("none");
  const more = signal(0);
  const reversed = signal(false);
  const dump = signal("none");
  const moves = signal(0);
  let table!: DataTableRef;
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 390, height: 200 }}>
        <DataTable
          ref={r => (table = r)}
          columns={reversed() ? [columns[1], columns[0]] : columns}
          onColumnMove={() => moves.set(moves() + 1)}
          data={data}
          groups={[[{ label: "Fruit", span: 2 }]]}
          renderHeaderCell={h => <Text>{`H:${h.key}:${h.title}`}</Text>}
          fontSize={18}
          stripe
          columnSelectable={false}
          selection={{ row: 1 }}
          rowClasses={["bg-[#220000]"]}
          classes={{ root: "bg-[#330000]", rowOdd: "bg-[#110000]" }}
          styles={{ root: { opacity: 0.9 } }}
          onSelectionChange={({ selection: s }) => selected.set(s ? `row ${s.row}` : "cleared")}
          bounces={false}
          accessibilityLabel="Props table"
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 100 }}>
        <DataTable columns={columns} data={[]} empty={<Text>No fruit</Text>} style={{ flex: 1 }} />
      </View>
      <View style={{ width: 390, height: 100 }}>
        <DataTable
          columns={columns}
          data={data}
          loading
          hasMore
          loadingView={<Text>Fetching fruit</Text>}
          onLoadMore={() => more.set(-1)}
          style={{ flex: 1 }}
        />
      </View>
      <View style={{ width: 390, height: 100 }}>
        <DataTable
          columns={columns}
          data={data}
          hasMore
          loadMoreThreshold={5}
          onLoadMore={() => more.set(more() + 1)}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Selected: ${selected()}`}</Text>
      <Text>{() => `Read: ${read()}`}</Text>
      <Text>{() => `More: ${more()}`}</Text>
      <Text>{() => `Order: ${dump()} moves: ${moves()}`}</Text>
      <View testID="reverse" style={{ height: 20 }} onPress={() => reversed.set(!reversed())} />
      <View
        testID="dump"
        style={{ height: 20 }}
        onPress={async () => {
          const { headers, rows } = await table.dump(0, 1);
          dump.set(`${headers.join(",")} / ${rows[0].join(",")}`);
        }}
      />
      <View
        testID="read"
        style={{ height: 20 }}
        onPress={async () => {
          const s = await table.selection();
          read.set(s ? `row ${s.row}` : "none");
        }}
      />
    </View>
  );
}
