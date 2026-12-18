// A case of the API's test suite (docs/dev/compatibility.md): `nsh/mobile`
// on the headless runtime, which is iOS: `isAvailable` is true, and
// `TabBar`, the system's tab bar on iOS and Android: its tabs (`items`, each `{ title, icon, selectedIcon, badge }`,
// `icon` and `selectedIcon` a symbol's name or an `<Icon symbol=… />` / `<Icon symbol="chart.bar" svg=… />`,
// `selectedIcon` shown while the tab is selected), the selected one
// (`selectedIndex`), which the app sets, and `onChange`, which the
// platform reports with the index of the tab the user chose. The bar takes
// the frame the app's style gives it, as a native view does; its script
// checks the frame and the app's side of the selection, and the
// `accentColor` style, which a native component gets as its `accentColor`
// prop. `labelVisibility="hidden"` shows the icons alone, in the same frame.
import { Text, View, signal } from "nsh";
import { Icon, TabBar, isAvailable, type TabBarItem } from "nsh/mobile";

const records = { title: "Records", icon: "list.bullet", selectedIcon: "list.bullet.circle.fill" };
const chart = {
  icon: <Icon symbol="chart.bar" svg="<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><path d='M4 12h4v8H4zM10 8h4v12h-4zM16 4h4v16h-4z'/></svg>" />,
  selectedIcon: <Icon symbol="chart.bar.fill" svg="<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><path d='M2 2h20v20H2z'/></svg>" />,
};
const brain = { title: "Brain", icon: <Icon symbol="brain" /> };

function App() {
  const selected = signal(0);
  const labels = signal<"visible" | "hidden">("visible");
  const items = signal<TabBarItem[]>([
    records,
    { title: "Stats", ...chart, badge: "3" },
    brain,
  ]);
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Text>{`Mobile: ${isAvailable}`}</Text>
      <Text>{`Tab: ${selected()}`}</Text>
      <Text testID="tab-next" onPress={() => selected.set(1)}>Next tab</Text>
      <Text testID="tab-labels" onPress={() => labels.set("hidden")}>Hide labels</Text>
      <Text testID="tab-rename" onPress={() => items.set([records, { title: "Statistics", ...chart, badge: "" }, brain])}>
        Rename
      </Text>
      <TabBar
        testID="tab-bar"
        items={items()}
        selectedIndex={selected()}
        labelVisibility={labels()}
        onChange={({ index }) => selected.set(index)}
        style={{ position: "absolute", left: 0, right: 0, bottom: 0, height: 60, accentColor: "#34c759" }}
      />
    </View>
  );
}

export default App;
