// A case of the API's test suite (docs/dev/compatibility.md): two groups
// of views with the same `sharedElement` keys, kept apart by
// `sharedScope`, and a page with `animation="shared"` that sets the scope
// of the group it was opened from, so its view grows out of that group's.
// A view's own `sharedScope` names its scope too. The headless runtime
// runs no motion: its script checks the pages and the scopes they show.
import { Text, View, signal } from "nsh";
import { Button, NavPage, NavStack, createNavStack } from "nsh/base";

const nav = createNavStack<string>(["list"]);
const from = signal("recent");

function Group(props: { scope: string }) {
  return (
    <View sharedScope={props.scope} style={{ flexDirection: "row", gap: 8 }}>
      <View sharedElement="photo-1" style={{ width: 40, height: 40 }} />
      <Button
        onPress={() => {
          from.set(props.scope);
          nav.push("detail");
        }}
      >
        <Text>{`Open ${props.scope}`}</Text>
      </Button>
    </View>
  );
}

function List() {
  return (
    <NavPage {...{ testID: "list" }}>
      <Group scope="recent" />
      <Group scope="favorites" />
      <View sharedScope="pinned" sharedElement="photo-1" style={{ width: 20, height: 20 }} />
      <Text>List page</Text>
    </NavPage>
  );
}

function Detail() {
  return (
    <NavPage {...{ testID: "detail" }} animation="shared" sharedScope={from()}>
      <View sharedElement="photo-1" style={{ width: 200, height: 200 }} />
      <Text>{`Detail from ${from()}`}</Text>
    </NavPage>
  );
}

export default function BaseNavSharedScope() {
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => {
          if (route === "detail") return <Detail />;
          return <List />;
        }}
      </NavStack>
    </View>
  );
}
