// A case of the API's test suite (docs/dev/compatibility.md): a `Menu` of
// `nsh/base` on a desktop that a press outside leaves open
// (`closeOnPressOutside`): it hears the press (`onCancel`), and a secondary
// click on a row outside it opens the row's menu, which closes this one.
// Its script checks each.
import { Text, View, signal } from "nsh";
import { Menu, MenuItem } from "nsh/base";

function App() {
  const open = signal(false);
  // Two lines: the menu's `onCancel` may come after the row's
  // `onContextMenu` for the same click.
  const cancel = signal("Cancel: none");
  const row = signal("Row: none");
  return (
    <View style={{ flex: 1, paddingTop: 300, paddingLeft: 20, gap: 8 }}>
      <Text>{cancel()}</Text>
      <Text>{row()}</Text>
      <Menu
        open={open()}
        onOpenChange={(e) => open.set(e.open)}
        onCancel={() => cancel.set("Cancel: heard")}
        closeOnPressOutside={false}
        trigger={<View style={{ height: 30, width: 100 }}><Text>KeptMenu</Text></View>}
      >
        <MenuItem><Text>KeptItem</Text></MenuItem>
      </Menu>
      <View
        testID="row"
        onContextMenu={() => {
          open.set(false);
          row.set("Row: menu");
        }}
        style={{ height: 30 }}
      >
        <Text>MenuRow</Text>
      </View>
    </View>
  );
}

export default App;
