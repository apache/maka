import { signal, Text, View, type ViewStyle } from "nsh";
import { alpha, Caption, Card, colors, DemoPage, hint, LastEvent, radius } from "../ui";

// Drag and drop inside the app, with the props any view takes: a view with
// a `dragValue` is a drag source, one with `onDrop` a drop destination. A
// bot moves into a category whose `canDrop` takes it (the group it is in
// refuses it), the group under it lit by `data-drag-over`; a category
// moves before or after another, the insertion line following the half of
// the destination the pointer is in (`onDragOver`). A click on a bot still
// selects it. The look is the gallery's.

type Bot = { kind: "bot"; id: string; name: string };
type Category = { kind: "category"; id: string; name: string };

const BOTS: Record<string, string> = { scout: "Scout", relay: "Relay", ledger: "Ledger", herald: "Herald", sentry: "Sentry" };

/** A dragged thing's preview: a chip with its name. */
function Chip(props: { label: string }) {
  return (
    <View
      style={{
        paddingHorizontal: 12,
        paddingVertical: 6,
        borderRadius: radius.control,
        backgroundColor: colors.light,
        boxShadow: "0 6px 16px rgba(0,0,0,0.25)",
      }}
    >
      <Text style={{ color: colors.onLight, fontSize: 13, fontWeight: "600" }}>{props.label}</Text>
    </View>
  );
}

export function DragAndDropDemo() {
  const last = signal("—");
  const order = signal(["Support", "Research", "Archive"]);
  const members = signal<Record<string, string[]>>({ Support: ["scout", "relay"], Research: ["ledger", "herald"], Archive: ["sentry"] });
  const selected = signal<string | null>(null);
  /** Where a dragged category would land: before or after which one. */
  const line = signal<{ at: string; after: boolean } | null>(null);

  const moveBot = (bot: string, to: string) => {
    const next: Record<string, string[]> = {};
    for (const [name, bots] of Object.entries(members())) next[name] = bots.filter((b) => b !== bot);
    next[to] = [...next[to], bot];
    members.set(next);
    last.set(`${BOTS[bot]} moved to ${to}`);
  };
  const moveCategory = (name: string, at: string, after: boolean) => {
    const rest = order().filter((c) => c !== name);
    const i = rest.indexOf(at) + (after ? 1 : 0);
    order.set([...rest.slice(0, i), name, ...rest.slice(i)]);
    last.set(`${name} moved ${after ? "after" : "before"} ${at}`);
  };

  const rowStyle = (id: string): ViewStyle => ({
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
    paddingHorizontal: 10,
    height: 36,
    borderRadius: radius.inset,
    backgroundColor: selected() === id ? alpha(colors.accent, 0.16) : colors.raised,
  });

  function BotRow(props: { id: string }) {
    return (
      <View
        dragValue={{ kind: "bot", id: props.id, name: BOTS[props.id] } satisfies Bot}
        dragPreview={<Chip label={BOTS[props.id]} />}
        class="data-dragging:opacity-40"
        testID={`bot-${props.id}`}
      >
        <View
          role="button"
          accessibilityLabel={BOTS[props.id]}
          onPress={() => {
            selected.set(props.id);
            last.set(`${BOTS[props.id]} selected`);
          }}
          style={rowStyle(props.id)}
        >
          <View style={{ width: 8, height: 8, borderRadius: 4, backgroundColor: colors.accent }} />
          <Text style={{ color: colors.text, fontSize: 14 }}>{BOTS[props.id]}</Text>
        </View>
      </View>
    );
  }

  function Group(props: { name: string }) {
    /** The insertion line's color on the top or bottom edge. */
    const edge = (after: boolean) => (line()?.at === props.name && line()!.after === after ? colors.accent : "transparent");
    return (
      // A category takes a category (to reorder) and a bot it does not hold.
      <View
        testID={`category-${props.name}`}
        canDrop={(v) => {
          const value = v as Bot | Category;
          return value.kind === "category" ? value.name !== props.name : !members()[props.name].includes(value.id);
        }}
        onDragOver={({ value, y, height }) => {
          if ((value as Bot | Category).kind === "category") line.set({ at: props.name, after: y > height / 2 });
        }}
        onDragLeave={() => line()?.at === props.name && line.set(null)}
        onDrop={({ value, y, height }) => {
          line.set(null);
          const v = value as Bot | Category;
          if (v.kind === "bot") moveBot(v.id, props.name);
          else moveCategory(v.name, props.name, y > height / 2);
        }}
        class="rounded-lg data-drag-over:bg-brand-fill/20"
        style={{ borderTopWidth: 2, borderBottomWidth: 2, borderTopColor: edge(false), borderBottomColor: edge(true), padding: 6, gap: 6 }}
      >
        <View
          dragValue={{ kind: "category", id: props.name, name: props.name } satisfies Category}
          dragPreview={<Chip label={props.name} />}
          class="data-dragging:opacity-40"
          testID={`header-${props.name}`}
        >
          <Text style={{ color: colors.muted, fontSize: 12, fontWeight: "600", paddingHorizontal: 4, paddingVertical: 2 }}>
            {`${props.name.toUpperCase()} · ${members()[props.name].length}`}
          </Text>
        </View>
        <Each of={members()[props.name]}>{(id) => <BotRow id={id()} />}</Each>
      </View>
    );
  }

  function Sidebar() {
    return (
      <Card title="A sidebar" subtitle="Bots move into categories; categories reorder">
        <View style={{ gap: 4 }}>
          <Each of={order()}>{(name) => <Group name={name()} />}</Each>
        </View>
        <Caption label={hint("Hold a bot, then drag it into another category", "Drag a bot into another category, or a category's title above or below another; Escape cancels")} />
      </Card>
    );
  }

  function Last() {
    return (
      <Card title="Last event">
        <LastEvent value={last()} hint="Drag a bot or a category" />
      </Card>
    );
  }

  return <DemoPage cards={[Sidebar, Last]} />;
}
