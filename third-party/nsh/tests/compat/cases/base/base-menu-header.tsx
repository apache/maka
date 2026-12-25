// A case of the API's test suite (docs/dev/compatibility.md): the `header`
// of `Menu` and `ContextMenu`, the app's element above the items. As a
// sheet each part has a height of its own, so the frames tell their order.
import { Text, View } from "nsh";
import { ContextMenu, Menu, MenuItem } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20, paddingLeft: 20, gap: 4 }}>
      <Menu
        presentation="sheet"
        grabber
        grabberStyle={{ height: 16 }}
        popupStyle={{ height: 100 }}
        header={<View testID="mh-header" style={{ height: 24 }}><Text>MhSortBy</Text></View>}
        trigger={<View testID="mh-menu" style={{ height: 30 }}><Text>MhMenuTrigger</Text></View>}
      >
        <MenuItem testID="mh-item" style={{ height: 30 }}>
          <Text>MhName</Text>
        </MenuItem>
      </Menu>
      <ContextMenu
        open={false}
        presentation="sheet"
        header={<View testID="mh-ctx-header" style={{ height: 24 }}><Text>MhActions</Text></View>}
        trigger={<View style={{ height: 24 }}><Text>MhCtxTrigger</Text></View>}
      >
        <MenuItem>
          <Text>MhCtxItem</Text>
        </MenuItem>
      </ContextMenu>
    </View>
  );
}

export default App;
