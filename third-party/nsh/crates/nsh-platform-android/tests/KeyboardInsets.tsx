// What the app is told about the bottom of its window, and a native tab bar, which reaches that bottom.
import { keyboardFrame, mount, safeAreaInsets, Text, View } from "nsh";
import { Input } from "nsh/base";
import { TabBar } from "nsh/mobile";

function App() {
  const insets = safeAreaInsets();
  return (
    <View style={{ flex: 1, paddingTop: 60 }}>
      <Text>{`safe-area ${Math.round(insets().bottom)}`}</Text>
      <Text>{`keyboard ${Math.round(keyboardFrame().height)}`}</Text>
      <Input testID="field" placeholder="field" style={{ height: 44, borderWidth: 1 }} />
      <View style={{ flex: 1 }} />
      <View testID="tab-bar">
        <TabBar items={[{ title: "Home" }, { title: "Search" }]} selectedIndex={0} onChange={() => {}} />
      </View>
    </View>
  );
}

mount(() => <App />);
