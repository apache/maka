import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const url = import.meta.url;
  const parsed = new URL(url);
  return (
    <View style={{ flex: 1 }}>
      <Text>{`url: ${url}`}</Text>
      <Text>{`scheme: ${parsed.protocol}`}</Text>
      <Text>{`ends: ${parsed.pathname.endsWith("/App.tsx") ? "/App.tsx" : parsed.pathname}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
