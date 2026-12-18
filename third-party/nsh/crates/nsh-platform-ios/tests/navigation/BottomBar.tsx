import { mount, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";
import { TabBar } from "nsh/mobile";

type Route = { name: "root" } | { name: "detail" };

function App() {
  const selected = signal(0);
  const hits = signal(0);
  const back = signal("idle");
  const nav = createNavStack<Route>([{ name: "root" }]);

  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) =>
          route.name === "root" ? (
            <NavPage title="Home">
              <View style={{ flex: 1, padding: 20, gap: 16 }}>
                <Text>{`depth=${nav.routes().length} selected=${selected()} hits=${hits()}`}</Text>
                <View
                  testID="push-hiding"
                  role="button"
                  onPress={() => nav.push({ name: "detail" })}
                  style={{ padding: 14, backgroundColor: "#e8f0fe", borderRadius: 10 }}
                >
                  <Text>Push Hiding</Text>
                </View>
              </View>
            </NavPage>
          ) : (
            <NavPage
              title="Detail"
              hidesBottomBarWhenPushed
              onTransitionStart={({ closing }) => back.set(closing ? "dragging" : "idle")}
              onGestureCancel={() => back.set("cancelled")}
            >
              <View style={{ flex: 1, padding: 20, gap: 16 }}>
                <Text>{`depth=${nav.routes().length} selected=${selected()} hits=${hits()}`}</Text>
                <View
                  testID="pop-page"
                  role="button"
                  onPress={() => nav.pop()}
                  style={{ padding: 14, backgroundColor: "#e8f0fe", borderRadius: 10 }}
                >
                  <Text>Pop Page</Text>
                </View>
                <Text>{`back ${back()}`}</Text>
                <View
                  testID="edge"
                  style={{ position: "absolute", left: 0, top: 200, width: 4, height: 120 }}
                />
                <View
                  style={{
                    position: "absolute",
                    left: 0,
                    right: 0,
                    bottom: 20,
                    height: 62,
                    alignItems: "center",
                  }}
                >
                  <View style={{ width: 170, height: 62, flexDirection: "row" }}>
                    <View style={{ flex: 1 }} />
                    <View
                      testID="bottom-right"
                      role="button"
                      onPress={() => hits.update((n) => n + 1)}
                      style={{
                        flex: 1,
                        justifyContent: "center",
                        alignItems: "center",
                        backgroundColor: "#dcfce7",
                        borderRadius: 10,
                      }}
                    >
                      <Text>Bottom</Text>
                    </View>
                  </View>
                </View>
              </View>
            </NavPage>
          )
        }
      </NavStack>
      <View
        style={{
          position: "absolute",
          left: 0,
          right: 0,
          bottom: 20,
          height: 62,
          alignItems: "center",
          pointerEvents: "box-none",
        }}
      >
        <View style={{ width: 170, height: 62, flexDirection: "row", pointerEvents: "box-none" }}>
          <View
            testID="tap-tab-home"
            role="button"
            onPress={() => hits.update((n) => n + 1)}
            style={{ flex: 1 }}
          />
          <View
            testID="tap-tab-stats"
            role="button"
            onPress={() => hits.update((n) => n + 1)}
            style={{ flex: 1 }}
          />
        </View>
      </View>
      <View
        style={{
          position: "absolute",
          left: 0,
          right: 0,
          bottom: 0,
          pointerEvents: "box-none",
        }}
      >
        <TabBar
          items={[
            { title: "Home", icon: "house" },
            { title: "Stats", icon: "chart.bar" },
          ]}
          selectedIndex={selected()}
          onChange={({ index }) => selected.set(index)}
        />
      </View>
    </View>
  );
}

mount(App);
