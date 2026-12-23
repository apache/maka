// A case of the API's test suite (docs/dev/compatibility.md): a page with
// `animation="shared"`, whose view grows out of the one with the same
// `sharedElement` key on the page below, and its transition events as a platform
// reports them: `onTransitionStart` and `onTransitionEnd` around a push or
// a pop (`closing`), `onGestureCancel` when the user lets a back gesture
// go. Its script checks the events; the headless runtime runs no motion.
import { Text, View, signal } from "nsh";
import { Button, NavPage, NavStack, createNavStack } from "nsh/base";

const nav = createNavStack<string>(["list"]);
const heard = signal("none");

function List() {
  return (
    <NavPage {...{ testID: "list" }} animation="fade">
      <View sharedElement="photo" style={{ width: 40, height: 40 }} />
      <Text>List page</Text>
    </NavPage>
  );
}

function Detail() {
  const animation = signal<"shared" | "fade">("shared");
  function close() {
    animation.set("fade");
    nav.popToRoot();
  }
  return (
    <NavPage
      {...{ testID: "detail" }}
      animation={animation()}
      onTransitionStart={(e) => heard.set(`start ${e.closing}`)}
      onTransitionEnd={(e) => heard.set(`end ${e.closing}`)}
      onGestureCancel={(e) => heard.set(`cancel ${e.closing}`)}
    >
      <View sharedElement="photo" style={{ width: 200, height: 200 }} />
      <Text>Detail page</Text>
      <Button onPress={close}>
        <Text>Fade back</Text>
      </Button>
    </NavPage>
  );
}

export default function BaseNavTransition() {
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Text>{`Heard: ${heard()}`}</Text>
      <Button onPress={() => nav.push("detail")}>
        <Text>Open detail</Text>
      </Button>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => {
          if (route === "detail") return <Detail />;
          return <List />;
        }}
      </NavStack>
    </View>
  );
}
