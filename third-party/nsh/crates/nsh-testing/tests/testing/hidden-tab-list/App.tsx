import { List, mount, signal, Text, View } from "nsh";
import { Button, NavPage, NavStack, createNavStack } from "nsh/base";

// Two tabs that keep their stacks mounted, the one not selected
// `display: none`. Tab B's list has rows as tall as a quarter of their
// width, as a picture's aspect ratio makes them.
const a = createNavStack<string>(["a"]);
const b = createNavStack<string>(["b"]);
const tab = signal<"a" | "b">("a");
const rows = Array.from({ length: 6 }, (_, i) => i);

mount(() => (
  <View style={{ flex: 1 }}>
    <View style={{ flexDirection: "row" }}>
      <Button onPress={() => tab.set("a")}><Text>Tab A</Text></Button>
      <Button onPress={() => tab.set("b")}><Text>Tab B</Text></Button>
    </View>
    <View style={{ flex: 1, display: tab() === "a" ? "flex" : "none" }}>
      <NavStack state={a} style={{ flex: 1 }}>{() => <NavPage><Text>Page A</Text></NavPage>}</NavStack>
    </View>
    <View style={{ flex: 1, display: tab() === "b" ? "flex" : "none" }}>
      <NavStack state={b} style={{ flex: 1 }}>
        {() => (
          <NavPage>
            <List each={rows} keyExtractor={(i) => String(i)} style={{ flex: 1 }}>
              {(i) => <View testID={`row${i()}`} style={{ aspectRatio: 4 }} />}
            </List>
          </NavPage>
        )}
      </NavStack>
    </View>
  </View>
));
