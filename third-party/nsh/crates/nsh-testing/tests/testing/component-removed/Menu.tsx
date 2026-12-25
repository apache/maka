import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Menu, MenuItem } from "nsh/base";

// An item the app takes out of an open menu, whose ref it keeps: the keys
// pass over it.
const kept: unknown[] = [];
const shown = signal(true);
const picked = signal("none");

function App() {
  return (
    <View style={{ flex: 1 }}>
      <Menu trigger={<View testID="menu" role="button" focusable style={{ height: 40 }}><Text>menu</Text></View>}>
        <MenuItem closeOnSelect={false} onSelect={() => shown.set(false)}>
          <Text>remove the next</Text>
        </MenuItem>
        {shown() ? (
          <MenuItem ref={(node) => kept.push(node)} onSelect={() => picked.set("removed")}>
            <Text>removed</Text>
          </MenuItem>
        ) : null}
        <MenuItem onSelect={() => picked.set("last")}>
          <Text>last</Text>
        </MenuItem>
      </Menu>
      <Text>{`Picked: ${picked()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
