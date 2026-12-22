// A case of the API's test suite (docs/dev/compatibility.md): two rows on
// a desktop whose `ContextMenu`s a press outside leaves open
// (`closeOnPressOutside`): the open one hears a press outside (`onCancel`)
// and stays, and a secondary click on the other row opens that row's menu
// and closes this one, in one click. Its script checks each.
import { Text, View, signal } from "nsh";
import { ContextMenu, MenuItem } from "nsh/base";

function App() {
  const cancel = signal("Cancel: none");
  const row = (name: string) => (
    <ContextMenu
      closeOnPressOutside={false}
      onCancel={() => cancel.set(`Cancel: ${name}`)}
      trigger={
        <View testID={`row-${name}`} style={{ height: 30 }}>
          <Text>{`Row${name}`}</Text>
        </View>
      }
    >
      <MenuItem><Text>{`Item${name}`}</Text></MenuItem>
    </ContextMenu>
  );
  return (
    <View style={{ flex: 1, paddingTop: 300, paddingLeft: 20, gap: 120 }}>
      <Text>{cancel()}</Text>
      {row("A")}
      {row("B")}
    </View>
  );
}

export default App;
