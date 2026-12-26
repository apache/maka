import { mount, signal, Text, View } from "nsh";
import { ContextMenu, MenuButton } from "nsh/base";

/** The menus Android shows for the app in windows of their own: a menu
 * button's (with a submenu and a disabled item), a context menu's, and one
 * of each whose filters keep the menu open. A filter shows its check in its
 * label too, which the tests read. */
function App() {
  const last = signal("none");
  const on = signal<string[]>([]);
  const toggle = (id: string) => on.set(on().includes(id) ? on().filter((f) => f !== id) : [...on(), id]);
  const filter = (id: string) => ({
    id,
    label: `${id} ${on().includes(id) ? "on" : "off"}`,
    checked: on().includes(id),
    closeOnSelect: false,
  });
  // "Clear" comes and goes above the others, which move while the menu is open.
  const filters = () => [
    ...(on().length > 0 ? [{ id: "clear", label: "Clear" }] : []),
    filter("unread"),
    filter("starred"),
    { id: "", label: "People", items: [filter("ann"), filter("bob")] },
  ];
  const chose = (id: string) => {
    if (id === "clear") on.set([]);
    else toggle(id);
    last.set(`filter:${id}`);
  };
  return (
    <View style={{ flex: 1, padding: 16, gap: 16 }}>
      <Text>{`last:${last()}`}</Text>
      <MenuButton
        testID="menu-button"
        accessibilityLabel="Arrange"
        title="Arrange"
        items={[
          { id: "share", label: "Share" },
          { id: "", label: "Move to", items: [{ id: "move:archive", label: "Archive" }] },
          { id: "locked", label: "Locked", disabled: true },
        ]}
        onSelect={({ id }) => last.set(`button:${id}`)}
      >
        <View style={{ padding: 12 }}>
          <Text>Arrange</Text>
        </View>
      </MenuButton>
      <ContextMenu
        items={[
          { id: "star", label: "Star" },
          { id: "delete", label: "Delete", destructive: true },
        ]}
        onSelect={({ id }) => last.set(`context:${id}`)}
        trigger={
          <View testID="note" accessibilityLabel="Note" style={{ padding: 16, borderWidth: 1, borderRadius: 12 }}>
            <Text>Hold for actions</Text>
          </View>
        }
      />
      <Text>{`on:${on().join(",")}`}</Text>
      <MenuButton
        testID="filter-button"
        accessibilityLabel="Filter"
        items={filters()}
        onSelect={({ id }) => chose(id)}
      >
        <View style={{ padding: 12 }}>
          <Text>Filter</Text>
        </View>
      </MenuButton>
      <ContextMenu
        items={filters()}
        onSelect={({ id }) => chose(id)}
        onClose={() => last.set("closed")}
        trigger={
          <View testID="inbox" accessibilityLabel="Inbox" style={{ padding: 16, borderWidth: 1, borderRadius: 12 }}>
            <Text>Hold to filter</Text>
          </View>
        }
      />
    </View>
  );
}

mount(App);
