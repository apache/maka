// A case of the API's test suite (docs/dev/compatibility.md): the
// `presentation` of `Select`'s, `Combobox`'s and `DatePicker`'s dropdowns
// (`"auto" | "popover" | "sheet"`) on a phone, where `"auto"` is a sheet:
// `"popover"` anchors each at its trigger, `"sheet"` keeps the sheet. Each
// dropdown's popup is as tall as `popupStyle` says, so its frame tells a
// popup at the trigger from a sheet at the bottom.
import { Text, View, signal } from "nsh";
import { Combobox, DatePicker, Select } from "nsh/base";

const ITEMS = [{ value: "apple", title: "DpApple" }];

function App() {
  const mode = signal<"popover" | "sheet">("popover");
  return (
    <View style={{ flex: 1, paddingTop: 20, paddingLeft: 20, gap: 4 }}>
      <Text>{`Presentation: ${mode()}`}</Text>
      <View
        testID="toggle-presentation"
        style={{ height: 24 }}
        onPress={() => mode.set(mode() === "popover" ? "sheet" : "popover")}
      >
        <Text>TogglePresentation</Text>
      </View>
      <Select
        presentation={mode()}
        items={ITEMS}
        accessibilityLabel="DpSelect"
        popupStyle={{ height: 100 }}
        trigger={
          <View testID="dp-select" style={{ width: 120, height: 30 }}>
            <Text>DpSelectTrigger</Text>
          </View>
        }
      />
      <Combobox
        presentation="popover"
        items={[{ value: "rust", title: "DpRust" }]}
        accessibilityLabel="DpCombobox"
        popupStyle={{ height: 100 }}
        triggerButton={
          <View testID="dp-combobox" style={{ height: 30 }}>
            <Text>DpComboboxTrigger</Text>
          </View>
        }
      />
      <DatePicker
        presentation="popover"
        accessibilityLabel="DpDate"
        popupStyle={{ height: 100 }}
        header={<Text>DpDateHeader</Text>}
        trigger={
          <View testID="dp-date" style={{ width: 120, height: 30 }}>
            <Text>DpDateTrigger</Text>
          </View>
        }
      />
    </View>
  );
}

export default App;
