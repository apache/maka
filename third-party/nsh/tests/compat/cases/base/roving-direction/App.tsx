import { mount, signal, Text, View } from "nsh";
import { Tab, Tabs } from "nsh/base";

const NAMES = ["A", "B", "C"];

mount(() => {
  const rtl = signal(false);
  const selected = signal(1);
  return (
    <View style={{ flex: 1, padding: 20, gap: 8 }}>
      <View onPress={() => rtl.set(!rtl())} focusable={false} style={{ height: 24 }}>
        <Text>Flip</Text>
      </View>
      <Text>{`Selected ${NAMES[selected()]}`}</Text>
      <View style={{ direction: rtl() ? "rtl" : "ltr", width: 240 }}>
        <Tabs orientation="horizontal" style={{ flexDirection: "row", gap: 8 }}>
          {NAMES.map((name, index) => (
            <Tab
              testID={`tab-${name}`}
              accessibilityLabel={name}
              selected={selected() === index}
              onPress={() => selected.set(index)}
            >
              <Text>{name}</Text>
            </Tab>
          ))}
        </Tabs>
      </View>
    </View>
  );
});
