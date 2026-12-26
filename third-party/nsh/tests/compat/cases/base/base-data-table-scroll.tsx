// The scrolling body's logical points exclude the fixed column and header.
import { Text, View, signal } from "nsh";
import { DataTable, type DataTableRef } from "nsh/base";

export default function BaseDataTableScroll() {
  let table!: DataTableRef;
  const body = signal("");
  const read = signal("");
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 380, height: 200 }}>
        <DataTable
          ref={r => (table = r)}
          columns={[
            { key: "name", title: "Name", width: 80, fixed: "left" },
            { key: "value", title: "Value", width: 4_000_000, maxWidth: 4_000_000 },
          ]}
          rowCount={100_000}
          data={[]}
          rowHeight={40}
          headerHeight={40}
          onScroll={({ offset, contentSize, size }) => body.set(
            `Body ${offset.x},${offset.y} ${contentSize.width}x${contentSize.height} in ${size.width}x${size.height}`
          )}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => body()}</Text>
      <Text>{() => read()}</Text>
      <View testID="partial" style={{ height: 20 }} onPress={() => table.scrollToOffset({ x: 17, y: 9 })} />
      <View testID="resize" style={{ height: 20 }} onPress={() => table.setColumnWidth("value", 3_500_000)} />
      <View testID="edge" style={{ height: 20 }} onPress={() => table.scrollToOffset({ x: -1, y: 5_000_000 }, false)} />
      <View testID="read" style={{ height: 20 }} onPress={async () => {
        const { x, y } = await table.scrollOffset();
        read.set(`Read ${x},${y}`);
      }} />
    </View>
  );
}
