// A case of the API's test suite (docs/dev/compatibility.md): the `header`
// of `Select`'s and `Combobox`'s lists, the app's element above the search
// field and the rows. As a sheet each part has a height of its own, so the
// frames tell their order.
import { Text, View } from "nsh";
import { Combobox, Select } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20, paddingLeft: 20, gap: 4 }}>
      <Select
        presentation="sheet"
        items={[{ value: "apple", title: "DhApple" }]}
        accessibilityLabel="DhSelect"
        searchable
        searchTestID="dh-search"
        searchStyle={{ height: 26 }}
        popupStyle={{ height: 100 }}
        itemStyle={{ height: 30 }}
        header={<View testID="dh-select-header" style={{ height: 24 }}><Text>DhPickFood</Text></View>}
        trigger={<View testID="dh-select" style={{ height: 30 }}><Text>DhSelectTrigger</Text></View>}
      />
      <Combobox
        presentation="sheet"
        items={[{ value: "rust", title: "DhRust" }]}
        accessibilityLabel="DhCombobox"
        popupStyle={{ height: 100 }}
        itemStyle={{ height: 30 }}
        header={<View testID="dh-combobox-header" style={{ height: 24 }}><Text>DhPickTag</Text></View>}
        footer={<View testID="dh-combobox-footer" style={{ height: 20 }}><Text>DhManage</Text></View>}
        triggerButton={<View testID="dh-combobox" style={{ height: 30 }}><Text>DhComboboxTrigger</Text></View>}
      />
    </View>
  );
}

export default App;
