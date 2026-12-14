// A case of the API's test suite (docs/dev/compatibility.md): `List`'s
// `onPrefetch` reports the six rows past the rows it renders, in the
// direction it scrolls: as it opens, and again for the rows that come into
// the lookahead as it scrolls down, each once.
import { List, Text, View, signal } from "nsh";

export default function App() {
  const items = Array.from({ length: 100 }, (_, i) => i);
  const seen = signal("none");
  const reports = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Text>{`Prefetch: ${seen()}`}</Text>
      <Text>{`Reports: ${reports()}`}</Text>
      <List
        each={items}
        estimatedItemSize={40}
        style={{ height: 200 }}
        onPrefetch={(e) => {
          seen.set(`${e.first}-${e.last}`);
          reports.set(reports() + 1);
        }}
      >
        {(item) => (
          <View style={{ height: 40 }}>
            <Text>{`Row ${item()}`}</Text>
          </View>
        )}
      </List>
    </View>
  );
}
