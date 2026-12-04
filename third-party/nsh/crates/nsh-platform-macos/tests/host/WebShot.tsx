// A second window whose web view is a hard-to-compress page: its first
// picture tells whether the test agent waited for the page to load and
// paint (WebShot.test.tsx).
import { mount, Text, View, WebView } from "nsh";
import { Window } from "nsh/desktop";

const PAGE = `<!doctype html><body style="margin:0"><canvas id="c" width="400" height="400"></canvas><script>
const c = document.getElementById("c").getContext("2d");
const image = c.createImageData(400, 400);
let seed = 1;
for (let i = 0; i < image.data.length; i += 4) {
  seed = (seed * 1664525 + 1013904223) >>> 0;
  image.data[i] = seed & 255;
  image.data[i + 1] = (seed >>> 8) & 255;
  image.data[i + 2] = (seed >>> 16) & 255;
  image.data[i + 3] = 255;
}
c.putImageData(image, 0, 0);
</script></body>`;

function Sheet() {
  return (
    <View style={{ flex: 1, backgroundColor: "white" }}>
      <WebView html={PAGE} style={{ width: 400, height: 400 }} />
    </View>
  );
}

function App() {
  return (
    <View style={{ flex: 1, padding: 16 }}>
      <View
        role="button"
        accessibilityLabel="Open sheet"
        onPress={() => Window.open(Sheet, { id: "sheet", title: "Sheet", defaultSize: { width: 420, height: 430 } })}
        style={{ width: 120, height: 32, justifyContent: "center" }}
      >
        <Text>Open sheet</Text>
      </View>
    </View>
  );
}

mount(App);
