import { host, Image, mount, signal, Text, View } from "nsh";
import { Extensions } from "nsh/extensions";

// A host app: what its extensions add shows, and the regression hears of it.
type Tool = { label: string; picture: string };
const tools = signal<Tool[]>([]);
const LATER = "com.longbridge.nsh.extensionchecks.later";

/** Called with what the newest tool's picture did, once it did. */
let shown: (what: string) => void = () => {};

function pictured(tool: Tool, what: string) {
  // The earlier ones load again with the list.
  if (tool === tools().at(-1)) shown(`${tool.label}: ${what}`);
}

async function install(asset: string) {
  const bytes = await (await fetch(asset)).arrayBuffer();
  const picture = new Promise<string>((resolve) => (shown = resolve));
  await Extensions.install(bytes);
  return await picture;
}

async function start() {
  // Those the app ships.
  const first = new Promise<string>((resolve) => (shown = resolve));
  const results = await Extensions.activate({ add: (tool: Tool) => tools.set([...tools(), tool]) });
  const shipped = await first;
  // Then one it installs while it runs, and a newer build of it with another picture of the same name.
  const installed = await install("asset:/later-1.nshpkg");
  const upgraded = await install("asset:/later-2.nshpkg");
  await Extensions.uninstall(LATER);
  host.post("done", { results, shipped, installed, upgraded });
}
start().catch((error) => host.post("done", { error: String(error) }));

mount(() => (
  <View style={{ flex: 1, backgroundColor: "#ffffff", padding: 24, paddingTop: 80, gap: 16 }}>
    {tools().map((tool, index) => (
      <View key={index} style={{ gap: 8 }}>
        <Text style={{ fontSize: 20 }}>{tool.label}</Text>
        <Image
          src={tool.picture}
          onLoad={(e) => pictured(tool, String(e.size.width))}
          onError={() => pictured(tool, "failed")}
          style={{ width: 96, height: 96 }}
        />
      </View>
    ))}
  </View>
));
