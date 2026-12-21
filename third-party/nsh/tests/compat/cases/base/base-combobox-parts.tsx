// A case of the API's test suite (docs/dev/compatibility.md): `Combobox` of
// `nsh/base` opened and closed by the app (`open`, `defaultOpen`,
// `onOpenChange`, `onOpen`, `onClose`, `onCancel`), every part of its list
// in the app's look (popup, backdrop, list, rows, sections' headers, the
// input), its own query from `defaultQuery`, what the list shows when
// nothing matches (`empty`), a search the app answers (`filterable={false}`,
// `loading`), the app's elements beside the input (`prefix`, `suffix`), the
// app's rows and headers (`renderItem`, `renderGroup`) and the clear button
// (`cleanable`). Its script checks each.
import { Text, View, signal } from "nsh";
import { Combobox } from "nsh/base";

const FOOD = [
  { value: "apple", title: "Apple", group: "Fruits" },
  { value: "carrot", title: "Carrot", group: "Vegetables" },
];

const SERVER = [
  { value: "s1", title: "Server A" },
  { value: "s2", title: "Server B" },
];

function App() {
  const open = signal(false);
  const opened = signal("Open: none");
  const life = signal("Life: none");
  const heard = signal("Heard: none");
  const cleared = signal("Own: none");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Text>{opened()}</Text>
      <Text>{life()}</Text>
      <Text>{heard()}</Text>
      <Text>{cleared()}</Text>
      <Combobox
        items={[{ value: "start", title: "OpenAtStart" }]}
        defaultOpen
        accessibilityLabel="Start"
        triggerButton={<View style={{ height: 30 }}><Text>StartTrigger</Text></View>}
      />
      <Combobox
        items={FOOD}
        open={open()}
        onOpenChange={({ open: next, reason }) => {
          open.set(next);
          opened.set(`Open: ${next} ${reason}`);
        }}
        onOpen={() => life.set("Life: open")}
        onClose={() => life.set("Life: closed")}
        onCancel={() => heard.set("Heard: cancel")}
        accessibilityLabel="Food"
        popupClass="bg-[#00ff00]"
        popupStyle={{ borderRadius: 12 }}
        backdropClass="bg-[#000000]"
        backdropStyle={{ opacity: 0.5 }}
        listClass="bg-[#0000ff]"
        listStyle={{ opacity: 0.75 }}
        itemClass="h-[30px]"
        itemStyle={{ backgroundColor: "#ff00ff" }}
        inputClass="bg-[#110000]"
        inputStyle={{ opacity: 0.6 }}
        prefix={<Text>FoodPrefix</Text>}
        suffix={<Text>FoodSuffix</Text>}
        renderItem={(item) => <Text>{`<${item.title}>`}</Text>}
        renderGroup={(group) => <Text>{`[${group.title}]`}</Text>}
        triggerButton={<View testID="food" style={{ height: 30 }}><Text>FoodTrigger</Text></View>}
      />
      <View onPress={() => open.set(true)} style={{ height: 30 }}><Text>ShowFood</Text></View>
      <Combobox
        items={FOOD}
        groupClass="bg-[#ffff00]"
        groupStyle={{ opacity: 0.5 }}
        accessibilityLabel="Groups"
        triggerButton={<View testID="groups" style={{ height: 30 }}><Text>GroupsTrigger</Text></View>}
      />
      <Combobox
        items={FOOD}
        defaultQuery="zz"
        empty={<Text>NoFood</Text>}
        accessibilityLabel="Search"
        inputTestID="search-input"
        triggerButton={<View testID="search" style={{ height: 30 }}><Text>SearchTrigger</Text></View>}
      />
      <Combobox
        items={FOOD}
        defaultValue={["carrot"]}
        accessibilityLabel="Own"
        onChange={({ value }) => cleared.set(`Own: ${value.length}`)}
        cleanable
        clearButtonAccessibilityLabel="ClearOwn"
        clearButtonClass="w-[20px]"
        clearButtonStyle={{ height: 20 }}
        clearButton={<Text>X</Text>}
      />
      <Combobox
        items={SERVER}
        defaultQuery="zz"
        filterable={false}
        loading
        empty={<Text>NoServerFood</Text>}
        accessibilityLabel="Server"
        triggerButton={<View testID="server" style={{ height: 30 }}><Text>ServerTrigger</Text></View>}
      />
    </View>
  );
}

export default App;
