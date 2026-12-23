import { mount, signal, Text, View } from "nsh";
import { desktop, Log, Panel, sectionSurface, Split, ui } from "./palette";

// Bots in categories, with the drag and drop props any view takes: a bot
// (`dragValue`) drags into another category (`onDrop`; the one it is in
// refuses it, through `canDrop`), the category under the pointer lit by
// `data-drag-over`; a category's title drags before or after another, the
// insertion line following the half of the destination the pointer is in
// (`onDragOver`). The preview is a chip at the pointer (`dragPreview`);
// the source dims while it drags (`data-dragging`). Escape cancels.

type Item = { kind: "bot" | "category"; name: string };

function App() {
  const order = signal(["Support", "Research"]);
  const members = signal<Record<string, string[]>>({ Support: ["Scout", "Relay"], Research: ["Ledger"] });
  const line = signal<{ at: string; after: boolean } | null>(null);
  const events = signal<string[]>([]);
  const log = (s: string) => events.set([s, ...events()].slice(0, 5));

  const chip = (label: string) => (
    <View style={{ paddingHorizontal: 12, paddingVertical: 6, borderRadius: 8, backgroundColor: ui().accent }}>
      <Text style={{ color: ui().page, fontSize: 13, fontWeight: "600" }}>{label}</Text>
    </View>
  );

  const drop = (to: string, item: Item, after: boolean) => {
    if (item.kind === "bot") {
      const next: Record<string, string[]> = {};
      for (const [name, bots] of Object.entries(members())) next[name] = bots.filter((b) => b !== item.name);
      next[to] = [...next[to], item.name];
      members.set(next);
      log(`onDrop: ${item.name} → ${to}`);
    } else {
      const rest = order().filter((c) => c !== item.name);
      const i = rest.indexOf(to) + (after ? 1 : 0);
      order.set([...rest.slice(0, i), item.name, ...rest.slice(i)]);
      log(`onDrop: ${item.name} ${after ? "after" : "before"} ${to}`);
    }
  };

  const Category = (props: { name: string }) => {
    const edge = (after: boolean) => (line()?.at === props.name && line()!.after === after ? ui().accent : "transparent");
    return (
      <View
        canDrop={(v) => {
          const item = v as Item;
          return item.kind === "category" ? item.name !== props.name : !members()[props.name].includes(item.name);
        }}
        onDragOver={({ value, y, height }) => (value as Item).kind === "category" && line.set({ at: props.name, after: y > height / 2 })}
        onDragLeave={() => line()?.at === props.name && line.set(null)}
        onDrop={({ value, y, height }) => {
          line.set(null);
          drop(props.name, value as Item, y > height / 2);
        }}
        class="rounded-lg data-drag-over:bg-brand-fill/20"
        style={{ padding: 6, gap: 6, borderTopWidth: 2, borderBottomWidth: 2, borderTopColor: edge(false), borderBottomColor: edge(true) }}
      >
        <View dragValue={{ kind: "category", name: props.name }} dragPreview={chip(props.name)} class="data-dragging:opacity-40">
          <Text style={{ color: ui().muted, fontSize: 12, fontWeight: "600", paddingHorizontal: 4 }}>{props.name.toUpperCase()}</Text>
        </View>
        <Each of={members()[props.name]}>
          {(bot) => (
            <View
              dragValue={{ kind: "bot", name: bot() }}
              dragPreview={chip(bot())}
              class="data-dragging:opacity-40"
            >
              <View
                role="button"
                accessibilityLabel={bot()}
                onPress={() => log(`onPress: ${bot()}`)}
                style={{ height: desktop ? 32 : 44, justifyContent: "center", paddingHorizontal: 10, borderRadius: 8, backgroundColor: ui().page }}
              >
                <Text style={{ color: ui().text, fontSize: 14 }}>{bot()}</Text>
              </View>
            </View>
          )}
        </Each>
      </View>
    );
  };

  return (
    <View style={{ flex: 1, backgroundColor: ui().page, padding: 20, paddingTop: 24, gap: 14 }}>
      <Text style={{ fontSize: 22, fontWeight: "700", color: ui().text }}>drag and drop</Text>
      <Text style={{ color: ui().muted }}>
        {desktop ? "Drag a bot into the other category, or a title above or below the other; Escape cancels" : "Hold a bot, then drag it into the other category"}
      </Text>
      <Split
        gap={14}
        inspector={
          <>
            <Panel title="categories">
              <Text style={{ fontSize: 13, color: ui().text }}>{order().map((c) => `${c} (${members()[c].length})`).join(" · ")}</Text>
            </Panel>
            <Log title="events" lines={events()} minHeight={92} />
          </>
        }
      >
        <View style={[sectionSurface({ padded: true }), { gap: 6 }]}>
          <Each of={order()}>{(name) => <Category name={name()} />}</Each>
        </View>
      </Split>
    </View>
  );
}

mount(App);
