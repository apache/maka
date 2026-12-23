// A case of the API's test suite (docs/dev/compatibility.md): `Combobox`
// of `nsh/base` on a phone, where its list is a sheet: an array value the
// app owns, toggled with `multiple` while the list stays open
// (`onChange({ value })`), confirmed as it closes (`onConfirm`), the app's
// query typed in its input (`query`, `onQueryChange`, `placeholder`), the
// trigger button, the footer and its part, and a single combobox whose
// input typing opens and whose choice replaces the value and closes, its
// input found by its test id (`inputTestID`), and focused by the app
// through its ref (`focus()`). Its script checks each.
import { Text, View, signal } from "nsh";
import { Combobox, type ComboboxRef, type SelectItem } from "nsh/base";

const TAGS: SelectItem[] = [
  { value: "red", title: "Red", keywords: ["crimson"] },
  { value: "green", title: "Green", keywords: ["jade"] },
  { value: "blue", title: "Blue", keywords: ["navy"] },
];

function App() {
  const tags = signal<string[]>(["red"]);
  const query = signal("");
  const one = signal<string[]>([]);
  const confirmed = signal("Confirmed: none");
  let oneRef!: ComboboxRef;
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Text>{`Tags: ${tags().join(",")}`}</Text>
      <Text>{`Query: ${query()}`}</Text>
      <Text>{`One: ${one().join(",")}`}</Text>
      <Text>{confirmed()}</Text>
      <Combobox
        items={TAGS}
        multiple
        value={tags()}
        onChange={({ value }) => tags.set(value)}
        onConfirm={({ value }) => confirmed.set(`Confirmed: ${value.join(",")}`)}
        placeholder="FindTag"
        query={query()}
        onQueryChange={({ query: next }) => query.set(next)}
        accessibilityLabel="Tags"
        footerClass="h-[20px]"
        footerStyle={{ backgroundColor: "#ff0000" }}
        footer={<Text>TagFooter</Text>}
        triggerButton={<View testID="tags" style={{ height: 30 }}><Text>TagsTrigger</Text></View>}
      />
      <Combobox
        items={TAGS}
        defaultValue={["blue"]}
        onChange={({ value }) => one.set(value)}
        accessibilityLabel="One"
        inputTestID="one-input"
        placeholder="FindOne"
        triggerButton={<View testID="one" style={{ height: 30 }}><Text>OneTrigger</Text></View>}
        ref={(r) => (oneRef = r)}
      />
      <View testID="focus-one" style={{ height: 20 }} onPress={() => oneRef.focus()} />
    </View>
  );
}

export default App;
