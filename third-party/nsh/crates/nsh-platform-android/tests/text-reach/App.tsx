import { List, type ListRef, mount, signal, Text, View } from "nsh";
import { MenuButton } from "nsh/base";

const items = [{ id: "share", label: "Share" }];

const saved = signal(0);
const read = signal(0);
const rows = Array.from({ length: 500 }, (_, i) => i);
let list!: ListRef;

const opened = signal("nothing");
const link = (name: string) => <Text onPress={() => opened.set(name)}>{name}</Text>;

/** Menu buttons that need no view of their own, beside each other and a text; texts that change, some of them in a list; and links and views in texts. */
mount(() => (
  <View style={{ flex: 1, padding: 80, gap: 16 }}>
    <MenuButton accessibilityLabel="Sort" items={items}>
      <Text>By name</Text>
    </MenuButton>
    <MenuButton accessibilityLabel="Filter" items={items}>
      <View>
        <Text>Unread only</Text>
      </View>
    </MenuButton>
    <Text>Beside the menus</Text>
    <Text onPress={() => saved.set(saved() + 1)}>Save</Text>
    <Text accessibilityLiveRegion="polite">{`Saved ${saved()}`}</Text>
    <Text>{`Sent ${saved()}`}</Text>
    <Text onPress={() => read.set(read() + 1)}>Read</Text>
    <Text onPress={() => list.scrollToIndex({ index: 300, animated: false })}>Jump</Text>
    <Text onPress={() => list.scrollToIndex({ index: 0, animated: false })}>Back</Text>
    <List ref={list} each={rows} estimatedItemSize={40} accessibilityLabel="Rows" style={{ height: 200 }}>
      {(row) => (
        <View style={{ height: 40 }}>
          <Text accessibilityLiveRegion="polite">{`Row ${row()} read ${read()}`}</Text>
          <View accessibilityLiveRegion="polite">
            <Text>{`In ${row()} read ${read()}`}</Text>
          </View>
        </View>
      )}
    </List>
    <Text>
      Read {link("the terms")} and {link("the policy")} first.
    </Text>
    <Text>See {link("the help")}.</Text>
    <Text>
      Paid <View><Text>{`${saved()} of 3`}</Text></View> times, see <View accessibilityLabel="pinned" style={{ width: 8, height: 8 }} /> {link("the bill")}.
    </Text>
    <Text accessibilityActions={[{ name: "activate" }]} onAccessibilityAction={() => opened.set("both")}>
      Take {link("one")} or {link("two")}.
    </Text>
    <Text>{`Opened ${opened()}`}</Text>
  </View>
));
