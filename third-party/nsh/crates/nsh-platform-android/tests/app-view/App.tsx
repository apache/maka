import { host, mount, nativeComponent, signal, Text, View } from "nsh";

// The app around: its native component (native.rs) runs a mini app in an AppView of its own.
const MiniApp = nativeComponent<{ bundle: string; locale?: string }, { greeted: Record<string, unknown> }>(
  "test.mini-app",
  { props: ["locale", "bundle"], events: ["greeted"] },
);

const bundle = signal("");
host.on("open", (path) => bundle.set(path as string));
host.on("close", () => bundle.set(""));

mount(() => (
  <View style={{ flex: 1, backgroundColor: "#e2e8f0", padding: 24, paddingTop: 80, gap: 16 }}>
    <Text style={{ fontSize: 20, color: "#0f172a" }}>The app around</Text>
    {bundle() !== "" && (
      <MiniApp
        locale="fr-FR"
        bundle={bundle()}
        onGreeted={(said) => host.post("greeted", said)}
        style={{ height: 240 }}
      />
    )}
  </View>
));
