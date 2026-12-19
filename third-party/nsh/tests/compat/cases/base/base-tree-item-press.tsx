// `Tree`'s `onItemPress`: each tap of an enabled row reports its id and
// clicks, a tap on the selected row too, a folder's after its expansion.
import { Text, View, signal } from "nsh";
import { Tree, type TreeItem } from "nsh/base";

const files: TreeItem[] = [
  {
    id: "src",
    label: "src",
    children: [{ id: "src/lib.rs", label: "lib.rs" }],
  },
  { id: "lazy", label: "lazy", expandable: true },
  { id: "README.md", label: "README.md" },
];

export default function App() {
  const expanded = signal<string[]>(["src"]);
  const selected = signal<string | null>(null);
  const presses = signal<string[]>([]);

  return (
    <View style={{ flex: 1, paddingTop: 60, gap: 4 }}>
      <Tree
        testID="tree-item-press"
        accessibilityLabel="Files"
        items={files}
        expanded={expanded()}
        selected={selected()}
        style={{ height: 160 }}
        itemClass="h-[20px]"
        onExpandedChange={({ expanded: next }) => expanded.set(next)}
        onSelectedChange={({ selected: next }) => selected.set(next)}
        onItemPress={({ id, clicks }) => presses.set([...presses(), `${id}:${clicks}`])}
      />
      <Text>{`Selected: ${selected() ?? "none"}`}</Text>
      <Text>{`Expanded: ${expanded().join(",")}`}</Text>
      <Text>{`Presses: ${presses().join(",") || "none"}`}</Text>
    </View>
  );
}
