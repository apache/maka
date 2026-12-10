// A web view filling a box that clips to continuous corners. "Show late" puts the web view into a box that has
// already drawn (a filler reaching its corners), so the box must draw anew when the web view comes.
import { mount, signal, Text, View, WebView } from "nsh";

const page = `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"></head>
<body style="margin:0;font:16px sans-serif;background:#fed">${Array.from({ length: 40 }, (_, i) => `<p style="height:30px;margin:0">Row ${i}</p>`).join("")}
<script>
  addEventListener("load", () => {
    // A few frames of the page drawn in its box before the test goes on.
    let frames = 0;
    const next = () => (++frames < 30 ? requestAnimationFrame(next) : window.nsh.postMessage("drawn"));
    requestAnimationFrame(next);
  });
</script></body></html>`;

function App() {
  const mode = signal<"" | "now" | "late">("");
  const web = signal(false);
  const drawn = signal(false);
  const show = (late: boolean) => {
    mode.set(late ? "late" : "now");
    if (late) setTimeout(() => web.set(true), 300);
    else web.set(true);
  };
  return (
    <View style={{ flex: 1, padding: 16, gap: 8 }}>
      <View testID="show" role="button" onPress={() => show(false)} style={{ padding: 16 }}>
        <Text>Show</Text>
      </View>
      <View testID="show-late" role="button" onPress={() => show(true)} style={{ padding: 16 }}>
        <Text>Show late</Text>
      </View>
      {mode() ? (
        <View style={{ flex: 1, overflow: "hidden", borderRadius: 24, borderCurve: "continuous", borderWidth: 1, borderColor: "#888" }}>
          {web() ? (
            <WebView html={page} style={{ flex: 1 }} onMessage={() => drawn.set(true)} />
          ) : (
            <View style={{ flex: 1, backgroundColor: "#def" }} />
          )}
        </View>
      ) : null}
      {drawn() ? <Text>web drawn</Text> : null}
    </View>
  );
}

mount(() => <App />);
