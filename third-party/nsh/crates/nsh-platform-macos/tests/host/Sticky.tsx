// Sections with sticky headers in one Scroll; a header records its presses.
// While the scroll moves, a pinned header moves by its layer alone and gets
// its frame when the scroll commits its offset.
import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const sections = Array.from({ length: 6 }, (_, i) => i);
const rows = Array.from({ length: 10 }, (_, i) => i);

function App() {
  const pressed = signal("none");
  return (
    <View style={{ flex: 1 }}>
      <Text>{`pressed ${pressed()}`}</Text>
      <Scroll style={{ flex: 1 }}>
        {sections.map((s) => (
          <View>
            <View
              style={{ position: "sticky", top: 0, height: 32, justifyContent: "center", backgroundColor: "#dbeafe" }}
              onPress={() => pressed.set(String(s))}
            >
              <Text>{`Section ${s}`}</Text>
            </View>
            {rows.map((r) => (
              <View style={{ height: 40, justifyContent: "center" }}>
                <Text>{`Row ${s}.${r}`}</Text>
              </View>
            ))}
          </View>
        ))}
      </Scroll>
    </View>
  );
}

mount(() => <Window id="main" title="Sticky">{() => <App />}</Window>);
