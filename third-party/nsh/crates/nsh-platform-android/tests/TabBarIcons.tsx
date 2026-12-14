import { colorScheme, mount, platform, signal, Text, View } from "nsh";
import { Icon, TabBar, type TabBarItem } from "nsh/mobile";

const library = (
  <Icon
    svg={`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
      <path d="M4 4h4v16H4zM10 4h4v16h-4zM16 4h4v16h-4z" fill="#c31b3e"/>
    </svg>`}
  />
);
// The selected tabs' icons: outlined while not selected, filled once selected,
// swapped by the bar with no new `items`.
const libraryFilled = (
  <Icon
    svg={`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
      <path d="M2 2h20v20H2z" fill="#c31b3e"/>
    </svg>`}
  />
);
const chartsFilled = (
  <Icon
    symbol={platform.os === "ios" ? "chart.bar.fill" : "android:ic_menu_info_details"}
    svg={`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 16">
      <path d="M0 0h24v16H0z" fill="#187a60"/>
    </svg>`}
  />
);
const charts = (
  <Icon
    symbol={platform.os === "ios" ? "chart.bar" : "android:ic_menu_help"}
    svg={`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 16">
      <path d="M2 10h4v6H2zM10 5h4v11h-4zM18 0h4v16h-4z" fill="#187a60"/>
    </svg>`}
  />
);

function App() {
  const selected = signal(0);
  const badge = signal(0);
  const items = (): TabBarItem[] => [
    { title: "Library", icon: library, selectedIcon: libraryFilled, badge: badge() ? String(badge()) : undefined },
    { title: "Charts", icon: charts, selectedIcon: chartsFilled },
    {
      title: "Search",
      icon: <Icon svg="<svg" symbol={platform.os === "ios" ? "magnifyingglass" : "android:ic_menu_search"} />,
      selectedIcon: platform.os === "ios" ? "magnifyingglass.circle.fill" : "android:ic_menu_zoom",
    },
  ];
  return (
    <View class="bg-background" style={{ flex: 1, paddingTop: 64 }}>
      <Text class="text-foreground" style={{ alignSelf: "center" }}>
        {`Appearance: ${colorScheme()}, selected: ${selected()}, badge: ${badge()}`}
      </Text>
      {/* Changes only the first tab's badge: the SVG icons, selected ones included, stay drawn. */}
      <Text testID="badge" class="text-foreground" style={{ alignSelf: "center", padding: 12 }} onPress={() => badge.set(badge() + 1)}>
        Badge
      </Text>
      {/* The test presses a point in this container to reach a native tab. */}
      <View
        testID="tab-tap-target"
        onPress={() => {}}
        style={{ position: "absolute", left: 0, right: 0, bottom: 0 }}
      >
        <TabBar
          items={items()}
          selectedIndex={selected()}
          onChange={({ index }) => selected.set(index)}
        />
      </View>
    </View>
  );
}

mount(App);
