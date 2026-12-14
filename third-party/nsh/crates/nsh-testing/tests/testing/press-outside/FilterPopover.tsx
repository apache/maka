import { mount, signal, Text, View } from "nsh";
import { Popover } from "nsh/base";
import { Window } from "nsh/desktop";

/** A filter popover the app owns that a press outside leaves open, and a
 * row whose secondary click closes it and counts the row's menus, as an
 * app's list does. */
function FilterPopover() {
  const open = signal(false);
  const cancels = signal(0);
  const menus = signal(0);
  return (
    <View style={{ flex: 1, padding: 10 }}>
      <Popover
        open={open()}
        onOpenChange={(e) => open.set(e.open)}
        onCancel={() => cancels.set(cancels() + 1)}
        closeOnPressOutside={false}
        trigger={
          <View testID="filter" style={{ width: 60, height: 28 }}>
            <Text>Filter</Text>
          </View>
        }
      >
        <Text>Newest</Text>
      </Popover>
      <View
        testID="row"
        style={{ marginTop: 200, width: 100, height: 28 }}
        onPress={() => {}}
        onContextMenu={() => {
          open.set(false);
          menus.set(menus() + 1);
        }}
      >
        <Text>Row</Text>
      </View>
      <Text>{`Cancels: ${cancels()}`}</Text>
      <Text>{`Menus: ${menus()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{FilterPopover}</Window>);
