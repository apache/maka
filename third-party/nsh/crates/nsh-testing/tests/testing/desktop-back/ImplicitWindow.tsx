import { mount, signal, Text, View } from "nsh";
import { Menu, MenuItem, Popover } from "nsh/base";

// Desktop app mounted without an explicit <Window> (uses the implicit main window).
function App() {
  const popoverOpen = signal(false);
  const menuOpen = signal(false);
  return (
    <View style={{ flex: 1, padding: 10 }}>
      <Popover
        open={popoverOpen()}
        onOpenChange={(e) => popoverOpen.set(e.open)}
        trigger={
          <View testID="open-popover" style={{ width: 120, height: 30 }}>
            <Text>Open popover</Text>
          </View>
        }
      >
        <Text>Popover body</Text>
      </Popover>
      <Menu
        open={menuOpen()}
        onOpenChange={(e) => menuOpen.set(e.open)}
        trigger={
          <View testID="open-menu" style={{ width: 120, height: 30 }}>
            <Text>Open menu</Text>
          </View>
        }
      >
        <MenuItem>
          <Text>Menu action</Text>
        </MenuItem>
      </Menu>
    </View>
  );
}

mount(App);
