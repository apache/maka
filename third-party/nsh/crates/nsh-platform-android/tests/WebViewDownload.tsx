// A web view whose page downloads a file when the app listens to `onDownload`: each step of the download shows,
// with its file name and size: a `data:` link, clicked once the page loads.
import { mount, signal, Text, View, WebView } from "nsh";

const said = signal<string[]>([]);
const say = (line: string) => said.set([...said(), line]);

const page = `<!doctype html><html><body>
<a id="get" href="data:text/plain;base64,aGVsbG8gYW5kcm9pZA==" download="hello.txt">hello</a>
<script>addEventListener("load", () => document.getElementById("get").click());</script>
</body></html>`;

mount(() => (
  <View style={{ flex: 1, paddingTop: 40, gap: 8 }}>
    <View style={{ height: 120 }}>
      <WebView
        html={page}
        style={{ flex: 1 }}
        onDownload={(e) => say(`${e.state} ${e.filename} ${e.bytes ?? "-"} ${e.source ?? "-"}${e.code ? " " + e.code : ""}`)}
      />
    </View>
    <Text>{said().join(", ")}</Text>
  </View>
));
