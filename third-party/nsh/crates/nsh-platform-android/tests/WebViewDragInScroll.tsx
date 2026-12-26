// Web views with `scrollable={false}` inside a Scroll: a drag the page leaves scrolls the Scroll, one it
// uses (an inner scroll area, preventDefault, touch-action: none) stays the page's. Each page reports what its
// touch handlers heard, and whether its pad scrolled.
import { mount, Scroll, signal, Text, View, WebView } from "nsh";

const rows = Array.from({ length: 30 }, (_, i) => `<p style="height:40px;margin:0">Row ${i}</p>`).join("");

const page = (name: string, pad: string, script: string, content: string = name) => `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"></head>
<body style="margin:0;font:16px sans-serif"><div id="pad" style="height:120px;background:#dde6ff;${pad}">${content}</div>
<script>
let moves = 0;
const pad = document.getElementById("pad");
${script}
pad.addEventListener("touchmove", () => moves++, { passive: true });
pad.addEventListener("touchend", () => window.nsh.postMessage(
  "${name} kept " + (moves > 5 ? "many" : "few") + (pad.scrollTop > 50 ? " scrolled" : "")));
pad.addEventListener("touchcancel", () => window.nsh.postMessage("${name} cancelled"));
addEventListener("load", () => window.nsh.postMessage("${name} ready"));
</script></body></html>`;

const pages = {
  plain: page("plain", "", ""),
  // A scroll area that does not fill the web view (one that does may become the page's viewport).
  inner: page("inner", "height:100px;overflow:auto", "", rows),
  // Runs no scripts, so it says nothing: only the Scroll tells where the drag went.
  scriptless: page("scriptless", "", ""),
  prevented: page("prevented", "", `pad.addEventListener("touchmove", (e) => e.preventDefault(), { passive: false });`),
  untouchable: page("untouchable", "touch-action:none", ""),
};

function Page(props: { name: keyof typeof pages; javaScriptEnabled?: boolean }) {
  const said = signal("");
  return (
    <View style={{ gap: 4 }}>
      <Text>{said()}</Text>
      <View testID={props.name} style={{ height: 120 }}>
        <WebView
          html={pages[props.name]}
          scrollable={false}
          javaScriptEnabled={props.javaScriptEnabled ?? true}
          style={{ flex: 1 }}
          onMessage={(e) => said.set(e.data)}
        />
      </View>
    </View>
  );
}

mount(() => {
  const offset = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 40 }}>
      <Text>{`outer ${offset() > 30 ? "moved" : "still"}`}</Text>
      <Scroll style={{ flex: 1 }} onScroll={(e) => offset.set(e.offset.y)}>
        <View style={{ gap: 12 }}>
          <Page name="plain" />
          <Page name="inner" />
          <Page name="scriptless" javaScriptEnabled={false} />
          <Page name="prevented" />
          <Page name="untouchable" />
          <View style={{ height: 2000 }} />
        </View>
      </Scroll>
    </View>
  );
});
