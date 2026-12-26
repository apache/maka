// A web view whose page comes from a URL: its first script reports what `injectedJavaScriptBeforeContentLoaded` left
// it, how many times that ran, and whether it ran in the page's frame too.
import { mount, signal, Text, View, WebView, type WebViewRef } from "nsh";

const frame = `<script>parent.postMessage(window.__name === undefined ? "none" : "ran", "*");</script>`;
const page = `<!doctype html><script>
var early = window.__name, runs = window.__runs;
addEventListener("message", (e) => window.nsh.postMessage(early + " " + runs + " frame " + e.data));
</script><iframe srcdoc='${frame}'></iframe>`;

const name = signal("one");
const loads = signal(0);
const said = signal("");
let web!: WebViewRef;

mount(() => (
  <View style={{ flex: 1, paddingTop: 60, gap: 10 }}>
    <Text>{`${loads()}: ${said()}`}</Text>
    <View testID="reload" onPress={() => web.reload()} style={{ padding: 10 }}><Text>Reload</Text></View>
    <View testID="change" onPress={() => name.set("two")} style={{ padding: 10 }}><Text>Change</Text></View>
    <WebView
      ref={(view: WebViewRef) => (web = view)}
      src={`data:text/html,${encodeURIComponent(page)}`}
      injectedJavaScriptBeforeContentLoaded={`window.__name = "${name()}"; window.__runs = (window.__runs || 0) + 1; // end`}
      style={{ height: 100 }}
      onMessage={(e) => {
        loads.set(loads() + 1);
        said.set(e.data);
      }}
    />
  </View>
));
