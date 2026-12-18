// A case of the API's test suite (docs/dev/compatibility.md): iOS bar
// buttons at both ends (`ios.headerLeftItems`, `ios.headerRightItems`),
// one showing a symbol with a title in a capsule of its own
// (`sharesBackground: false`), red badges (`badge`: a text, `""` a dot),
// with `nsh/desktop`'s `MenuItem` menus (`destructive`, `inline`, `symbol`)
// and per-item `onPress` / `onSelect`.
// Other platforms ignore the iOS items and keep `headerLeft` / `headerRight`.
import { Text, View, signal } from "nsh";
import { NavPage, NavStack, createNavStack } from "nsh/base";

const nav = createNavStack<string>(["home"]);
const log = signal("none");
const filter = signal("all");

function Home() {
  return (
    <NavPage
      {...{ testID: "home" }}
      title="Header items"
      headerLeft={<Text>Fallback left</Text>}
      headerRight={<Text>Fallback right</Text>}
      ios={{
        headerLeftItems: [
          {
            key: "menu",
            symbol: "line.3.horizontal",
            label: "Menu",
            badge: "",
            onPress: () => log.set("press menu"),
          },
          {
            key: "upgrade",
            symbol: "sparkles",
            title: "Upgrade",
            sharesBackground: false,
            onPress: () => log.set("press upgrade"),
          },
        ],
        headerRightItems: [
          {
            key: "edit",
            systemItem: "edit",
            label: "Edit",
            onPress: () => log.set("press edit"),
          },
          {
            key: "filter",
            label: "Filter",
            menu: [
              {
                label: "All",
                checked: filter() === "all",
                onSelect: () => {
                  filter.set("all");
                  log.set("menu all");
                },
              },
              {
                label: "Open",
                checked: filter() === "open",
                onSelect: () => {
                  filter.set("open");
                  log.set("menu open");
                },
              },
              {
                label: "Danger",
                inline: true,
                submenu: [
                  {
                    label: "Delete",
                    destructive: true,
                    symbol: "trash",
                    onSelect: () => log.set("menu delete"),
                  },
                ],
              },
            ],
          },
          { key: "add", systemItem: "add", onPress: () => log.set("press add") },
          {
            key: "inbox",
            symbol: "bell",
            label: "Inbox",
            badge: "3",
            onPress: () => log.set("press inbox"),
          },
        ],
      }}
    >
      <Text>{`Log: ${log()}`}</Text>
      <Text>{`Filter: ${filter()}`}</Text>
    </NavPage>
  );
}

function App() {
  return (
    <View style={{ flex: 1 }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {() => <Home />}
      </NavStack>
    </View>
  );
}

export default App;
