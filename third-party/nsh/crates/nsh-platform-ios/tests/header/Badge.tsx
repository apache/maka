// Bar buttons with badges (`badge` of `ios.headerRightItems` /
// `ios.headerLeftItems` items): a dot (`""`), a count as text and a symbol
// with a title badged "New".
// Pressing the bell takes its dot away; "Mark unread" brings it back.
import { mount, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

function Button(props: { label: string; onPress: () => void }) {
  return (
    <View role="button" onPress={props.onPress} style={{ height: 44, justifyContent: "center", paddingHorizontal: 12 }}>
      <Text>{props.label}</Text>
    </View>
  );
}

function App() {
  const nav = createNavStack(["Inbox"]);
  const unread = signal(true);
  const count = signal(3);
  const presses = signal(0);
  return (
    <NavStack state={nav} style={{ flex: 1 }}>
      {(name) => (
        <NavPage
          title={name}
          ios={{
            headerLeftItems: [
              {
                key: "new",
                symbol: "sparkles",
                title: "New",
                sharesBackground: false,
                badge: "New",
                onPress: () => {},
              },
            ],
            headerRightItems: [
              {
                key: "bell",
                symbol: "bell",
                label: "Notifications",
                badge: unread() ? "" : undefined,
                onPress: () => {
                  presses.set(presses() + 1);
                  unread.set(false);
                },
              },
              {
                key: "mail",
                symbol: "envelope",
                label: "Mail",
                badge: count() > 0 ? String(count()) : undefined,
                onPress: () => count.set(count() + 1),
              },
            ],
          }}
        >
          <Text>{`Bell presses: ${presses()}`}</Text>
          <Text>{`Unread: ${unread()}`}</Text>
          <Text>{`Mail: ${count()}`}</Text>
          <Button label="Mark unread" onPress={() => unread.set(true)} />
          <Button label="Clear mail" onPress={() => count.set(0)} />
        </NavPage>
      )}
    </NavStack>
  );
}

mount(() => <App />);
