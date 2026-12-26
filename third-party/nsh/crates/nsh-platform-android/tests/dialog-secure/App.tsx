import { host, mount, signal, Text, View } from "nsh";
import { Dialog, MenuButton } from "nsh/base";

const open = signal(false);
host.on("open", (on) => open.set(on === true));

mount(() => (
  <View style={{ flex: 1, paddingTop: 200, paddingLeft: 40, backgroundColor: "#ffffff" }}>
    <MenuButton accessibilityLabel="Menu" items={[{ id: "a", label: "Item" }]} onSelect={() => {}}>
      <View style={{ width: 160, height: 60 }}>
        <Text>Menu</Text>
      </View>
    </MenuButton>
    <Dialog open={open()} onOpenChange={(on: boolean) => open.set(on)}>
      <View style={{ width: 240, height: 240, backgroundColor: "#ff0000" }} />
    </Dialog>
  </View>
));
