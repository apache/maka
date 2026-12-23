// A submenu whose trigger is a `MenuItem` styled as the other items
// (submenu-item-trigger.test.tsx), with checkable items, one of them
// disabled, and a text saying which items were chosen.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Menu, MenuItem, Submenu } from "nsh/base";
import { menuItemLabel, menuItemLook, menuPopup } from "../../ui";

function Row(props: { label: string; checked?: boolean; disabled?: boolean; onSelect?: () => void }) {
  return (
    <MenuItem checked={props.checked} disabled={props.disabled} onSelect={props.onSelect} {...menuItemLook()}>
      <Text style={menuItemLabel()}>{props.label}</Text>
    </MenuItem>
  );
}

function App() {
  const chose = signal<string[]>([]);
  const status = signal("none");
  const choose = (name: string) => chose.set([...chose(), name]);
  const choice = (name: string) => (
    <Row
      label={name}
      checked={status() === name}
      onSelect={() => {
        status.set(name);
        choose(name);
      }}
    />
  );
  return (
    <View style={{ flex: 1, padding: 16, gap: 8, alignItems: "flex-start" }}>
      <Text>{`chose: ${chose().join(", ") || "none"}`}</Text>
      <Menu
        {...menuPopup()}
        trigger={
          <View role="button" style={{ padding: 8 }}>
            <Text>Status</Text>
          </View>
        }
      >
        <Row label="Available" onSelect={() => choose("Available")} />
        <Submenu trigger={<Row label="Break" onSelect={() => choose("Break")} />}>
          {choice("Away")}
          {choice("Meeting")}
          <Row label="Off" disabled />
          {choice("Lunch")}
        </Submenu>
      </Menu>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
