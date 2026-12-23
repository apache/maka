import { mount, signal, Text, View } from "nsh";
import { createNavStack, Dialog, Input, Menu, MenuItem, NavPage, NavStack, Popover } from "nsh/base";
import { Window } from "nsh/desktop";
import { BackHandler } from "nsh/mobile";

type Route = { name: "home" } | { name: "detail" };

function App() {
  const nav = createNavStack<Route>([{ name: "home" }]);
  const dialogOpen = signal(false);
  const dialogPopoverOpen = signal(false);
  const backHits = signal(0);
  let offBack: (() => void) | null = null;

  const armBack = () => {
    offBack?.();
    offBack = BackHandler.on("press", () => {
      backHits.update((n) => n + 1);
      return true;
    });
  };
  const disarmBack = () => {
    offBack?.();
    offBack = null;
  };

  function Home() {
    return (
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
          <View
            testID="open-dialog"
            style={{ width: 120, height: 30 }}
            onPress={() => dialogOpen.set(true)}
          >
            <Text>Open dialog</Text>
          </View>
          <Dialog open={dialogOpen()} onOpenChange={({ open }) => dialogOpen.set(open)}>
            <View style={{ padding: 10 }}>
              <Text>Dialog body</Text>
              <Popover
                open={dialogPopoverOpen()}
                onOpenChange={(e) => dialogPopoverOpen.set(e.open)}
                trigger={
                  <View testID="open-dialog-popover" style={{ width: 140, height: 30 }}>
                    <Text>Dialog popover</Text>
                  </View>
                }
              >
                <Text>Dialog popover body</Text>
              </Popover>
            </View>
          </Dialog>
        </View>
      </NavPage>
    );
  }

  function Detail() {
    const popoverOpen = signal(false);
    const menuOpen = signal(false);
    return (
      <NavPage title="Detail">
        <View style={{ flex: 1, padding: 10 }}>
          <Text>Detail page</Text>
          <View testID="arm-back" style={{ width: 120, height: 30 }} onPress={armBack}>
            <Text>Arm back</Text>
          </View>
          <View testID="disarm-back" style={{ width: 120, height: 30 }} onPress={disarmBack}>
            <Text>Disarm back</Text>
          </View>
          <Popover
            open={popoverOpen()}
            onOpenChange={(e) => popoverOpen.set(e.open)}
            trigger={
              <View testID="open-popover" style={{ width: 120, height: 30 }}>
                <Text>Open popover</Text>
              </View>
            }
          >
            <View style={{ padding: 8 }}>
              <Text>Popover body</Text>
              <Input testID="popover-field" style={{ width: 120, height: 28 }} />
            </View>
          </Popover>
          <Menu
            open={menuOpen()}
            onOpenChange={(e) => menuOpen.set(e.open)}
            trigger={
              <View testID="open-menu" style={{ width: 120, height: 30 }}>
                <Text>Open menu</Text>
              </View>
            }
          >
            <MenuItem>
              <Text>Menu action</Text>
            </MenuItem>
          </Menu>
        </View>
      </NavPage>
    );
  }

  return (
    <View style={{ flex: 1 }}>
      <Text>{`Back hits: ${backHits()}`}</Text>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => (route.name === "home" ? <Home /> : <Detail />)}
      </NavStack>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
