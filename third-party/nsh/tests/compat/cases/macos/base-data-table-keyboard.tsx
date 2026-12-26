// Existing host focus props compose a checked-row set with DataTable's cursor.
import { Text, View, effect, keymap, signal } from "nsh";
import { Checkbox, DataTable, Input, type DataTableSelection } from "nsh/base";

export default function BaseDataTableKeyboard() {
  const checked = signal([false, false]);
  const cursor = signal<DataTableSelection | null>(null);
  const within = signal(false);
  const next = signal(false);
  effect(() => {
    const selected = cursor();
    if (within() && selected?.row !== undefined && selected.column === undefined) {
      const row = selected.row;
      // The compat keyboard targets the app root, not the enclosing window.
      keymap.bind("space", () => {
        checked.set(checked().map((value, index) => index === row ? !value : value));
      }, { when: "notEditing", forFocus: true, overFocused: true, scope: "app" });
    }
  });
  return (
    <View style={{ paddingTop: 20 }}>
      <DataTable
        style={{ height: 140 }}
        rowHeader={false}
        columns={[
          { key: "select", width: 80, selectable: false },
          { key: "name", title: "Name", width: 120, sortable: true },
        ]}
        data={[{ name: "Pear" }, { name: "Apple" }]}
        onSelectionChange={({ selection }) => cursor.set(selection)}
        onFocusIn={() => within.set(true)}
        onFocusOut={() => within.set(false)}
        renderCell={(cell) => cell.key === "select" ? (
          <Checkbox
            focusable={false}
            accessibilityLabel={`Check row ${cell.row}`}
            checked={checked()[cell.row]}
            onChange={({ checked: value }) => checked.set(checked().map((old, index) => index === cell.row ? value : old))}
          ><Text>Check</Text></Checkbox>
        ) : <Text>{cell.text}</Text>}
      />
      <Checkbox accessibilityLabel="Next checkbox" checked={next()} onChange={({ checked }) => next.set(checked)}>
        <Text>Next checkbox</Text>
      </Checkbox>
      <Input testID="outside-input" />
      <Text>{`Checks: ${checked().join(",")}`}</Text>
      <Text>{`Within: ${within()}`}</Text>
      <Text>{`Next: ${next()}`}</Text>
    </View>
  );
}
