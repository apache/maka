// A web view that shows whether its page is visible and whose page is hard
// to compress: the size of a picture tells whether the page is in it
// (WebCovered.test.tsx).
import { mount, signal, Text, View, WebView } from "nsh";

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
requestAnimationFrame(() => window.nsh.postMessage(document.visibilityState));
</script></body>`;

function App() {
  const page = signal("loading");
  return (
    <View style={{ flex: 1, backgroundColor: "white" }}>
      <Text>{`Page: ${page()}`}</Text>
      <WebView html={PAGE} onMessage={(e) => page.set(String(e.data))} style={{ width: 400, height: 400 }} />
    </View>
  );
}

mount(App);
