// A web view given trusted input (`sendInput`): its page reports every click, key and change it hears, with whether
// the event was trusted, and what its fields hold.
import { mount, signal, Text, View, WebView, type WebViewRef } from "nsh";

// Everything a US keyboard types with a key or with Shift and a key.
const ALL = "`~1!2@3#4$5%6^7&8*9(0)-_=+[{]}\\|;:'\",<.>/? zZ";

// `scale` 0.5: a CSS pixel of the page is half a dp.
const page = (scale: number) => `<!doctype html><html><head>
<meta name="viewport" content="width=device-width, initial-scale=${scale}, minimum-scale=${scale}">
<style>body { margin: 0; } input, button { position: absolute; left: 20px; width: 200px; height: 30px; }</style>
</head><body>
<button id="b" style="top: 10px">press</button>
<input id="i" style="top: 60px" autocomplete="off"><input id="j" style="top: 110px" autocomplete="off">
<script>
const say = (s) => window.nsh.postMessage(s);
b.addEventListener("click", (e) => say("click " + e.isTrusted + " " + navigator.userActivation.isActive));
for (const f of [i, j]) {
  f.addEventListener("focus", () => say("focus " + f.id));
  f.addEventListener("input", (e) => say("value " + f.id + "=" + f.value));
}
addEventListener("keydown", (e) => say("key " + e.key + " " + (e.code || "none") + " " + e.isTrusted));
</script></body></html>`;

const heard = signal<string[]>([]);
let web: WebViewRef;
const scale = signal(1);
const available = signal("");
WebView.inputAvailable().then((yes) => available.set(`available ${yes}`));

function Do(props: { name: string; act: () => void }) {
  return (
    <View testID={props.name} onPress={props.act} style={{ padding: 8 }}>
      <Text>{props.name}</Text>
    </View>
  );
}

mount(() => (
  <View style={{ flex: 1, paddingTop: 40 }}>
    <View style={{ flexDirection: "row", flexWrap: "wrap" }}>
      <Do name="click" act={() => web.sendInput({ type: "click", x: 60, y: 25 })} />
      <Do name="field" act={() => web.sendInput({ type: "click", x: 60, y: 75 })} />
      <Do name="type" act={() => web.sendInput({ type: "text", text: "aB1é中😀!" })} />
      <Do name="punctuation" act={() => web.sendInput({ type: "text", text: ALL })} />
      <Do name="line" act={() => web.sendInput({ type: "text", text: "x\ty" })} />
      <Do name="back" act={() => web.sendInput({ type: "key", key: "Backspace" })} />
      <Do name="tab" act={() => web.sendInput({ type: "key", key: "Tab" })} />
      <Do name="enter" act={() => web.sendInput({ type: "key", key: "Enter" })} />
      <Do name="escape" act={() => web.sendInput({ type: "key", key: "Escape" })} />
      <Do name="half" act={() => scale.set(0.5)} />
    </View>
    <Text>{available()}</Text>
    <Text testID="heard">{heard().join(" | ")}</Text>
    <View style={{ height: 160 }}>
      <WebView
        ref={(w: WebViewRef) => (web = w)}
        html={page(scale())}
        style={{ flex: 1 }}
        onLoad={() => heard.update((h) => [...h, "loaded"])}
        onMessage={(e) => heard.update((h) => [...h, e.data])}
      />
    </View>
  </View>
));
