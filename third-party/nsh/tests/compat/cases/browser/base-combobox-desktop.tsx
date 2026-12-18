// A case of the API's test suite (docs/dev/compatibility.md): `Combobox` of
// `nsh/base` on a desktop, where its list is a popup at the field: on a side
// of it (`placement`, `align`, `offset`, `margin`). Its script checks it.
import { Text, View } from "nsh";
import { Combobox } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 300, paddingLeft: 20, gap: 8 }}>
      <View style={{ width: 100 }}>
        <Combobox
          items={[{ value: "kiwi", title: "Kiwi" }]}
          triggerButton={<View testID="side-combo" style={{ width: 20, height: 30 }} />}
          placement="right"
          align="end"
          offset={7}
          margin={5}
          popupStyle={{ width: 120, height: 600 }}
        />
      </View>
      <View onPress={() => {}} style={{ height: 30 }}><Text>Elsewhere</Text></View>
    </View>
  );
}

export default App;
