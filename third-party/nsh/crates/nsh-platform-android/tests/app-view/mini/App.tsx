import { fontScale, host, locale, mount, safeArea, signal, Text, View } from "nsh";

// The mini app: calls the Rust that embeds it, shows the answer and tells it back.
const answer = signal("waiting…");

async function greet() {
  const text = (await host.call("greet", { name: "mini app" })) as string;
  answer.set(text);
  host.post("greeted", {
    text,
    locale: String(locale()),
    fontScale: fontScale(),
    bottom: safeArea().bottom,
  });
}
greet();
setInterval(() => host.post("tick"), 50);

mount(() => (
  <View style={{ flex: 1, backgroundColor: "#ffffff", borderRadius: 16, padding: 20, gap: 8 }}>
    <Text style={{ fontSize: 18, color: "#1d4ed8" }}>A mini app in an AppView</Text>
    <Text style={{ fontSize: 16, color: "#334155" }}>{answer()}</Text>
  </View>
));
