// A case of the API's test suite (docs/dev/compatibility.md): `Menu`'s and
// `ContextMenu`'s `presentation` override (`"auto" | "popover" | "sheet"`)
// and sheet grabber (`grabber`, `grabberClass`, `grabberStyle`,
// `grabberContent`, `grabberAccessibilityLabel`).
import { Text, View, signal } from "nsh";
import { ContextMenu, Menu, MenuItem } from "nsh/base";

function App() {
  const mode = signal<"sheet" | "popover">("sheet");
  const positioned = signal("none");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Text>{`Mode: ${mode()}`}</Text>
      <Text>{`Positioned: ${positioned()}`}</Text>
      <View
        testID="toggle-mode"
        style={{ height: 24 }}
        onPress={() => mode.set(mode() === "sheet" ? "popover" : "sheet")}
      >
        <Text>ToggleMode</Text>
      </View>
      <Menu
        presentation={mode()}
        grabber
        grabberClass="bg-[#123456]"
        grabberStyle={{ opacity: 0.75, height: 20 }}
        grabberContent={
          <View testID="menu-grabber-pill" style={{ width: 36, height: 5 }}>
            <Text>MenuGrabberMark</Text>
          </View>
        }
        grabberAccessibilityLabel="Menu grabber"
        onPosition={(e) => positioned.set(e.placement)}
        trigger={
          <View testID="menu-pres-trigger" style={{ height: 30 }}>
            <Text>PresTrigger</Text>
          </View>
        }
      >
        <MenuItem testID="pres-item">
          <Text>PresItem</Text>
        </MenuItem>
      </Menu>
      <ContextMenu
        open={false}
        presentation="sheet"
        grabber
        grabberClass="bg-[#654321]"
        grabberStyle={{ height: 16 }}
        grabberContent={<View testID="ctx-grabber-pill" />}
        grabberAccessibilityLabel="Context grabber"
        trigger={
          <View style={{ height: 24 }}>
            <Text>CtxTrigger</Text>
          </View>
        }
      >
        <MenuItem>
          <Text>CtxItem</Text>
        </MenuItem>
      </ContextMenu>
    </View>
  );
}

export default App;
