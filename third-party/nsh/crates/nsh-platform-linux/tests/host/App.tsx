// A web view whose scripts the app evaluates and whose page takes trusted
// input. `WebView.test.tsx` runs it on the desktop host.
import { mount, signal, Text, View, WebView, type WebViewRef } from "nsh";
import { Button } from "nsh/base";

const PAGE = `<title>Page</title>
<input id="field" style="position:absolute;left:0;top:0;width:180px;height:40px">
<script>
  window.trusted = [];
  addEventListener("keydown", (e) => trusted.push(e.isTrusted));
  addEventListener("mousedown", (e) => trusted.push(e.isTrusted));
</script>`;

function App() {
  let page!: WebViewRef;
  const result = signal("none");
  const run = async (script: string) => {
    try {
      const { value } = await page.evaluate(script, { timeout: 5000 });
      result.set(JSON.stringify(value));
    } catch (e) {
      result.set(`${(e as Error & { code?: string }).code}`);
    }
  };
  return (
    <View style={{ flex: 1, padding: 16, gap: 12 }}>
      <WebView ref={page} html={PAGE} style={{ width: 200, height: 120 }} />
      <Text>{`Result: ${result()}`}</Text>
      <Button onPress={() => run("1 + 1")} style={{ minHeight: 44 }}>
        <Text>Sum</Text>
      </Button>
      <Button onPress={() => run("Promise.resolve(document.title)")} style={{ minHeight: 44 }}>
        <Text>Title</Text>
      </Button>
      <Button onPress={() => run("(() => { throw new Error('boom') })()")} style={{ minHeight: 44 }}>
        <Text>Throw</Text>
      </Button>
      <Button
        onPress={() => {
          page.sendInput({ type: "click", x: 20, y: 20 });
          page.sendInput({ type: "text", text: "a B!" });
          page.sendInput({ type: "key", key: "Backspace" });
        }}
        style={{ minHeight: 44 }}
      >
        <Text>Type</Text>
      </Button>
      <Button
        onPress={() =>
          run("document.getElementById('field').value + '|' + (trusted.length > 0 && trusted.every(Boolean))")
        }
        style={{ minHeight: 44 }}
      >
        <Text>Read</Text>
      </Button>
    </View>
  );
}

mount(App);
