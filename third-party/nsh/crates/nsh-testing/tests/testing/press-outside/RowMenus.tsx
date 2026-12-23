import { mount, signal, Text, View } from "nsh";
import { ContextMenu, MenuItem } from "nsh/base";
import { Window } from "nsh/desktop";

/** Two rows whose context menus a press outside leaves open, as a file
 * list's, and the open changes the app heard from each. */
function RowMenus() {
  const changes = signal("");
  const row = (name: string, top: number) => (
    <ContextMenu
      closeOnPressOutside={false}
      onOpenChange={(e) => changes.set(`${changes()}${name}${e.open ? "+" : "-"}`)}
      trigger={
        <View testID={`row-${name}`} style={{ marginTop: top, width: 100, height: 28 }}>
          <Text>{`Row ${name}`}</Text>
        </View>
      }
    >
      <MenuItem>
        <Text>{`${name} menu`}</Text>
      </MenuItem>
    </ContextMenu>
  );
  return (
    <View style={{ flex: 1, padding: 10 }}>
      {row("A", 0)}
      {row("B", 200)}
      <Text>{`Changes: ${changes()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{RowMenus}</Window>);
