import { mount, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack, Popover } from "nsh/base";
import { Window } from "nsh/desktop";

type Route = { name: "home" } | { name: "detail" };

function App() {
  const nav = createNavStack<Route>([{ name: "home" }]);
  const dialogWin = signal(false);
  const popoverOpen = signal(false);

  return (
    <>
      <Window id="main">
        <NavStack state={nav} style={{ flex: 1 }}>
          {(route) =>
            route.name === "home" ? (
              <NavPage title="Home">
                <View style={{ flex: 1, padding: 10 }}>
                  <Text>Home page</Text>
                  <View
                    testID="push-detail"
                    style={{ width: 120, height: 30 }}
                    onPress={() => nav.push({ name: "detail" })}
                  >
                    <Text>Push detail</Text>
                  </View>
                </View>
              </NavPage>
            ) : (
              <NavPage title="Detail">
                <View style={{ flex: 1, padding: 10 }}>
                  <Text>Detail page</Text>
                  <View
                    testID="open-dialog-window"
                    style={{ width: 160, height: 30 }}
                    onPress={() => dialogWin.set(true)}
                  >
                    <Text>Open dialog window</Text>
                  </View>
                </View>
              </NavPage>
            )
          }
        </NavStack>
      </Window>
      <Window
        id="dialog"
        kind="dialog"
        parent="main"
        open={dialogWin()}
        onOpenChange={({ open }) => dialogWin.set(open)}
      >
        <View style={{ flex: 1, padding: 10 }}>
          <Text>Dialog window</Text>
          <Popover
            open={popoverOpen()}
            onOpenChange={(e) => popoverOpen.set(e.open)}
            trigger={
              <View testID="open-dialog-popover" style={{ width: 140, height: 30 }}>
                <Text>Dialog popover</Text>
              </View>
            }
          >
            <Text>Dialog popover body</Text>
          </Popover>
        </View>
      </Window>
    </>
  );
}

mount(App);
