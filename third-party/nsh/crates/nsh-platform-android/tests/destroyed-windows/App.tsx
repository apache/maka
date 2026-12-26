import { mount, Text, View } from "nsh";
import { MenuButton } from "nsh/base";

mount(() => (
  <View style={{ flex: 1, paddingTop: 100, paddingLeft: 40, backgroundColor: "#ffffff" }}>
    <MenuButton accessibilityLabel="Menu" items={[{ id: "a", label: "Item" }]} onSelect={() => {}}>
      <View style={{ width: 160, height: 60 }}>
        <Text>Menu</Text>
      </View>
    </MenuButton>
  </View>
));
