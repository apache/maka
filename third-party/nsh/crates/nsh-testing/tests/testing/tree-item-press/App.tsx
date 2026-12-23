import { mount, signal, Text, View } from "nsh";
import { Tree, type TreeItem } from "nsh/base";

const ITEMS: TreeItem[] = [
  {
    id: "src",
    label: "src",
    children: [{ id: "src/lib.rs", label: "lib.rs" }],
  },
  { id: "lazy", label: "lazy", expandable: true },
  { id: "README.md", label: "README.md" },
  { id: "locked.md", label: "locked.md", disabled: true },
];

const isFile = (id: string) => id === "src/lib.rs" || id === "README.md";

// A file explorer that opens a file on a single press: `onItemPress` with
// one click opens a file, `onAction` (Return, a double press) opens it too.
function App() {
  const expanded = signal<string[]>(["src"]);
  const selected = signal<string | null>(null);
  const log = signal<string[]>([]);

  const push = (entry: string) => log.set([...log(), entry]);

  return (
    <View style={{ flex: 1, gap: 6, padding: 8 }}>
      <Tree
        testID="files"
        accessibilityLabel="Files"
        items={ITEMS}
        expanded={expanded()}
        selected={selected()}
        style={{ height: 180 }}
        onExpandedChange={({ expanded: next }) => expanded.set(next)}
        onSelectedChange={({ selected: next }) => {
          selected.set(next);
          push(`select=${next}`);
        }}
        onItemPress={({ id, clicks }) => {
          push(`press=${id}:${clicks}`);
          if (clicks === 1 && isFile(id)) push(`open=${id}`);
        }}
        onAction={({ id }) => push(`action=${id}`)}
      />
      <Text>{`selected:${selected() ?? "none"}`}</Text>
      <Text>{`expanded:${expanded().join(",")}`}</Text>
      <Text>{`log:${log().join(" ")}`}</Text>
    </View>
  );
}

mount(App);
