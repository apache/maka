// A pushed page with a web view in a clipping box under a counter that keeps ticking: while the page slides in,
// only the counter changes, and the web view's first frames come in then. "Push late" adds the web view while the
// page already slides.
import { mount, signal, Text, View, WebView } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

type Route = { name: "root" } | { name: "web"; late: boolean };

const page = `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"></head>
<body style="margin:0;font:16px sans-serif">${Array.from({ length: 40 }, (_, i) => `<p style="height:30px;margin:0">Row ${i}</p>`).join("")}
<script>addEventListener("load", () => window.nsh.postMessage("loaded"));</script></body></html>`;

function Web(props: { late: boolean }) {
  const ticks = signal(0);
  const loaded = signal(false);
  const shown = signal(!props.late);
  if (props.late) setTimeout(() => shown.set(true), 5);
  const timer = setInterval(() => ticks.set(ticks() + 1), 16);
  return (
    <View style={{ flex: 1 }}>
      <Text>{`ticks ${ticks()}`}</Text>
      <View style={{ flex: 1, overflow: "hidden" }}>
        {shown() ? (
          <WebView
            html={page}
            style={{ flex: 1 }}
            onMessage={() => {
              clearInterval(timer);
              loaded.set(true);
            }}
          />
        ) : null}
      </View>
      {loaded() ? <Text>web loaded</Text> : null}
    </View>
  );
}

function App() {
  const nav = createNavStack<Route>([{ name: "root" }]);
  return (
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) =>
        route.name === "root" ? (
          <NavPage title="Root">
            <View style={{ gap: 8 }}>
              <View testID="push" role="button" onPress={() => nav.push({ name: "web", late: false })} style={{ padding: 16 }}>
                <Text>Push</Text>
              </View>
              <View testID="push-late" role="button" onPress={() => nav.push({ name: "web", late: true })} style={{ padding: 16 }}>
                <Text>Push late</Text>
              </View>
            </View>
          </NavPage>
        ) : (
          <NavPage title="Web">
            <Web late={route.late} />
          </NavPage>
        )
      }
    </NavStack>
  );
}

mount(() => <App />);
