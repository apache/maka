import { fontScale, mount, safeArea, signal, Text, View } from "nsh";
import { Icon, TabBar } from "nsh/mobile";

function App() {
  const selected = signal(0);
  return (
    <View class="bg-background" style={{ flex: 1, paddingTop: 64 }}>
      <Text class="text-foreground" style={{ alignSelf: "center" }}>Tab bar</Text>
      <Text class="text-foreground" style={{ alignSelf: "center" }}>
        {fontScale() === 1 ? "Default text" : fontScale() >= 1.5 ? "Larger text" : "Other text"}
      </Text>
      {/* As tall as the navigation bar the tab bar reaches under. */}
      <View testID="inset" style={{ position: "absolute", left: 0, top: 0, width: 1, height: safeArea().bottom }} />
      <View testID="tab-bar" style={{ position: "absolute", left: 0, right: 0, bottom: 0 }}>
        <TabBar
          items={[
            { title: "Home", icon: <Icon symbol="android:ic_menu_view" /> },
            { title: "Search", icon: <Icon symbol="android:ic_menu_search" /> },
            { title: "Settings", icon: <Icon symbol="android:ic_menu_preferences" /> },
          ]}
          selectedIndex={selected()}
          onChange={({ index }) => selected.set(index)}
        />
      </View>
    </View>
  );
}

mount(App);
