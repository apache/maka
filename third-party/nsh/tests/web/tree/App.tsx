// One plain TSX tree, with repeated nested collapse and expand, for the web runtime regression.
import { mount, signal, Text, View } from "nsh";
import { Button, Tree, type TreeItem } from "nsh/base";

const items: TreeItem[] = [
  {
    id: "root",
    label: "root",
    children: [
      {
        id: "group",
        label: "group",
        children: [{ id: "entry", label: "entry" }],
      },
      { id: "sibling", label: "sibling" },
    ],
  },
];

mount(() => {
  const alive = signal(0);
  return (
    <View class="gap-3 p-4">
      <Tree
        testID="tree"
        accessibilityLabel="Items"
        class="h-80 w-80"
        itemClass="h-[32px]"
        items={items}
        defaultExpanded={["root", "group"]}
        selected={null}
      />
      <Button testID="alive" onPress={() => alive.update((count) => count + 1)}>
        <Text>Alive</Text>
      </Button>
      <Text testID="alive-count">Alive count: {alive()}</Text>
    </View>
  );
});
