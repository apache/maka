// A case of the API's test suite (docs/dev/compatibility.md): drag and drop
// inside the app with the props any view takes, on a desktop. A drag of the
// view with `dragValue` past the slop carries its value to the drop
// destination under the pointer (`onDrop`) whose `canDrop` takes it
// (`onDragEnter`, `onDragOver`, `onDrop`, and `data-drag-over` meanwhile);
// a destination that refuses it hears nothing, and a click is still a
// press. `dragPreview` shows while it drags. (Escape's cancel is checked by
// the core's and the gallery's tests.)
import { Text, View, signal } from "nsh";

function App() {
  const log = signal("");
  const say = (s: string) => log.set(log() ? `${log()} ${s}` : s);
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <View
        testID="source"
        dragValue={{ id: 7 }}
        dragPreview={<Text>Preview 7</Text>}
        style={{ height: 40 }}
      >
        <View testID="press" onPress={() => say("press")} style={{ height: 40 }}>
          <Text>Source</Text>
        </View>
      </View>
      <View
        testID="takes"
        canDrop={(v) => (v as { id: number }).id === 7}
        onDragEnter={() => say("enter")}
        onDragOver={({ y, height }) => say(y < height / 2 ? "top" : "bottom")}
        onDragLeave={() => say("leave")}
        onDrop={({ value }) => say(`drop:${(value as { id: number }).id}`)}
        class="data-drag-over:bg-[#ff0000]"
        style={{ height: 100 }}
      >
        <Text>Takes</Text>
      </View>
      <View testID="refuses" canDrop={() => false} onDragEnter={() => say("wrong")} onDrop={() => say("wrong")} style={{ height: 100 }}>
        <Text>Refuses</Text>
      </View>
      <Text>{`Log: ${log()}`}</Text>
    </View>
  );
}

export default App;
