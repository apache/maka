import { Button, Input, Menu, MenuButton, MenuItem } from "nsh/base";
import { keyboardFrame, mount, signal, Text, View, type InputRef } from "nsh";
import { InputAccessoryView } from "nsh/mobile";

/** A composer at the bottom of the page, lifted by the software keyboard:
 * its input, a focusable button and a menu's trigger beside it. On a phone
 * the menu is a sheet that stands above the keyboard, its panel padded by
 * the safe area as an app's is. */
function App() {
  const presses = signal(0);
  const picked = signal(0);
  const focus = signal("none");
  const typed = signal("");
  const draft = signal("");
  const blurs = signal(0);
  let editor!: InputRef;
  return (
    <View style={{ flex: 1, paddingTop: 64, paddingBottom: "env(keyboard-inset-height)", backgroundColor: "#ffffff" }}>
      <Text>{keyboardFrame().height > 0 ? "keyboard:up" : "keyboard:down"}</Text>
      <Text>{`focus:${focus()}`}</Text>
      <Text>{`presses:${presses()}`}</Text>
      <Text>{`picked:${picked()}`}</Text>
      <Text>{`value:${typed()}`}</Text>
      <Text>{`draft:${draft()}`}</Text>
      <Text>{`blurs:${blurs()}`}</Text>
      <View style={{ flex: 1 }} />
      <Input
        testID="composer"
        multiline
        ref={(input) => {
          editor = input;
        }}
        ios={{ inputAccessoryViewID: "tools" }}
        onFocus={() => focus.set("composer")}
        onBlur={() => {
          blurs.set(blurs() + 1);
          focus.set("none");
        }}
        value={draft()}
        onChange={({ value }) => draft.set(value)}
        style={{ height: 48 }}
      />
      <InputAccessoryView nativeID="tools">
        <View style={{ flexDirection: "row", height: 48 }}>
          <View
            testID="toggle"
            role="button"
            onPress={() => presses.set(presses() + 1)}
            style={{ flex: 1, glassEffect: "regular interactive" }}
          >
            <Text>Toggle</Text>
          </View>
          <Button testID="insert" onPress={() => editor.insertText("@")} style={{ flex: 1 }}>
            <Text>Insert</Text>
          </Button>
          <MenuButton
            testID="model"
            accessibilityLabel="Model"
            items={[{ id: "one", label: "Model One" }]}
            onSelect={() => picked.set(picked() + 1)}
            style={{ flex: 1 }}
          >
            <Text>Model</Text>
          </MenuButton>
          <Button testID="dismiss" onPress={() => editor.blur()} style={{ flex: 1 }}>
            <Text>Dismiss</Text>
          </Button>
        </View>
      </InputAccessoryView>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8, padding: 8 }}>
        <Input
          testID="message"
          placeholder="Message"
          value={typed()}
          onChange={({ value }) => typed.set(value)}
          onFocus={() => focus.set("message")}
          onBlur={() => focus.set("none")}
          style={{ flex: 1, height: 40 }}
        />
        <Button testID="plus" accessibilityLabel="Plus" onPress={() => presses.set(presses() + 1)} style={{ padding: 8 }}>
          <Text>Plus</Text>
        </Button>
        <Menu
          popupStyle={{ backgroundColor: "#ffffff", paddingBottom: "env(safe-area-inset-bottom)" }}
          trigger={
            <Button testID="attach" accessibilityLabel="Attach" style={{ padding: 8 }}>
              <Text>Attach</Text>
            </Button>
          }
        >
          <MenuItem onSelect={() => picked.set(picked() + 1)}>
            <Text>Photo</Text>
          </MenuItem>
        </Menu>
      </View>
    </View>
  );
}

mount(App);
