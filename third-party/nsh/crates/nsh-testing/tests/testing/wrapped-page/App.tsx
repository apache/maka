import { context, mount, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

// Each route's page is wrapped as an app may wrap it: the first in a context
// provider (whose value the page reads), the one pushed in a fragment.
const nav = createNavStack<string>(["provided"]);
const Theme = context("none");

function Page(props: { name: string }) {
  return (
    <NavPage testID={`page-${props.name}`} header={<Text>Header {props.name}</Text>}>
      <Text>Body {props.name}, theme {Theme()}</Text>
    </NavPage>
  );
}

mount(() => (
  <View style={{ flex: 1 }}>
    <Text role="button" onPress={() => nav.push("fragment")}>Push</Text>
    <NavStack state={nav} style={{ flex: 1 }}>
      {(name) =>
        name === "fragment" ? (
          <>
            <Page name={name} />
          </>
        ) : (
          <Theme.Provider value="dark">
            <Page name={name} />
          </Theme.Provider>
        )
      }
    </NavStack>
  </View>
));
