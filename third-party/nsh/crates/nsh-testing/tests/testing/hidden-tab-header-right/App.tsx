import { mount, signal, Text, View } from "nsh";
import { Button, createNavStack, NavPage, NavStack } from "nsh/base";

// Two tabs that keep their stacks mounted, the inactive one hidden with
// `display: none`. Both pages put a button in `headerRight`.
const a = createNavStack<string>(["a"]);
const b = createNavStack<string>(["b"]);
const tab = signal<"a" | "b">("a");
const count = signal(0);

mount(() => (
  <View style={{ flex: 1 }}>
    <View style={{ flexDirection: "row" }}>
      <Button testID="tab-a" onPress={() => tab.set("a")}>
        <Text>Tab A</Text>
      </Button>
      <Button testID="tab-b" onPress={() => tab.set("b")}>
        <Text>Tab B</Text>
      </Button>
    </View>
    <View style={{ flex: 1, display: tab() === "a" ? "flex" : "none" }}>
      <NavStack state={a} style={{ flex: 1 }}>
        {() => (
          <NavPage
            title="A"
            headerRight={
              <Button testID="action-a" style={{ width: 44, height: 44 }} onPress={() => count.set(count() + 1)}>
                <Text>A</Text>
              </Button>
            }
          >
            <Text testID="count-a">{`count=${count()}`}</Text>
          </NavPage>
        )}
      </NavStack>
    </View>
    <View style={{ flex: 1, display: tab() === "b" ? "flex" : "none" }}>
      <NavStack state={b} style={{ flex: 1 }}>
        {() => (
          <NavPage
            title="B"
            headerRight={
              <Button testID="action-b" style={{ width: 44, height: 44 }} onPress={() => count.set(count() + 1)}>
                <Text>B</Text>
              </Button>
            }
          >
            <Text testID="count-b">{`count=${count()}`}</Text>
          </NavPage>
        )}
      </NavStack>
    </View>
  </View>
));
