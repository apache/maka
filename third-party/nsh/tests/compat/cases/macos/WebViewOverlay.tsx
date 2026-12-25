import { mount, Overlay, signal, Text, View, WebView } from "nsh";
import { Button } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const added = signal(false);
  return (
    <View style={{ flex: 1 }}>
      <WebView html="<p>Page</p>" style={{ flex: 1 }} />
      <Overlay anchor={{ x: 80, y: 64 }} placement="bottom" align="start">
        <Button testID="add" onPress={() => added.set(true)} style={{ width: 120, height: 44 }}>
          <Text>{added() ? "Added" : "Add"}</Text>
        </Button>
      </Overlay>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
