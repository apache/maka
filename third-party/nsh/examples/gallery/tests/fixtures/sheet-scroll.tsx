import { cleanup, host, mount, platform, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Sheet } from "nsh/base";

const compact = { height: 280 };
const expanded = { height: 420 };

// A swipe-to-close sheet holding a list taller than the sheet, and a button
// placed over the list.
function App() {
  const open = signal(true);
  const offset = signal(0);
  const pressed = signal<string[]>([]);
  const overlay = signal(true);
  const detented = signal(false);
  const shown = signal(false);
  const large = signal(false);
  const initialOffset = signal(0);
  const releaseOffset = signal<number | null>(null);
  cleanup(host.on("test:hide-overlay", () => overlay.set(false)));
  cleanup(host.on("test:close-sheet", () => open.set(false)));
  cleanup(host.on("test:compact-detent", () => {
    overlay.set(false);
    detented.set(true);
    open.set(true);
  }));
  cleanup(host.on("test:expanded-detent", () => {
    overlay.set(false);
    large.set(true);
    initialOffset.set(176);
    detented.set(true);
    open.set(true);
  }));
  return (
    <View style={{ flex: 1, paddingTop: 80, paddingHorizontal: 24 }}>
      <Text>{open() ? "sheet: open" : "sheet: closed"}</Text>
      <Text>{offset() > 0 ? "list: scrolled" : "list: at top"}</Text>
      <Text>{`pressed: ${pressed().at(-1) ?? "none"}`}</Text>
      <Text>{`presses: ${pressed().join(", ")}`}</Text>
      <Text>{`Platform: ${platform.os}`}</Text>
      <If when={shown()}><Text>sheet: shown</Text></If>
      <If when={detented()}>
        <Text>{large() ? "detent: expanded" : "detent: compact"}</Text>
        <Text>{`list offset: ${Math.round(offset())}`}</Text>
        <If when={releaseOffset() !== null}>
          <Text>{`list offset at release: ${Math.round(releaseOffset() ?? 0)}`}</Text>
        </If>
      </If>
      <Sheet
        open={open()}
        onOpen={() => shown.set(true)}
        onClose={() => shown.set(false)}
        onOpenChange={({ open: o }) => open.set(o)}
        closeOnSwipe
        detents={detented() ? [compact, expanded] : []}
        detent={detented() ? (large() ? expanded : compact) : undefined}
        onDetentChange={({ detent }) => large.set(typeof detent === "object" && "height" in detent && detent.height === expanded.height)}
      >
        <View style={{ maxHeight: 400 }}>
          <Scroll
            testID="rows"
            contentOffset={detented() ? { x: 0, y: initialOffset() } : undefined}
            onScroll={(e) => offset.set(e.offset.y)}
            onScrollDragEnd={detented() ? (e) => releaseOffset.set(e.offset.y) : undefined}
            style={{ flexShrink: 1 }}
          >
            {Array.from({ length: 40 }, (_, i) => (
              <View
                onPress={detented() && i === 5 ? undefined : () => pressed.update(rows => [...rows, `Row ${i + 1}`])}
                style={{ height: 44, justifyContent: "center", paddingHorizontal: 16 }}
              >
                <Text>{`Row ${i + 1}`}</Text>
              </View>
            ))}
          </Scroll>
          <If when={overlay()}>
            <View
              onPress={() => {}}
              style={{ position: "absolute", left: 16, right: 16, bottom: 16, height: 48, justifyContent: "center", alignItems: "center", backgroundColor: "#dddddd" }}
            >
              <Text>Button over the list</Text>
            </View>
          </If>
        </View>
      </Sheet>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
