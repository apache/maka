// A case of the API's test suite (docs/dev/compatibility.md):
// `Notifications` on the headless runtime, where nothing shows them:
// `permission()` and `requestPermission()` resolve "unavailable", `show`
// resolves false (a `silent` one, one with an `icon` and one with `actions`
// too), `setBadge`, `close` and `closeAll` resolve, `on` returns a function
// that stops listening. An empty `id`, an empty action `id` and a badge that
// is not a whole number reject with a `RangeError`. Its script checks each.
import { Notifications, Text, View, signal } from "nsh";

function App() {
  const permission = signal("unknown");
  const shown = signal("unknown");
  const refused = signal("none");
  const closed = signal("none");
  const stop = Notifications.on("press", ({ id, action }) => {
    const pressed: [string, string | null] = [id, action];
    refused.set(pressed.join());
  });
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Permission: ${permission()}`}</Text>
      <Text>{`Shown: ${shown()}`}</Text>
      <Text>{`Refused: ${refused()}`}</Text>
      <Text>{`Closed: ${closed()}`}</Text>
      <View
        testID="notify"
        onPress={async () => {
          stop();
          const asked = await Notifications.requestPermission();
          permission.set(`${await Notifications.permission()} ${asked}`);
          await Notifications.setBadge(2);
          await Notifications.setBadge(0);
          await Notifications.close("a");
          closed.set(`${await Notifications.closeAll()}`);
          const empty = await Notifications.show({ id: "", title: "T" }).catch((e: Error) => e.name);
          const count = await Notifications.setBadge(1.5).catch((e: Error) => e.name);
          const unnamed = await Notifications.show({
            id: "a",
            title: "T",
            actions: [{ id: "", label: "Reply" }],
          }).catch((e: Error) => e.name);
          refused.set(`${empty} ${count} ${unnamed}`);
          const loud = await Notifications.show({ id: "a", title: "T", body: "B" });
          const quiet = await Notifications.show({ id: "b", title: "T", silent: true });
          const icon = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'/%3E";
          const photo = await Notifications.show({ id: "c", title: "T", icon });
          const buttons = await Notifications.show({
            id: "d",
            title: "T",
            actions: [{ id: "reply", label: "Reply" }],
          });
          shown.set(`${loud} ${quiet} ${photo} ${buttons}`);
        }}
      >
        <Text>Notify</Text>
      </View>
    </View>
  );
}

export default App;
