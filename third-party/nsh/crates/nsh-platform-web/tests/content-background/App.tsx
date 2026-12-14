// Pages with no background of their own in a stack over a red view
// (#5336): with `contentBackground` (the default) a page has the window's
// color under its content, which hides what is under it, the page below
// during a slide included; the "Clear" page sets it off and lets the red
// show through.
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button, createNavStack, NavPage, NavStack } from "nsh/base";

type Route = { name: "home" } | { name: "clear" };
const nav = createNavStack<Route>([{ name: "home" }]);

function App() {
  return (
    <View class="flex-1 bg-[#ff0000]">
      <NavStack state={nav} class="flex-1">
        {(route) =>
          route.name === "home" ? (
            <NavPage title="Home">
              <View class="flex-1 p-4">
                <Button onPress={() => nav.push({ name: "clear" })}>Clear</Button>
              </View>
            </NavPage>
          ) : (
            <NavPage title="Clear" contentBackground={false}>
              <View class="flex-1 p-4">
                <Button onPress={() => nav.pop()}>Back</Button>
              </View>
            </NavPage>
          )
        }
      </NavStack>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
