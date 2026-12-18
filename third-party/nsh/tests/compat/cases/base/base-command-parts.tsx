// A case of the API's test suite (docs/dev/compatibility.md): the parts of
// `Command` of `nsh/base` in the app's look, each with its class and inline
// style: the search bar, its field and the app's slot after the field
// (`searchSuffix`), the list, the rows and the sections' headers; and a
// command without a search field (`searchable={false}`). Its script checks each.
import { Text, View } from "nsh";
import { Command, type CommandItem } from "nsh/base";

const ITEMS: CommandItem[] = [
  { id: "a", label: "Alpha", group: "First" },
  { id: "b", label: "Beta", group: "Second" },
];

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Command
        items={ITEMS}
        placeholder="FindPart"
        searchAccessibilityLabel="SearchParts"
        accessibilityLabel="Parts"
        style={{ height: 200 }}
        searchBarClass="flex-row h-[50px]"
        searchBarStyle={{ backgroundColor: "#110000" }}
        searchClass="w-[200px]"
        searchStyle={{ backgroundColor: "#220000" }}
        searchSuffix={<Text>PartSuffix</Text>}
        listStyle={{ backgroundColor: "#330000" }}
        itemStyle={{ backgroundColor: "#440000" }}
        groupClass="h-[22px]"
        groupStyle={{ backgroundColor: "#550000" }}
        separatorClass="my-[2px]"
        separatorStyle={{ height: 3 }}
      />
      <Command
        items={[{ id: "e", label: "Epsilon" }]}
        searchable={false}
        searchAccessibilityLabel="HiddenSearch"
        searchSuffix={<Text>HiddenSuffix</Text>}
        style={{ height: 60 }}
      />
    </View>
  );
}

export default App;
