import { colorScheme, mount, setColorScheme, signal, Text, View, WebView } from "nsh";

// Posts the appearance the page's styles see, now and each time it changes.
const page = `<!doctype html><script>
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const post = () => window.nsh.postMessage(dark.matches ? "dark" : "light");
  dark.onchange = post;
  post();
</script>`;

function App() {
  const seen = signal("nothing");
  const shown = signal(true);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`app ${colorScheme()}, page ${seen()}`}</Text>
      <View testID="dark" style={{ height: 48 }} onPress={() => setColorScheme("dark")} />
      <View testID="light" style={{ height: 48 }} onPress={() => setColorScheme("light")} />
      <View testID="again" style={{ height: 48 }} onPress={() => (seen.set("nothing"), shown.set(!shown()))} />
      {shown() && <WebView html={page} style={{ height: 100 }} onMessage={(e) => seen.set(e.data)} />}
    </View>
  );
}

mount(App);
