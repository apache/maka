import { mount, Scroll, Text, View, signal } from "nsh";
import { Window } from "nsh/desktop";
import { NavPage, NavStack, createNavStack } from "nsh/base";

// A page whose header holds a button above a scroll view, with a large
// title and without. The desktop and the web draw the `header` slot; iOS
// mounts `headerLeft` in its own bar and never places `header`, so the page
// gives both, as an app shared across them does.
const nav = createNavStack<string>(["large"]);
const pressed = signal("none");
const back = () => (
  <View
    role="button"
    accessibilityLabel="Back"
    onPress={() => pressed.set("back")}
    class="h-10 w-10"
  />
);

mount(() => <Window id="main">{() => (
  <NavStack state={nav} class="flex-1">
    {(route) => (
      <NavPage
        title="T"
        headerLargeTitle={route === "large"}
        header={<View class="h-11">{back()}</View>}
        headerLeft={back()}
      >
        <Scroll class="flex-1">
          <View class="p-5">
            <Text>Content</Text>
            <Text>{() => `Pressed: ${pressed()}`}</Text>
          </View>
        </Scroll>
      </NavPage>
    )}
  </NavStack>
)}</Window>);
