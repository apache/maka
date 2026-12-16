import { List, mount, signal, Text, View } from "nsh";
import { createNavStack, Dialog, NavPage, NavStack } from "nsh/base";
import { TabView } from "nsh/mobile";

const rows = Array.from({ length: 40 }, (_, i) => i + 1);

function App() {
  const nav = createNavStack([{ name: "Home" }]);
  const sheet = signal(false);
  const selected = signal(0);
  return (
    <TabView items={[{ title: "Home", icon: "house" }]} selectedIndex={0} style={{ flex: 1 }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => (
          <NavPage title={route.name}>
            <View style={{ flex: 1 }}>
              <Text>{`selected:${selected()}`}</Text>
              <View role="button" onPress={() => sheet.set(true)} style={{ height: 48 }}>
                <Text>Open sheet</Text>
              </View>
              <Dialog open={sheet()} presentation="pageSheet" onOpenChange={({ open }) => sheet.set(open)} style={{ flex: 1 }}>
                <View style={{ flex: 1 }}>
                  <View role="button" onPress={() => sheet.set(false)} style={{ height: 48 }}>
                    <Text>Close sheet</Text>
                  </View>
                  <List testID="sheet-list" each={rows} estimatedItemSize={48} style={{ flex: 1 }}>
                    {(n) => (
                      <View role="button" onPress={() => { selected.set(n()); sheet.set(false); }} style={{ height: 48 }}>
                        <Text>{`Row ${n()}`}</Text>
                      </View>
                    )}
                  </List>
                </View>
              </Dialog>
            </View>
          </NavPage>
        )}
      </NavStack>
    </TabView>
  );
}

mount(App);
