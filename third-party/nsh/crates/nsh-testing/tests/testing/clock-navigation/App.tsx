// A navigation and a focus that land from timers of the app's clock. On the
// web a test's wait moves the clock from the page, whose step runs the
// engine: the batches those timers bring are applied inside it, and each
// asks the engine for more (the page's size, the focus it reports).
import { mount, signal, Text, View, type ViewRef } from "nsh";
import { Window } from "nsh/desktop";
import { createNavStack, NavPage, NavStack } from "nsh/base";

type Route = { name: "home" } | { name: "page" };
const nav = createNavStack<Route>([{ name: "home" }]);

// The press navigates from a timer of the app's clock, so the page lands
// while a test's wait moves the clock.
function Home() {
  const pressed = signal(false);
  return (
    <NavPage title="Home">
      <View style={{ flex: 1 }}>
        <View
          testID="go"
          onPress={() => {
            pressed.set(true);
            setTimeout(() => nav.push({ name: "page" }), 50);
          }}
          style={{ height: 44, padding: 10 }}
        >
          <Text>{pressed() ? "Pressed" : "Go"}</Text>
        </View>
      </View>
    </NavPage>
  );
}

// The page takes the focus from a timer of the app's clock too.
function Page() {
  const focused = signal(false);
  let target: ViewRef | undefined;
  setTimeout(() => target?.focus(), 50);
  return (
    <NavPage title="Page">
      <View style={{ flex: 1 }}>
        <View
          ref={target}
          focusable
          onFocus={() => focused.set(true)}
          style={{ height: 44, padding: 10 }}
        >
          <Text>{focused() ? "Focused" : "Target"}</Text>
        </View>
        <Text>Page</Text>
      </View>
    </NavPage>
  );
}

function App() {
  return (
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => (route.name === "home" ? <Home /> : <Page />)}
    </NavStack>
  );
}

mount(() => <Window id="main">{App}</Window>);
